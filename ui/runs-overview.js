// Pure state, filtering and summary rules for the Runs view and the rail's inbox.
// Kept free of DOM globals so `node --test ui/runs-overview.test.js` runs them directly.

import {
  evidence,
  foldRun,
  isLive,
  openPermission,
  openQuestion,
  statusLine,
  statusWord,
  worstEvidence,
} from "./run.js";
import { latestOfThreads, reportOf } from "./status.js";

// Cap eager historical fetches to stay safely below `runStore`'s `MAX_OTHERS` (40) LRU limit.
export const MAX_OVERVIEW_RUNS = 36;

// How far back the overview follows one thread's follow-ups to find its first run.
// Arbitrary: past any thread an engineer follows by hand.
const MAX_CHAIN_STEPS = 64;

export function isPipelineActive(pipeline) {
  return pipeline?.status === "running" || pipeline?.status === "awaitingGate";
}

const PIPELINE_STATUS_LABELS = {
  running: "Working",
  awaitingGate: "Plan Gate",
  needsDecision: "Needs Decision",
  completed: "Completed",
  failed: "Failed",
  stopped: "Stopped",
};

// Whether pipeline `pipeline` can be retried: it failed or was stopped, and its thread, in
// state `threadState` (null when not known), has not ended. One discarded at its Plan Gate, or
// whose thread was discarded or applied since, has no worktree for a stage to run in: the server
// refuses its Retry, and a new lane is what works on the item again.
export function canRetryPipeline(pipeline, threadState = null) {
  if (pipeline?.status !== "failed" && pipeline?.status !== "stopped") return false;
  return threadState !== "discarded" && threadState !== "applied";
}

// A pipeline's status in words, for its card and its detail.
export function pipelineStatusLabel(status) {
  return PIPELINE_STATUS_LABELS[status] ?? status;
}

// The number of the pull request at `url`, as text, or null when the URL names none.
export function prNumberOf(url) {
  return url?.match(/\/pull\/(\d+)/)?.[1] ?? null;
}

// Where a review's finding is, as its card says it: its file and line, or "General" for one
// about no file.
export function findingPlace(finding) {
  if (!finding.path) return "General";
  return finding.line ? `${finding.path}:${finding.line}` : finding.path;
}

// The worst state of the checks `turn`'s report claims (`worstEvidence`), or null when it
// claims none. The latest turn's: a later turn's checks are what the work stands on now.
// Memoized by `turn.entries` (replaced, never mutated, on growth) so historical runs are not
// re-scanned on every streamed token.
const checksCache = new WeakMap();
export function checksOf(turn) {
  if (!turn?.entries) return null;
  if (checksCache.has(turn.entries)) return checksCache.get(turn.entries);

  const report = reportOf(turn)?.report;
  const result = report ? worstEvidence(evidence(report, foldRun(turn.entries).items)) : null;
  checksCache.set(turn.entries, result);

  return result;
}

// Collects every item currently waiting for human input across live runs and active pipelines:
// open permission requests, open agent questions, and Hard Lane Plan Gates.
export function collectAttentionItems({ liveRuns = [], pipelines = [] }) {
  const items = [];
  for (const pipeline of pipelines) {
    if (pipeline.status === "awaitingGate") {
      items.push({
        kind: "gate",
        key: `gate:${pipeline.id}`,
        pipelineId: pipeline.id,
        pipeline,
        title: `${pipeline.kind === "pullRequest" ? "PR" : "Issue"} #${pipeline.number}: ${pipeline.title}`,
      });
    } else if (pipeline.status === "needsDecision") {
      items.push({
        kind: "decision",
        key: `decision:${pipeline.id}`,
        pipelineId: pipeline.id,
        pipeline,
        decision: pipeline.decision ?? null,
        title: `${pipeline.kind === "pullRequest" ? "PR" : "Issue"} #${pipeline.number}: ${pipeline.title}`,
      });
    }
  }

  for (const run of liveRuns) {
    const folded = foldRun(run.entries).items;
    const permission = openPermission(folded);
    if (permission) {
      items.push({
        kind: "permission",
        key: `permission:${run.id}:${permission.request}`,
        runId: run.id,
        run,
        permission,
      });
    }

    const question = openQuestion(folded);
    if (question) {
      items.push({
        kind: "question",
        key: `question:${run.id}:${question.request}`,
        runId: run.id,
        run,
        question,
      });
    }
  }

  return items;
}

// Builds the ordered list of root run threads to display, newest first, preserving older thread
// roots that have a live run or a recent follow-up so active work never vanishes behind newer
// analysis or review runs. `maxRuns` bounds how many of the newest ids are read.
export function collectRunThreads({
  ids = [],
  run = null,
  byId,
  knownViews = [],
  liveRuns = [],
  liveThread,
  failure,
  maxRuns = MAX_OVERVIEW_RUNS,
}) {
  const list = ids.length ? ids : run ? [run.id] : [];
  const candidates = list.slice(0, maxRuns);
  const seen = new Set(candidates);
  const includeRoot = (rootId) => {
    if (rootId && !seen.has(rootId) && list.includes(rootId)) {
      seen.add(rootId);
      candidates.push(rootId);
    }
  };
  for (const live of liveRuns) includeRoot(liveThread?.(live.id));
  const initialCount = candidates.length;
  // Each chain is walked back to its first run, a bounded number of steps: a thread of
  // hundreds of follow-ups reads no more than that many runs for one draw.
  for (let i = 0; i < initialCount; i += 1) {
    let cur = byId(candidates[i]);
    for (let steps = 0; cur?.followUp?.of && steps < MAX_CHAIN_STEPS; steps += 1) {
      includeRoot(cur.followUp.of);
      cur = byId(cur.followUp.of);
    }
  }

  const latests = latestOfThreads(knownViews);
  const liveByThread = new Map();
  for (const r of liveRuns) {
    const threadId = liveThread?.(r.id);
    if (threadId && !liveByThread.has(threadId)) liveByThread.set(threadId, r);
  }

  const threads = [];
  for (const id of candidates) {
    const view = byId(id);
    if (!view) {
      const problem = failure?.(id) ?? null;
      if (problem) {
        threads.push({
          id,
          root: null,
          latest: null,
          problem,
          live: false,
          needsAttention: false,
        });
      }
      continue;
    }

    if (view.review || view.followUp || view.analysis || view.remember || view.plan) continue;

    const latest = latests.get(id) ?? view;
    const liveFromMap = liveByThread.get(id) ?? null;
    const live = isLive(latest) || liveFromMap !== null;
    const liveRun = liveFromMap ?? (isLive(latest) ? latest : null);
    let needsAttention = false;
    if (liveRun) {
      if (liveRun.status === "waiting") {
        needsAttention = true;
      } else {
        const { items } = foldRun(liveRun.entries);
        needsAttention = Boolean(openPermission(items) || openQuestion(items));
      }
    }

    threads.push({ id, root: view, latest, problem: null, live, needsAttention });
  }

  return threads;
}

export function filterRunsAndPipelines({
  pipelines = [],
  threads = [],
  filter = "all",
  query = "",
}) {
  const needle = query.trim().toLowerCase();

  const matchesPipeline = (pipeline) => {
    if (filter === "live" && pipeline.status !== "running") return false;

    if (
      filter === "attention" &&
      pipeline.status !== "awaitingGate" &&
      pipeline.status !== "needsDecision"
    ) {
      return false;
    }

    if (
      filter === "completed" &&
      (isPipelineActive(pipeline) || pipeline.status === "needsDecision")
    ) {
      return false;
    }

    if (!needle) return true;

    const haystack = [
      pipeline.id,
      pipeline.lane,
      pipeline.kind,
      `#${pipeline.number}`,
      pipeline.title,
      pipeline.status,
      ...(pipeline.stages ?? []).map((s) => `${s.label} ${s.agent} ${s.model ?? ""}`),
    ]
      .filter(Boolean)
      .join(" ")
      .toLowerCase();

    return haystack.includes(needle);
  };

  const matchesThread = (entry) => {
    if (filter === "pipelines") return false;
    if (filter === "live" && !entry.live) return false;
    if (filter === "attention" && !entry.needsAttention) return false;
    if (filter === "completed" && entry.live) return false;
    if (!needle) return true;

    const haystack = [
      entry.id,
      entry.latest?.id,
      entry.root?.agent,
      ...(entry.root?.notes ?? []),
      entry.latest ? statusWord(entry.latest) : "",
      entry.problem ?? "",
    ]
      .filter(Boolean)
      .join(" ")
      .toLowerCase();

    return haystack.includes(needle);
  };

  return {
    pipelines: pipelines.filter(matchesPipeline),
    threads: threads.filter(matchesThread),
  };
}

/**
 * States a CI check fails in: `CheckOutcome` (src/github.rs) offers the agent fix for these. A
 * run cancelled, or awaiting a maintainer's approval (ACTION_REQUIRED), fails nothing.
 */
const FAILING_CHECK_STATES = new Set(["FAILURE", "ERROR", "TIMED_OUT", "STARTUP_FAILURE"]);

/** States a CI check passed in, as the server counts them. */
const PASSING_CHECK_STATES = new Set(["SUCCESS", "NEUTRAL", "SKIPPED"]);

/**
 * A check's state as GitHub reports it, upper case: its conclusion once it has one, else its
 * status, else "PENDING".
 */
export function checkState(check) {
  return (check.conclusion || check.status || "PENDING").toUpperCase();
}

/** Whether a check failed, as the server counts it. */
export function isFailingCheck(check) {
  return FAILING_CHECK_STATES.has(checkState(check));
}

/** Whether a check passed, as the server counts it. */
export function isPassingCheck(check) {
  return PASSING_CHECK_STATES.has(checkState(check));
}

/**
 * The tone a check's state is drawn in: "failed" or "done" as the server counts it, "idle" for
 * one cancelled or awaiting approval (it fails nothing, and runs no more), else "working".
 */
export function checkTone(check) {
  if (isFailingCheck(check)) return "failed";
  if (isPassingCheck(check)) return "done";

  const state = checkState(check);

  return state === "CANCELLED" || state === "ACTION_REQUIRED" ? "idle" : "working";
}

// What a thread's pull request work under way is doing (`PullWork` in src/run/pull.rs), in
// words; "" for none, a failure (shown as an error) or a kind this page does not know.
const PULL_WORK_TEXT = {
  opening: "Pushing the branch and opening the pull request…",
  pushing: "Pushing the new commits…",
  updating: "Updating the pull request on GitHub…",
  checking: "Reading the pull request's state…",
  fixingCi: "Reading the failing checks and their logs…",
  runningCheck: "Running your check before Autopilot goes on…",
  resolvingConflicts: "Merging the base branch for its conflicts to be resolved…",
};

export function pullWorkText(work) {
  return Object.hasOwn(PULL_WORK_TEXT, work?.kind ?? "") ? PULL_WORK_TEXT[work.kind] : "";
}

// What a pipeline Autopilot launched says of the step Autopilot took when it completed
// (`autopilotEnd`, src/run/pipeline.rs), while that still matters: `{ text, tone, why }` for a
// draft pull request it did not open (until one is open, `hasPr`) or a fix it did not push
// (while the thread is `ahead` of its pull request); null for one taken, one being taken, a
// pipeline of the engineer's, and once the engineer has done it, or `ended` the thread.
export function autopilotStepNote(pipeline, { hasPr, ahead, ended = false }) {
  const end = pipeline?.autopilotEnd;
  if (end?.state !== "left" && end?.state !== "failed") return null;
  // Left as the engineer answered its decision: its reviews still run, or did not get through.
  if (pipeline.status !== "completed" || ended) return null;

  const opens = pipeline.kind === "issue";
  if (opens ? hasPr : !ahead) return null;

  const step = opens ? "open the draft pull request" : "push the fix";

  return end.state === "left"
    ? { text: `Autopilot left this for you to ${step}: ${end.why}`, tone: "info", why: end.why }
    : { text: `Autopilot could not ${step}: ${end.why}`, tone: "error", why: end.why };
}

// What a thread's worktree holds that is nowhere else, as the store read it (`onlyHere`,
// run-store.js), in words: "" for nothing. Said before anything that deletes it.
const ONLY_HERE_NAMED = 5;

export function onlyHereText(read) {
  if (read?.failed) {
    return `Postil could not read what is only in this thread's own folder, which Apply, Discard and Delete delete: ${read.failed}`;
  }

  const found = read?.found ?? [];
  if (found.length === 0) return "";

  const more = found.length - ONLY_HERE_NAMED;
  const named = found.slice(0, ONLY_HERE_NAMED).join(", ") + (more > 0 ? ` and ${more} more` : "");

  return `Only in this thread's own folder: ${named}. Apply, Discard and Delete delete it. Copy out what you want to keep.`;
}

// What the engineer's check says of the work of a pipeline that is theirs to go on from
// (`ownCheck`, src/run/check.rs): `{ text, tone }`, or null for none. It speaks of one commit, and
// says nothing once the thread is at another `tip`, or `ended`. One that passed or was stopped says
// nothing more once the work is on its pull request; one that failed still does.
export function ownCheckNote(pipeline, { tip, hasPr, ahead, ended = false }) {
  const check = pipeline?.ownCheck;
  if (!check || pipeline.status !== "completed" || ended || check.commit !== tip) return null;

  if (check.state === "underWay") {
    return {
      text: "Running your check on a copy of this work. You can go on meanwhile.",
      tone: "info",
    };
  }
  if (check.state === "failed") {
    return { text: check.why.replace(/^y/, "Y"), tone: "error" };
  }
  if (hasPr && !ahead) return null;

  return {
    text:
      check.state === "passed"
        ? `Your check \`${check.command}\` passed at ${check.commit.slice(0, 7)}`
        : "Your check was stopped before it was done",
    tone: "info",
  };
}

// The lane stage run `id` ran, as `{ pipeline, stage, failed }`, or null for a run of no lane.
// A stage's latest run failed when its stage did; one a retry or a revised plan took the place of
// is named by its record in `earlierTries`, and the pipeline's own id, its first run, is its first
// stage's. An earlier run of no such record (a follow-up, or one kept before they were) has a
// null `stage`.
function stageRunOf(id, pipelines) {
  for (const pipeline of pipelines) {
    const stage = pipeline.stages?.find((one) => one.runId === id);
    // A stage the engineer stopped is marked failed too, with why: stopped, it did not fail.
    if (stage) {
      return { pipeline, stage, failed: stage.status === "failed" && pipeline.status === "failed" };
    }

    const earlier = pipeline.earlierTries?.find((one) => one.runId === id);
    if (earlier) {
      const failed = earlier.error != null;
      return { pipeline, stage: pipeline.stages?.[earlier.stage] ?? null, failed };
    }

    if (pipeline.id === id) return { pipeline, stage: pipeline.stages?.[0] ?? null, failed: false };
    if (pipeline.historyRunIds?.includes(id)) return { pipeline, stage: null, failed: false };
  }
  return null;
}

// What run `view` is of, for its card: the notes sent in it, else the issue or pull
// request its lane works on and its stage of that lane ("#10 Reviewer 1"), else "".
export function runWork(view, pipelines) {
  if (view.notes.length > 0) return view.notes.join(" ");

  const of = stageRunOf(view.id, pipelines);
  if (!of) return "";

  return of.stage ? `#${of.pipeline.number} ${of.stage.label}` : `#${of.pipeline.number}`;
}

// Run `run`'s state for its card, `{ text, tone, word }` as `statusLine` and `statusWord` give
// it, unless the run ended its turn and the lane stage it ran failed all the same: a Plan Judge
// that gave no verdict, or a stage whose reply could not be read. The card then says the stage
// failed, as its pipeline does.
export function runCardLine(run, pipelines) {
  const line = statusLine(run);
  const of = line.tone === "done" ? stageRunOf(run.id, pipelines) : null;
  if (!of?.failed) return { ...line, word: statusWord(run) };

  return { text: `${of.stage?.label ?? "Its stage"} failed`, tone: "failed", word: "Failed" };
}
