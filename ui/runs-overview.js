// Pure state, filtering, summary, and pane-layout rules for the dedicated Runs main view.
// Kept free of DOM globals so `node --test ui/runs-overview.test.js` runs them directly.

import { MAX_LIVE } from "./run-store.js";
import {
  evidence,
  foldRun,
  isLive,
  openPermission,
  openQuestion,
  statusWord,
  worstEvidence,
} from "./run.js";
import { latestOfThreads, reportOf } from "./status.js";

export const RUNS_PANE_DEFAULTS = { list: 348 };
export const RUNS_PANE_LIMITS = { list: [260, 520] };
export const RUNS_DETAIL_MIN = 420;
const RUNS_DIVIDER_WIDTH = 10;

// Cap eager historical fetches to stay safely below `runStore`'s `MAX_OTHERS` (40) LRU limit.
export const MAX_OVERVIEW_RUNS = 36;

// How far back the overview follows one thread's follow-ups to find its first run.
// Arbitrary: past any thread an engineer follows by hand.
const MAX_CHAIN_STEPS = 64;

const clamp = (value, [min, max]) => Math.min(Math.max(value, min), max);

export function fitRunsPanes(layout, totalWidth) {
  const raw = Number.isFinite(layout?.list) ? layout.list : RUNS_PANE_DEFAULTS.list;
  let list = clamp(raw, RUNS_PANE_LIMITS.list);
  const maxList = Math.max(
    RUNS_PANE_LIMITS.list[0],
    totalWidth - RUNS_DIVIDER_WIDTH - RUNS_DETAIL_MIN,
  );
  list = Math.min(list, maxList);
  return { list: Math.round(list) };
}

export function dragRunsPane(layout, localX, totalWidth) {
  const fitted = fitRunsPanes({ list: localX - RUNS_DIVIDER_WIDTH / 2 }, totalWidth);
  return { ...layout, list: fitted.list };
}

export function stepRunsPane(layout, delta, totalWidth) {
  const current = fitRunsPanes(layout, totalWidth).list;
  return fitRunsPanes({ list: current + delta }, totalWidth);
}

export function resetRunsPane() {
  return { ...RUNS_PANE_DEFAULTS };
}

export function isPipelineActive(pipeline) {
  return pipeline?.status === "running" || pipeline?.status === "awaitingGate";
}

const PIPELINE_STATUS_LABELS = {
  running: "Working",
  awaitingGate: "Plan Gate",
  completed: "Completed",
  failed: "Failed",
  stopped: "Stopped",
};

// A pipeline's status in words, for its card and its detail.
export function pipelineStatusLabel(status) {
  return PIPELINE_STATUS_LABELS[status] ?? status;
}

// The number of the pull request at `url`, as text, or null when the URL names none.
export function prNumberOf(url) {
  return url?.match(/\/pull\/(\d+)/)?.[1] ?? null;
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
  // Precompute root-thread follow-up counts and live-run lookup once in O(N) instead of
  // rebuilding a Map per view inside the candidate loop.
  const knownById = new Map(knownViews.map((v) => [v.id, v]));
  const followUpCountByRoot = new Map();
  for (const v of knownViews) {
    if (v.review || !v.followUp) continue;
    const rootId = rootOfView(v, knownById);
    if (rootId !== v.id) {
      followUpCountByRoot.set(rootId, (followUpCountByRoot.get(rootId) ?? 0) + 1);
    }
  }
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
          followUpCount: 0,
        });
      }
      continue;
    }
    if (view.review || view.followUp || view.analysis || view.remember) continue;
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
    const followUpCount = followUpCountByRoot.get(id) ?? 0;
    threads.push({
      id,
      root: view,
      latest,
      problem: null,
      live,
      needsAttention,
      followUpCount,
    });
  }
  return threads;
}

function rootOfView(view, byId) {
  let cur = view;
  const visited = new Set();
  while (cur?.followUp?.of && !visited.has(cur.id)) {
    visited.add(cur.id);
    const parent = byId.get(cur.followUp.of);
    if (!parent) break;
    cur = parent;
  }
  return cur?.id ?? view.id;
}

export function collectSessionSummary({ liveRuns = [], pipelines = [], threads = [] }) {
  const attention = collectAttentionItems({ liveRuns, pipelines });
  const activePipelineCount = pipelines.filter(isPipelineActive).length;
  return {
    liveCount: liveRuns.length,
    maxLive: MAX_LIVE,
    attentionCount: attention.length,
    pipelineCount: pipelines.length,
    activePipelineCount,
    threadCount: threads.length,
  };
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
    if (filter === "attention" && pipeline.status !== "awaitingGate") return false;
    if (filter === "completed" && isPipelineActive(pipeline)) return false;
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
};

export function pullWorkText(work) {
  return Object.hasOwn(PULL_WORK_TEXT, work?.kind ?? "") ? PULL_WORK_TEXT[work.kind] : "";
}
