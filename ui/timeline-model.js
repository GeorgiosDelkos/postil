// Pure rich lifecycle timeline engine for Postil's Unified Timeline Hub.
// Turns any unified item (GitHub Issue, Standalone PR, Draft Plan, Standalone Local Thread, or
// Open Margin Notes) into a vertical sequence of glanceable milestone cards with live status,
// telemetry chips, previews, action hints, and deterministic auto-stage focus.
// Kept completely free of DOM globals so `node --test` tests every state directly.

import {
  checksRanOn,
  filesLabel,
  formatAge,
  isConflictingPr,
  laneLabel,
  summarizePrReadiness,
  unpushedState,
} from "./hub.js";
import { blockerOf } from "./blocked.js";
import { whoRuns } from "./effort.js";
import { isPlanReadyToPublish, planStatusLabel } from "./plan-helpers.js";
import { foldRun, isLive, openPermission, openQuestion } from "./run.js";
import { isFailingCheck, prNumberOf } from "./runs-overview.js";
import { endReason, liveRunActivity, reviewOutcome, runFailure } from "./status.js";

// Formats an elapsed duration in seconds into a compact human string ("42s", "3m 12s", "1h 04m").
export function formatElapsed(startedAtSecs, nowMs = Date.now()) {
  if (!Number.isFinite(startedAtSecs) || startedAtSecs <= 0) return "";

  const secs = Math.max(0, Math.floor(nowMs / 1000 - startedAtSecs));
  if (secs < 60) return `${secs}s`;

  const mins = Math.floor(secs / 60);
  const remSecs = secs % 60;
  if (mins < 60) return remSecs > 0 ? `${mins}m ${remSecs}s` : `${mins}m`;

  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;

  return `${hours}h ${String(remMins).padStart(2, "0")}m`;
}

function truncateText(text, maxChars = 140) {
  const clean = String(text ?? "")
    .replaceAll(/\s+/g, " ")
    .trim();
  if (!clean) return "";
  if (clean.length <= maxChars) return clean;

  return `${clean.slice(0, maxChars - 1).trimEnd()}…`;
}

// Matches `IssueRelevance` (`#[serde(rename_all = "camelCase")]` in `src/hub.rs`).
function aiRelevanceChip(relevance) {
  switch (relevance) {
    case "relevant":
      return { label: "Relevant", tone: "ok" };
    case "possiblyFixed":
      return { label: "Possibly fixed", tone: "warn" };
    case "irrelevant":
      return { label: "Stale / irrelevant", tone: "warn" };
    case "needsRescoping":
      return { label: "Needs rescoping", tone: "warn" };
    default:
      return null;
  }
}

function priorityChipTone(priority) {
  if (priority === "P0") return "bad";
  if (priority === "P1") return "warn";
  if (priority === "P2") return "accent";

  return "neutral";
}

function mapReadinessTone(tone) {
  if (tone === "done") return "ok";
  if (tone === "failed") return "bad";
  if (tone === "attention") return "warn";
  if (tone === "accent") return "accent";

  return "neutral";
}

// Both a full `PipelineStage` and the Hub's `HubPipelineStageSummary` carry `kind`; labels are
// not read, as lanes reword them.
function isPlanStageEntry(stage) {
  return stage?.kind === "plan";
}

function isPlanJudgeStageEntry(stage) {
  return stage?.kind === "planJudge";
}

function isImplementStageEntry(stage) {
  return stage?.kind === "implement";
}

function isPlanningPhase(pipeline) {
  if (!pipeline) return false;

  const stages = pipeline.stages ?? [];
  const planIdx = stages.findIndex(isPlanStageEntry);
  const judgeIdx = stages.findIndex(isPlanJudgeStageEntry);
  const maxPlanIdx = Math.max(planIdx, judgeIdx);
  if (maxPlanIdx < 0) return false;
  if (pipeline.status === "awaitingGate") return true;

  if (
    pipeline.status === "running" ||
    pipeline.status === "failed" ||
    pipeline.status === "stopped"
  ) {
    return (pipeline.currentStage ?? 0) <= maxPlanIdx;
  }

  return false;
}

// Who drafted `plan` last, as it ran; before the first draft, who is picked to.
function plannedBy(plan) {
  const { agent, model, effort } =
    plan.turns?.findLast((turn) => turn.role === "planner" && turn.agent) ?? plan;

  return whoRuns(agent, model, typeof effort === "object" ? effort : null);
}

function runAgentSubline(run, stage, nowMs) {
  const parts = [];
  const agent = run?.agent ?? stage?.agent ?? null;
  const model = run?.model ?? stage?.model ?? null;
  if (agent) parts.push(whoRuns(agent, model, run?.effort ?? stage?.effortRan));
  const live = run && isLive(run);
  if (live && run.startedAt) {
    const elapsed = formatElapsed(run.startedAt, nowMs);
    if (elapsed) parts.push(elapsed);
  }

  const activity = run ? liveRunActivity(run) : null;
  if (activity) parts.push(activity);

  return parts.join(" · ");
}

function runAttentionReason(run) {
  if (!run) return null;
  if (Array.isArray(run.entries)) {
    const { items } = foldRun(run.entries);
    const perm = openPermission(items);
    if (perm) return `Permission needed: ${truncateText(perm.title || "tool call", 60)}`;

    const q = openQuestion(items);
    if (q) return `Question: ${truncateText(q.message || "waiting for answer", 60)}`;
  } else if (run.waitingFor) {
    // Another repository's run, of which the Hub says only what it waits for.
    const { kind, title } = run.waitingFor;
    return kind === "question"
      ? `Question: ${truncateText(title || "waiting for answer", 60)}`
      : `Permission needed: ${truncateText(title || "tool call", 60)}`;
  } else if (run.status === "waiting" || run.needsAttention) {
    return "Waiting for your response";
  }
  return null;
}

// The number of run `id` ("R82" is 82), by which runs are told earlier from later; 0 for none.
const runAt = (id) => (typeof id === "string" ? Number(id.slice(1)) || 0 : 0);

const lastRunAt = (ids) => Math.max(0, ...ids.map(runAt));

// What became of a thread's review by the settings' reviewers. `done` is a review that ran to
// its end and was read, with findings or without: one known only by its runs' summaries, whose
// findings were not read yet, is not. `at` is the number of its last run.
export function summarizePostFixReview(postFixReview) {
  if (!postFixReview) {
    return {
      live: false,
      failed: false,
      stopped: false,
      done: false,
      findings: 0,
      label: "",
      at: 0,
    };
  }

  const live = Boolean(postFixReview.live || postFixReview.stages?.some((stage) => isLive(stage)));
  const hasFullStages =
    Array.isArray(postFixReview.stages) &&
    postFixReview.stages.length > 0 &&
    postFixReview.stages.every((s) => Array.isArray(s.entries));
  const outcome = !live
    ? (postFixReview.outcome ?? (hasFullStages ? reviewOutcome(postFixReview) : null))
    : null;
  const findings = postFixReview.findings?.length ?? postFixReview.findingsCount ?? 0;
  const failed =
    outcome?.tone === "failed" ||
    (!outcome && !live && Boolean(postFixReview.stages?.some((s) => s.status === "failed")));
  const stopped =
    outcome?.icon === "stopped" ||
    Boolean(postFixReview.stopped) ||
    (!outcome &&
      !live &&
      Boolean(postFixReview.stages?.some((s) => s.endReason && s.endReason !== "end_turn")));

  return {
    live,
    failed,
    stopped,
    done: Boolean(outcome) && !live && !failed && !stopped,
    findings,
    label: outcome?.label ?? "",
    at: lastRunAt((postFixReview.stages ?? []).map((stage) => stage?.id)),
  };
}

// Whether `pipeline` reviewed its own work, as one of its stages.
export function laneReviewed(pipeline) {
  return (pipeline?.stages ?? []).some(
    (st) => st.kind === "reviewPropose" && st.status === "completed",
  );
}

// Where the review of a pull request stands, `{ state, source, findings, why }`. The state:
//
// - "live": a review of it runs.
// - "open": a review found what is not dealt with, or asked for changes (`why` is "findings" or
//   "changes", `findings` how many).
// - "done": a review of the work as it is now ended without that.
// - "stale": a review is on record, and the work was changed after it.
// - "lane": only the lane that built the work reviewed it, as one of its own stages.
// - "none": nothing is on record.
//
// `source` is where the review is: "here" for one by the settings' reviewers (`postFix`, as
// `summarizePostFixReview` gives it), "pr" for a read-only review of the pull request
// (`reader`), "posted" for one posted to GitHub (`submitted`, with `posted` as
// `evaluatePostedPrReview` reads it), "github" for a decision there (`prItem`) and "lane" for
// a review stage of one of `lane`'s pipelines. A review is tied to no commit, so it is told
// stale by the runs: `workAt` is the number of the last run that could change the work, and a
// review whose own last run is before it reviewed something older; so did a read-only review
// that a fix came after (`fixNewer`).
//
// Marking a draft ready reviews nothing, and starts its CI only where none ran on the draft:
// it leads only at "done", and asks once more at every other state. What a review found
// outranks a clean one elsewhere, and a review of the lane's own counts for least: the lane
// does not check itself.
export function reviewStanding({
  postFix = null,
  lane = [],
  reader = null,
  submitted = null,
  posted = null,
  prItem = null,
  workAt = 0,
  fixNewer = false,
} = {}) {
  const read = reader && !reader.writablePr ? reader : null;
  if (postFix?.live) return { state: "live", source: "here", findings: 0, why: null };

  if (read?.status === "running" || read?.status === "awaitingGate") {
    return { state: "live", source: "pr", findings: 0, why: null };
  }

  const marks = [];
  const mark = (source, state, findings = 0, why = null) => {
    marks.push({ state, source, findings, why: state === "open" ? why : null });
  };
  if (postFix?.done) {
    const state = workAt > postFix.at ? "stale" : postFix.findings > 0 ? "open" : "done";
    mark("here", state, postFix.findings, "findings");
  }

  const readAt = read
    ? lastRunAt([read.id, ...(read.stages ?? []).map((stage) => stage.runId)])
    : 0;
  const readStale = fixNewer || (readAt > 0 && workAt > readAt);
  if (submitted) {
    const found = posted?.postedUnfixedFindingsCount ?? 0;
    const asked = Boolean(posted?.changesRequestedLocally);
    const state =
      posted?.fixedAfterReview || readStale ? "stale" : found > 0 || asked ? "open" : "done";
    mark("posted", state, found, found > 0 ? "findings" : "changes");
  } else if (read?.status === "completed") {
    const found = read.findings?.length ?? 0;
    mark("pr", readStale ? "stale" : found > 0 ? "open" : "done", found, "findings");
  }

  if (prItem?.reviewDecision === "APPROVED") mark("github", "done");
  if (prItem?.reviewDecision === "CHANGES_REQUESTED") {
    mark("github", posted?.fixSuppressesChangesRequested ? "stale" : "open", 0, "changes");
  }

  if (lane.some(laneReviewed)) {
    mark("lane", "lane");
    // Who reviewed in the lane: the agents of its review stages that completed.
    const reviewers = lane
      .flatMap((pipeline) => pipeline?.stages ?? [])
      .filter((st) => st.kind === "reviewPropose" && st.status === "completed")
      .map((st) => st.agent)
      .filter(Boolean);
    marks.at(-1).by = [...new Set(reviewers)];
  }

  for (const state of ["open", "done", "stale", "lane"]) {
    const found = marks.find((each) => each.state === state);
    if (found) return found;
  }

  return { state: "none", source: null, findings: 0, why: null };
}

// What leads the dock of a pull request that is open, from where its review stands
// (`reviewStanding`): new commits are pushed first, a draft is reviewed before it is marked
// ready, and what a review found is dealt with before that; a ready one is merged.
export function prNextStep({ ahead = false, isDraft = false, standing = null } = {}) {
  if (ahead) return "push";
  if (!isDraft) return "merge";
  if (standing?.state === "done") return "ready";

  return standing?.state === "open" ? "fix" : "review";
}

// Effective thread/pipeline PR metadata (handles both active-repo `Thread.pullRequest` and
// non-active-repo `HubPipelineSummary.pullRequest`).
function effectivePullRequest(thread, pipeline) {
  return thread?.pullRequest ?? pipeline?.pullRequest ?? null;
}

// Whether `pipe` can be shown in this window: it runs here and the runs view knows it.
export function isEmbeddablePipeline(pipe, localPipelineIds = null) {
  if (!pipe?.id || pipe.runsElsewhere) return false;
  if (localPipelineIds && !localPipelineIds.has(pipe.id)) return false;
  return true;
}

// The work that merges and pushes pull request item `item`, as a runs key, or null: a writable
// pipeline of its own, else the issue's pipeline whose thread opened it (`openedBy`, set only
// while that thread is open or evicted, hub-model.js `opensHere`), else a thread of its own
// that still works on it. A read-only review's thread, or one applied or discarded, has
// nothing to merge with.
export function prMergeKey(item, localPipelineIds = null) {
  const pipe = isEmbeddablePipeline(item.pipeline, localPipelineIds) ? item.pipeline : null;
  if (pipe?.writablePr) return `pipeline:${pipe.id}`;
  if (isEmbeddablePipeline(item.openedBy, localPipelineIds)) return `pipeline:${item.openedBy.id}`;

  const thread = item.thread;
  const works = !thread?.state || ["open", "evicted"].includes(thread.state);
  if (thread?.id && thread.mode !== "read" && works) return `thread:${thread.id}`;

  return null;
}

// Whether `pipeline`, of a repository that is not open (its `HubPipelineSummary`, as the Hub
// reads no thread there), can merge the pull request its thread opened, in place (issue #311):
// a pipeline of this Postil, not run by another, its thread open or evicted and that pull
// request open. The server refuses all the same what it finds otherwise.
export function mergesElsewhere(pipeline) {
  if (!pipeline?.id || pipeline.runsElsewhere) return false;
  const works = ["open", "evicted"].includes(pipeline.threadState);
  return works && pipeline.pullRequest?.state === "open";
}

// The thread that merges the pull request of item `item`, of a repository that is not open, in
// place (issue #311), by its id, or null: as `availableEmbeddedKeyForStage` picks for the open
// project, a writable pipeline of the pull request, else the issue's pipeline whose thread
// opened it (`openedBy`), read from their summaries (`mergesElsewhere`). Only for the pull
// request the stage shows: an issue's pipeline may have opened another one.
export function elsewhereMergeId(item) {
  if (!item || item.isActiveRepo) return null;

  const prHub = item.kind === "pr" ? item.hubItem : item.linkedPrItem;
  const writable = (pipe) => (pipe?.writablePr ? pipe : null);
  const candidates =
    item.kind === "pr"
      ? [writable(item.pipeline), item.openedBy]
      : item.kind === "issue"
        ? [writable(item.prReviewPipeline), item.pipeline]
        : [];
  const pipe = candidates.find(
    (each) =>
      mergesElsewhere(each) &&
      (!prHub || Number(prNumberOf(each.pullRequest.url)) === prHub.number),
  );

  return pipe?.id ?? null;
}

function effectiveThreadState(thread, pipeline) {
  return thread?.state ?? pipeline?.threadState ?? null;
}

// The stage of an issue's timeline that its lane pipeline `pipeline` is at, for the page to open
// on it: Plan while it plans, waits at its Plan Gate, or stopped there, else Implement. A Hard
// lane that has just started runs its planner, not its build.
export function issueStageOfPipeline(pipeline) {
  return isPlanningPhase(pipeline) ? "plan" : "implement";
}

// Whether `pipeline`, which opened no pull request (`ownPr`), was discarded once it stopped,
// failed or finished: at its Plan Gate, or after a Stop while it built. Its worktree is gone
// and its Retry refused, so no stage of it can run again. The issue then reads as one this lane
// never started, the lane picker leading (or the pull request another opened for it). Read
// from the thread's state, so a pipeline discarded before it was told apart reads the same.
function isLaneDiscarded(pipeline, threadState, ownPr) {
  return (
    !ownPr &&
    threadState === "discarded" &&
    ["stopped", "failed", "completed"].includes(pipeline?.status)
  );
}

// Whether issue `item`'s lane pipeline was discarded with nothing of it left (`isLaneDiscarded`),
// so its issue reads as never started: on its page, and on its timeline lane (#336).
export function isItemLaneDiscarded(item) {
  const pipeline = item?.pipeline ?? null;
  const thread = item?.thread ?? null;
  const ownPr = Boolean(effectivePullRequest(thread, pipeline));

  return isLaneDiscarded(pipeline, effectiveThreadState(thread, pipeline), ownPr);
}

// Picks the stage that should be auto-opened in the Right Action Workbench when an item is
// selected: failed > attention > active > first non-skipped upcoming after a done stage >
// last done > stages[0].
export function defaultStageForTimeline(stages) {
  if (!Array.isArray(stages) || stages.length === 0) return null;

  const byState = (wanted) => stages.find((stage) => stage.state === wanted);
  const urgent = byState("failed") ?? byState("attention") ?? byState("active");
  if (urgent) return urgent.id;

  let lastDoneIdx = -1;
  for (let idx = 0; idx < stages.length; idx += 1) {
    if (stages[idx].state === "done") lastDoneIdx = idx;
  }

  if (lastDoneIdx >= 0) {
    const nextUpcoming = stages.slice(lastDoneIdx + 1).find((stage) => stage.state === "upcoming");
    if (nextUpcoming) return nextUpcoming.id;

    return stages[lastDoneIdx].id;
  }

  return stages[0].id;
}

// Resolves the stage currently inspected in the Right Action Workbench, respecting an explicit
// user click (`manualStageId`) while indicating whether it differs from the auto-focused stage.
export function resolveInspectedStage(timeline, manualStageId = null) {
  const stages = timeline?.stages ?? [];
  if (stages.length === 0) return { stage: null, isManual: false };

  if (manualStageId) {
    const manual = stages.find((stage) => stage.id === manualStageId);
    if (manual) {
      return { stage: manual, isManual: manual.id !== timeline.defaultStageId };
    }
  }

  const fallback = stages.find((stage) => stage.id === timeline.defaultStageId) ?? stages[0];

  return { stage: fallback, isManual: false };
}

function finalizeTimeline(track, stages, { headline, activity, tone, microBadge }) {
  const indexed = stages.map((stage, idx) => ({
    subline: "",
    chips: [],
    preview: "",
    actionHint: "",
    ...stage,
    index: idx + 1,
  }));
  const defaultStageId = defaultStageForTimeline(indexed);
  const activeStage =
    indexed.find((s) => s.state === "active") ??
    indexed.find((s) => s.state === "failed") ??
    indexed.find((s) => s.state === "attention") ??
    indexed.find((s) => s.id === defaultStageId) ??
    indexed[0] ??
    null;
  const needsAttention = indexed.some((s) => s.state === "attention" || s.state === "failed");
  const isActive = indexed.some((s) => s.state === "active");

  return {
    track,
    tone,
    headline,
    activity,
    activeStageId: activeStage?.id ?? null,
    defaultStageId,
    needsAttention,
    isActive,
    microBadge,
    stages: indexed,
  };
}

// ---------------------------------------------------------------------------
// Track A — GitHub Issue Lifecycle (Triage -> Plan -> Implement -> Open PR -> Review & CI -> Merge)
// ---------------------------------------------------------------------------

function buildIssueTriageStage(item, hubItem, hasPipelineOrPr, nowMs) {
  const ai = hubItem?.aiEvaluation ?? null;
  const evaluating = Boolean(hubItem?.aiEvaluating);
  const chips = [];
  if (hubItem?.priority) {
    const score = hubItem.priorityScore != null ? ` (${hubItem.priorityScore})` : "";
    chips.push({ label: `${hubItem.priority}${score}`, tone: priorityChipTone(hubItem.priority) });
  }

  const relChip = aiRelevanceChip(ai?.relevance);
  if (relChip) chips.push(relChip);
  if (hubItem?.recommendedLane) {
    chips.push({ label: `${laneLabel(hubItem.recommendedLane)} lane`, tone: "neutral" });
  }

  let state = "done";
  let headline = "Triaged and prioritized";
  let actionHint = "";
  if (evaluating) {
    state = "active";
    headline = "Evaluating issue against codebase…";
  } else if (ai?.relevance === "possiblyFixed" || ai?.relevance === "irrelevant") {
    state = hasPipelineOrPr ? "done" : "attention";
    headline =
      ai.relevance === "possiblyFixed"
        ? "May already be fixed in codebase"
        : "Flagged as stale or irrelevant";
    if (!hasPipelineOrPr) actionHint = "Review or Close Issue →";
  } else if (hubItem?.aiEvalError && !ai && !hasPipelineOrPr) {
    state = "attention";
    headline = "AI evaluation failed";
    actionHint = "Re-evaluate or Launch →";
  } else if (!hasPipelineOrPr && blockerOf(hubItem)) {
    // Blocked (#296): not recommended to start, though it still can be.
    state = "upcoming";
    headline = blockerOf(hubItem).text;
    actionHint = "Start anyway →";
    chips.push({ label: "Blocked", tone: "warn" });
  } else if (!hasPipelineOrPr) {
    state = "upcoming";
    headline = ai ? "Ready to plan or implement" : "Awaiting triage or launch";
    actionHint = "Pick Lane & Launch →";
  } else {
    state = "done";
    headline = ai ? `Triaged · ${relChip?.label ?? "Relevant"}` : "Triaged";
  }

  const preview = truncateText(
    ai?.summary || hubItem?.aiEvalError || hubItem?.priorityReason || "",
    150,
  );

  return {
    id: "triage",
    title: "Triage",
    state,
    headline,
    subline: hubItem?.updatedAt ? `Updated ${formatAge(hubItem.updatedAt, nowMs)}` : "",
    chips,
    preview,
    actionHint,
    target: { kind: "triage", repoPath: item.repoPath, issueNumber: item.number },
  };
}

function buildIssuePlanStage(item, pipeline, planSession, liveRun, nowMs) {
  const pipeStages = pipeline?.stages ?? [];
  const planIdx = pipeStages.findIndex(isPlanStageEntry);
  const judgeIdx = pipeStages.findIndex(isPlanJudgeStageEntry);
  const hasHardPlanStages = planIdx !== -1 || judgeIdx !== -1;
  const planStage = planIdx !== -1 ? pipeStages[planIdx] : null;
  const judgeStage = judgeIdx !== -1 ? pipeStages[judgeIdx] : null;
  const inPlanPhase = isPlanningPhase(pipeline);
  const planDoc = pipeline?.plan ?? planSession?.document ?? null;
  const planJudge = pipeline?.planJudge ?? planSession?.judge ?? null;
  const stepCount = planDoc?.steps?.length ?? 0;
  const subCount = planSession?.subIssues?.length ?? 0;
  const proposalCount = planJudge?.proposals?.length ?? 0;
  const permOrQuestion = inPlanPhase ? runAttentionReason(liveRun) : null;

  const chips = [];
  if (stepCount > 0) chips.push({ label: `${stepCount} steps`, tone: "neutral" });
  if (subCount > 0) chips.push({ label: `${subCount} sub-issues`, tone: "accent" });
  if (planJudge?.verdict) {
    chips.push({
      label: `Judge: ${planJudge.verdict}`,
      tone: planJudge.verdict === "approve" ? "ok" : "warn",
    });
  }

  if (proposalCount > 0) {
    chips.push({
      label: `${proposalCount} ${proposalCount === 1 ? "proposal" : "proposals"}`,
      tone: "accent",
    });
  }

  let state = "upcoming";
  let headline = "Optional planning step";
  let subline = "";
  let actionHint = "";
  let preview = truncateText(planDoc?.summary ?? "", 140);

  if (pipeline?.status === "awaitingGate") {
    state = "attention";
    headline = "Plan Gate waiting for your approval";
    subline =
      proposalCount > 0 ? `${proposalCount} judge proposals ready to review` : "Approve or revise";
    actionHint = "Approve Plan →";
  } else if (permOrQuestion) {
    const active = judgeStage?.status === "running" ? judgeStage : planStage;
    state = "attention";
    headline = permOrQuestion;
    subline = runAgentSubline(liveRun, active, nowMs);
    actionHint = "Respond Now →";
  } else if (pipeline?.status === "running" && inPlanPhase) {
    const active = judgeStage?.status === "running" ? judgeStage : planStage;
    state = "active";
    headline =
      judgeStage?.status === "running" ? "Plan Judge critiquing plan…" : "Architect drafting plan…";
    subline = runAgentSubline(liveRun, active, nowMs);
  } else if (pipeline?.status === "failed" && inPlanPhase) {
    const failed = judgeStage?.status === "failed" ? judgeStage : planStage;
    state = "failed";
    headline = `${failed?.label ?? "Plan"} failed`;
    preview = truncateText(failed?.error ?? "Stage failed", 140);
    actionHint = "Inspect & Retry →";
  } else if (pipeline?.status === "stopped" && inPlanPhase) {
    state = "attention";
    headline = "Planning stopped";
    actionHint = "Retry Stage →";
  } else if (hasHardPlanStages && (planDoc || !inPlanPhase)) {
    state = "done";
    headline = "Architecture plan approved";
  } else if (planSession) {
    const running = Boolean(planSession.activeRunId) || planSession.status === "running";
    if (running) {
      state = "active";
      headline =
        planSession.activeRole === "judge" ? "Plan Judge reviewing…" : "Planner drafting spec…";
      subline = planSession.live?.activity ?? "";
    } else if (planSession.lastError) {
      state = "failed";
      headline = "Planning turn failed";
      preview = truncateText(planSession.lastError, 140);
      actionHint = "Retry Plan →";
    } else if (planSession.status === "published" || pipeline) {
      state = "done";
      headline = "Plan finalized";
    } else if (isPlanReadyToPublish(planSession)) {
      state = "attention";
      headline = "Plan ready to launch";
      actionHint = "Launch from Plan →";
    } else {
      state = "attention";
      headline = `Planning session ${planSession.id} (${planStatusLabel(planSession.status)})`;
      actionHint = "Continue Planning →";
    }
  } else if (pipeline || item.linkedPrItem) {
    state = "skipped";
    headline = pipeline
      ? `Skipped (${laneLabel(pipeline.lane)} lane)`
      : "Skipped (PR already open)";
  }

  return {
    id: "plan",
    title: "Plan",
    state,
    headline,
    subline,
    chips,
    preview,
    actionHint,
    target: {
      kind: "plan",
      pipelineId: pipeline?.id ?? null,
      planId: planSession?.id ?? null,
      stageIndex:
        judgeStage?.status === "running" || judgeStage?.status === "failed" ? judgeIdx : planIdx,
      repoPath: item.repoPath,
      issueNumber: item.number,
    },
  };
}

function buildIssueImplementStage(item, pipeline, thread, liveRun, hasPr, postFix, nowMs) {
  const stages = pipeline?.stages ?? [];
  const currentStage = stages[pipeline?.currentStage ?? 0] ?? null;
  const implIdx = stages.findIndex(isImplementStageEntry);
  const inPlanPhase = isPlanningPhase(pipeline);
  const threadState = effectiveThreadState(thread, pipeline);
  const isFollowUpLive =
    Boolean(liveRun && isLive(liveRun)) && !postFix.live && pipeline?.status !== "running";
  const permOrQuestion = runAttentionReason(liveRun);
  const findingsCount = pipeline?.findings?.length ?? 0;
  const chips = [];
  if (pipeline?.lane) chips.push({ label: `${laneLabel(pipeline.lane)} lane`, tone: "neutral" });
  if (pipeline?.id) chips.push({ label: pipeline.id, tone: "neutral" });
  if (findingsCount > 0) {
    chips.push({
      label: `${findingsCount} ${findingsCount === 1 ? "finding" : "findings"}`,
      tone: "warn",
    });
  }

  let state = "upcoming";
  let headline = "Not started yet";
  let subline = "";
  let preview = "";
  let actionHint = "";

  if (!pipeline) {
    if (hasPr) {
      state = "done";
      headline = "Implemented in linked PR";
    }
  } else if (inPlanPhase) {
    state = "upcoming";
    // A lane that stopped or failed while it planned waits for no plan: nothing reaches here
    // until it is retried (issue #359).
    headline =
      pipeline.status === "stopped" || pipeline.status === "failed"
        ? `Not reached: planning ${pipeline.status}`
        : "Waiting for approved plan";
  } else if (pipeline.status === "failed") {
    const failed = stages.find((st) => st.status === "failed") ?? currentStage;
    state = "failed";
    headline = `${failed?.label ?? "Implementation"} failed`;
    preview = truncateText(failed?.error ?? "Stage did not complete cleanly", 140);
    actionHint = "Inspect Error & Retry →";
  } else if (pipeline.status === "needsDecision") {
    state = "attention";
    headline = "Agent needs your decision";
    preview = truncateText(pipeline.decision?.reason ?? "Answer question to continue", 140);
    actionHint = "Answer Decision →";
  } else if (permOrQuestion && (pipeline.status === "running" || !hasPr)) {
    state = "attention";
    headline = permOrQuestion;
    subline = runAgentSubline(liveRun, currentStage, nowMs);
    actionHint = "Respond Now →";
  } else if (pipeline.status === "running" || (isFollowUpLive && !hasPr)) {
    state = "active";
    headline = isFollowUpLive
      ? "Running follow-up turn…"
      : currentStage
        ? `${currentStage.label} (${(pipeline.currentStage ?? 0) + 1}/${stages.length})`
        : "Implementing issue…";
    subline = runAgentSubline(liveRun, currentStage, nowMs);
  } else if (pipeline.status === "stopped") {
    state = "attention";
    headline = "Implementation stopped";
    actionHint = "Retry or Discard →";
  } else if (!hasPr && threadState === "applied") {
    state = "done";
    headline = "Applied directly to local working tree";
  } else {
    state = "done";
    headline = hasPr ? "Implemented & pushed to PR" : "Implementation ready in isolated worktree";
    if (thread?.branch) subline = thread.branch;
  }

  return {
    id: "implement",
    title: "Implement",
    state,
    headline,
    subline,
    chips,
    preview,
    actionHint,
    target: {
      kind: "implement",
      pipelineId: pipeline?.id ?? null,
      stageIndex: implIdx !== -1 ? implIdx : (pipeline?.currentStage ?? 0),
      runId:
        liveRun?.id ?? pipeline?.implementRunId ?? pipeline?.activeRunId ?? pipeline?.id ?? null,
      threadId: thread?.id ?? pipeline?.id ?? null,
    },
  };
}

function buildIssueOpenPrStage(item, pipeline, thread, prItem, implState, postFix, nowMs) {
  const pr = effectivePullRequest(thread, pipeline);
  const prNumber =
    prItem?.number ??
    item.hubItem?.linkedPr?.number ??
    (pr ? Number(prNumberOf(pr.url)) || null : null);
  const hasPr = Boolean(prItem || pr || item.hubItem?.linkedPr);
  const prDraft = prItem ? Boolean(prItem.isDraft) : pr ? pr.isDraft !== false : false;
  const prMerged = !prItem && pr?.state === "merged";
  const prClosed = !prItem && pr?.state === "closed";
  const threadState = effectiveThreadState(thread, pipeline);
  const threadApplied = !hasPr && threadState === "applied";
  const threadDiscarded = !hasPr && threadState === "discarded";

  const chips = [];
  if (prNumber) {
    chips.push({
      label: prMerged
        ? `PR #${prNumber} · Merged`
        : prClosed
          ? `PR #${prNumber} · Closed`
          : prDraft
            ? `PR #${prNumber} · Draft`
            : `PR #${prNumber}`,
      tone: prMerged ? "ok" : prClosed ? "bad" : prDraft ? "warn" : "ok",
    });
  }

  if (prItem?.changedFiles > 0) {
    chips.push({ label: filesLabel(prItem.changedFiles), tone: "neutral" });
  }

  if (prItem && (prItem.additions > 0 || prItem.deletions > 0)) {
    chips.push({ label: `+${prItem.additions} -${prItem.deletions}`, tone: "neutral" });
  }

  let state = "upcoming";
  let headline = "Open draft PR when code is ready";
  let subline = "";
  let actionHint = "";

  if (hasPr) {
    state = "done";
    headline = prMerged
      ? `PR #${prNumber ?? ""} merged`.trim()
      : prClosed
        ? `PR #${prNumber ?? ""} closed`.trim()
        : prDraft
          ? `Draft PR #${prNumber ?? ""} opened`.trim()
          : `PR #${prNumber ?? ""} open`.trim();
    if (prItem?.headRef && prItem?.baseRef) subline = `${prItem.headRef} → ${prItem.baseRef}`;
    else if (thread?.branch) subline = thread.branch;
  } else if (threadApplied) {
    state = "skipped";
    headline = "Skipped (applied locally)";
  } else if (threadDiscarded) {
    state = "skipped";
    headline = "Worktree discarded";
  } else if (
    implState !== "done" &&
    (pipeline?.status === "stopped" || pipeline?.status === "failed")
  ) {
    // A lane that ended before its code was ready opens nothing until it is retried, as its
    // Build stage says when it ended while it planned (issue #376).
    headline = `Not reached: the lane ${pipeline.status}`;
  } else if (implState === "done") {
    if (postFix.live) {
      state = "active";
      headline = "Running pre-PR peer review…";
      subline = runAgentSubline(item.liveRun, null, nowMs);
    } else if (postFix.failed) {
      state = "failed";
      headline = "Pre-PR review failed";
      actionHint = "Inspect Review or Open PR →";
    } else if (postFix.stopped) {
      state = "attention";
      headline = "Pre-PR review stopped";
      actionHint = "Re-run Review or Open PR →";
    } else if (postFix.findings > 0) {
      state = "attention";
      headline = `Pre-PR review found ${postFix.findings} ${postFix.findings === 1 ? "issue" : "issues"}`;
      actionHint = "Fix Findings or Open PR →";
    } else {
      state = "attention";
      headline = "Ready to open draft PR";
      subline = thread?.branch ? `Branch ${thread.branch}` : "Structured PR description ready";
      actionHint = "Open Draft PR →";
    }
  }

  return {
    id: "open_pr",
    title: "Open PR",
    state,
    headline,
    subline,
    chips,
    preview: "",
    actionHint,
    target: {
      kind: "open_pr",
      pipelineId: pipeline?.id ?? null,
      threadId: thread?.id ?? pipeline?.id ?? null,
      prNumber,
    },
  };
}

// Evaluates whether a locally posted PR review is cleared (clean approval / zero-comment review
// or followed by a completed, pushed Fix PR) versus still having unaddressed findings or changes
// requested. Shared between the timeline `review_ci` stage and the Merge Readiness Checklist.
export function evaluatePostedPrReview({
  reviewSubmitted = null,
  fixPipeline = null,
  thread = null,
  prItem = null,
  pr = null,
  ahead = false,
} = {}) {
  const fixOrderValid = Boolean(
    fixPipeline &&
    reviewSubmitted &&
    (typeof fixPipeline.createdAt !== "number" ||
      typeof reviewSubmitted.submittedAt !== "number" ||
      fixPipeline.createdAt >= reviewSubmitted.submittedAt),
  );
  const fixCommitsPushed = Boolean(
    !ahead &&
    thread &&
    thread.state !== "discarded" &&
    thread.tip &&
    thread.fork &&
    thread.tip !== thread.fork &&
    pr?.lastPushed === thread.tip &&
    (!prItem?.headOid || prItem.headOid === pr.lastPushed),
  );
  const fixedAfterReview = Boolean(
    fixPipeline && fixPipeline.status === "completed" && fixOrderValid && fixCommitsPushed,
  );
  const fixSuppressesChangesRequested = Boolean(
    fixedAfterReview && reviewSubmitted?.verdict === "requestChanges",
  );

  // GitHub takes no request for changes on one's own pull request: Postil posts it as a
  // comment, which asks for the changes all the same (`requested`).
  const askedChanges =
    reviewSubmitted?.verdict === "requestChanges" ||
    (reviewSubmitted?.verdict === "comment" && reviewSubmitted.requested === "requestChanges");
  const reviewClearedWithoutFix = Boolean(
    reviewSubmitted === true ||
    reviewSubmitted?.verdict === "approve" ||
    (reviewSubmitted?.verdict === "comment" &&
      !askedChanges &&
      (reviewSubmitted.commentsCount ?? 0) === 0),
  );
  const postedUnfixedFindingsCount =
    !fixedAfterReview && !reviewClearedWithoutFix && reviewSubmitted
      ? (reviewSubmitted.commentsCount ?? 0)
      : 0;
  const changesRequestedLocally = Boolean(!fixedAfterReview && askedChanges);

  return {
    fixedAfterReview,
    fixSuppressesChangesRequested,
    reviewClearedWithoutFix,
    postedUnfixedFindingsCount,
    changesRequestedLocally,
  };
}

function buildReviewAndCiStage({
  prItem,
  prPipeline,
  ownerPipeline,
  submittedPrReview = null,
  thread,
  liveRun,
  postFix,
  hasPr,
  skippedByLocalEnd,
  nowMs,
  // The pipelines whose own review stage counts as a review in the lane, and the number of
  // the last run that could change the work (`reviewStanding`).
  lane = [],
  workAt = 0,
  // A fix of another pipeline of the pull request that is not pushed (`unpushedFixOf` in
  // hub-model.js), which `thread` does not show.
  unpushedFix = null,
}) {
  const pr = effectivePullRequest(thread, ownerPipeline);
  const prNumber = prItem?.number ?? (pr ? Number(prNumberOf(pr.url)) || null : null);
  const prOpen = prItem ? true : pr?.state === "open";
  const prMerged = !prItem && pr?.state === "merged";
  const prClosed = !prItem && pr?.state === "closed";
  const prDraft = prItem ? Boolean(prItem.isDraft) : pr ? pr.isDraft !== false : false;
  const threadMatchesPr =
    pr?.state === "open" && (!prNumber || Number(prNumberOf(pr.url)) === prNumber);
  // Commits made on a head the pull request has moved on from are no push (`unpushedState`;
  // `hasUnpushedCommits` of another repository's pipeline says so already).
  const ahead = Boolean(
    prOpen &&
    ((threadMatchesPr && unpushedState(pr, thread?.tip, prItem) === "push") ||
      pr?.hasUnpushedCommits),
  );

  // Another pipeline's fix that may still be pushed; one out of date leads nothing.
  const fixToPush = unpushedFix && !unpushedFix.outdated ? unpushedFix : null;
  const readiness = prItem ? summarizePrReadiness(prItem) : null;
  const hasConflicts = isConflictingPr(prItem);

  // Just pushed to or marked ready: the checks the Hub holds are of before.
  const settling = Boolean(prItem?.settling);
  const hasFailingCi =
    !settling && (prItem?.checksState === "failing" || (prItem?.checks ?? []).some(isFailingCheck));
  const hasActionCi = !settling && (readiness?.counts.action ?? 0) > 0;
  const hasRunningCi =
    settling || prItem?.checksState === "pending" || (readiness?.counts.running ?? 0) > 0;

  // Most repositories run CI on drafts: once a check ran, marking it ready starts none.
  const draftCiRan = checksRanOn(prItem);
  const readyAsk = draftCiRan
    ? "Marking it ready does not review"
    : "Marking it ready starts CI; it does not review";
  const prReviewLive = Boolean(
    prPipeline && (prPipeline.status === "running" || prPipeline.status === "awaitingGate"),
  );
  const isFollowUpLive =
    Boolean(liveRun && isLive(liveRun)) &&
    !prReviewLive &&
    !postFix.live &&
    hasPr &&
    ownerPipeline?.status !== "running";
  const permOrQuestion =
    hasPr && ownerPipeline?.status !== "running" ? runAttentionReason(liveRun) : null;
  const prReviewFailed = prPipeline?.status === "failed";
  const prReviewStopped = prPipeline?.status === "stopped";
  const prReviewNeedsDecision = prPipeline?.status === "needsDecision";
  const prReviewUnposted = Boolean(
    prPipeline &&
    prPipeline.kind !== "issue" &&
    !prPipeline.writablePr &&
    prPipeline.status === "completed" &&
    !prPipeline.prReviewSubmitted,
  );
  const fixPipeline = ownerPipeline?.writablePr
    ? ownerPipeline
    : prPipeline?.writablePr
      ? prPipeline
      : null;
  const reviewSubmitted =
    submittedPrReview ?? prPipeline?.prReviewSubmitted ?? ownerPipeline?.prReviewSubmitted ?? null;
  const fixNewerThanReview = Boolean(
    fixPipeline &&
    (!prPipeline ||
      prPipeline === fixPipeline ||
      (fixPipeline.createdAt ?? 0) >= (prPipeline.createdAt ?? 0)),
  );
  const posted = evaluatePostedPrReview({
    reviewSubmitted,
    fixPipeline,
    thread,
    prItem,
    pr,
    ahead,
  });
  const {
    fixedAfterReview,
    fixSuppressesChangesRequested,
    reviewClearedWithoutFix,
    postedUnfixedFindingsCount,
    changesRequestedLocally,
  } = posted;
  const ownerFixIncomplete = Boolean(
    ownerPipeline?.writablePr && ownerPipeline.status !== "completed",
  );
  const olderReadOnlyReview = Boolean(
    ownerPipeline?.writablePr && prPipeline && !prPipeline.writablePr && fixNewerThanReview,
  );

  // Failing checks or conflicts come before what a review of the pull request left to do (a
  // failed or stopped one to run again, a finished one to post): the fix changes the code
  // that review read. Commits not pushed come first still, as they may be the fix.
  const checksLead = prOpen && !ahead && !fixToPush && (hasConflicts || hasFailingCi);
  const standing = reviewStanding({
    postFix,
    lane,
    reader: prPipeline,
    submitted: reviewSubmitted,
    posted,
    prItem,
    workAt,
    fixNewer: Boolean(
      fixPipeline && prPipeline && prPipeline !== fixPipeline && fixNewerThanReview,
    ),
  });

  // What the review found counts until the work is changed: after that it is of before.
  const foundHere = postFix.findings > 0 && !(postFix.done && workAt > postFix.at);

  const chips = [];
  if (readiness) {
    const showPostedChip = Boolean(reviewSubmitted && readiness.review.label === "Not reviewed");
    chips.push({
      label: showPostedChip
        ? fixedAfterReview
          ? "Review: Fixes pushed"
          : postedUnfixedFindingsCount > 0
            ? `Review: ${postedUnfixedFindingsCount} ${postedUnfixedFindingsCount === 1 ? "finding" : "findings"}`
            : changesRequestedLocally
              ? "Review: Changes requested"
              : "Review: Posted"
        : `Review: ${readiness.review.label}`,
      tone: showPostedChip
        ? fixedAfterReview || reviewClearedWithoutFix
          ? "ok"
          : "warn"
        : mapReadinessTone(readiness.review.tone),
    });
    chips.push({
      label: `CI: ${readiness.failures.label}`,
      tone: mapReadinessTone(readiness.failures.tone),
    });
    if (readiness.counts.total > 0) {
      chips.push({
        label: `Tests: ${readiness.tests.label}`,
        tone: mapReadinessTone(readiness.tests.tone),
      });
    }
  }

  if (ahead) chips.push({ label: "Unpushed commits", tone: "warn" });
  if (hasConflicts) chips.push({ label: "Merge conflicts", tone: "bad" });

  let state = "upcoming";
  let headline = "Waiting for pull request";
  let subline = "";
  let preview = "";
  let actionHint = "";

  // Failed for what GitHub says of the pull request, not for a run of Postil's.
  let byChecks = false;

  // What the stage waits for, which every dock of the pull request leads with: "respond" to a
  // run that asks, "work" while a run changes it, "wait" for a review or the checks, "push",
  // "review", "fix" for what a review found, "submit" a review, "fix-ci", "checks", "ready"
  // to mark the draft ready, and "merge". Null when the pull request is not open.
  let next = null;

  if (skippedByLocalEnd && !hasPr) {
    state = "skipped";
    headline = "Skipped";
  } else if (hasPr) {
    if (prMerged) {
      state = "done";
      headline = "Reviewed & checks passed";
    } else if (prClosed) {
      state = "done";
      headline = "PR closed on GitHub";
    } else if (permOrQuestion) {
      state = "attention";
      next = "respond";
      headline = permOrQuestion;
      subline = runAgentSubline(liveRun, null, nowMs);
      actionHint = "Respond Now →";
    } else if (isFollowUpLive) {
      state = "active";
      next = "work";
      headline = "Applying PR follow-up fixes…";
      subline = runAgentSubline(liveRun, null, nowMs);
    } else if (prReviewLive) {
      const stage = prPipeline.stages?.[prPipeline.currentStage ?? 0] ?? null;
      state = prPipeline.status === "awaitingGate" ? "attention" : "active";
      next = state === "attention" ? "respond" : prPipeline.writablePr ? "work" : "wait";
      headline =
        prPipeline.status === "awaitingGate"
          ? "Fix PR Plan Gate awaiting approval"
          : prPipeline.writablePr
            ? `Fixing PR · ${stage?.label ?? "Implementer"}…`
            : `${stage?.label ?? "Reviewing PR"}…`;
      subline = runAgentSubline(liveRun, stage, nowMs);
      if (state === "attention") actionHint = "Approve Plan →";
    } else if (postFix.live) {
      state = "active";
      next = "wait";
      headline = "Running final pre-push review…";
      subline = runAgentSubline(liveRun, null, nowMs);
    } else if (ownerFixIncomplete) {
      state = "upcoming";
      next = "work";
      headline =
        ownerPipeline.status === "running"
          ? "Waiting for fixes to finish"
          : "Fix PR needs attention";
    } else if (ahead && olderReadOnlyReview) {
      state = "attention";
      next = "push";
      headline = "Unpushed fixes ready to push";
      actionHint = "Review & Push Updates →";
    } else if (fixToPush && !ahead) {
      state = "attention";
      next = "push";
      headline = `A fix by ${fixToPush.agent || "an agent"} is not pushed yet`;
      subline = "Its commits wait in the fix's own thread";
      actionHint = "Open the Fix →";
    } else if (prReviewFailed && !olderReadOnlyReview && !checksLead) {
      const failed = prPipeline.stages?.find((st) => st.status === "failed");
      state = "failed";
      next = "review";
      headline = `${failed?.label ?? "PR review"} failed`;
      preview = truncateText(failed?.error ?? "Retry PR review", 140);
      actionHint = "Retry Review →";
    } else if (prReviewNeedsDecision && !olderReadOnlyReview) {
      state = "attention";
      next = "respond";
      headline = "PR review needs your decision";
      preview = truncateText(prPipeline.decision?.reason ?? "", 140);
      actionHint = "Answer Decision →";
    } else if (prReviewStopped && !olderReadOnlyReview && !checksLead) {
      state = "attention";
      next = "review";
      headline = "PR review stopped";
      actionHint = "Retry Review →";
    } else if (postFix.failed) {
      state = "failed";
      next = "review";
      headline = "Final review failed";
      actionHint = "Inspect or Re-run Review →";
    } else if (postFix.stopped) {
      state = "attention";
      next = "review";
      headline = "Final review stopped";
      actionHint = "Re-run Review or Push →";
    } else if (foundHere) {
      state = "attention";
      next = "fix";
      headline = `Final review found ${postFix.findings} ${postFix.findings === 1 ? "issue" : "issues"}`;
      actionHint = "Fix Findings →";
    } else if (prReviewUnposted && !olderReadOnlyReview && !checksLead) {
      const n = prPipeline.findings?.length ?? 0;
      state = "attention";
      next = "submit";
      headline =
        n > 0
          ? `PR review ready · ${n} ${n === 1 ? "finding" : "findings"}`
          : "PR review clean · ready to submit";
      actionHint = "Submit PR Review →";
    } else if (ahead) {
      state = "attention";
      next = "push";
      headline = "Unpushed fixes ready to push";
      actionHint = "Review & Push Updates →";
    } else if (hasConflicts && hasFailingCi) {
      state = "failed";
      byChecks = true;
      next = "fix-ci";
      headline = "Merge conflicts & failing CI";
      preview = truncateText(prItem?.ciFailureExcerpt ?? "", 140);

      // The conflicts alone: fixing the checks is the step after, on the merged branch.
      actionHint = "Resolve Conflicts →";
    } else if (hasConflicts) {
      state = "failed";
      byChecks = true;
      next = "fix-ci";
      headline = "Merge conflicts with base branch";
      actionHint = "Resolve Conflicts →";
    } else if (hasFailingCi) {
      state = "failed";
      byChecks = true;
      next = "fix-ci";
      headline = `CI failing (${readiness?.failures.detail || "check logs"})`;
      preview = truncateText(prItem?.ciFailureExcerpt ?? "", 140);
      actionHint = "Fix Failing CI →";
    } else if (hasActionCi) {
      state = "attention";
      next = "checks";
      headline = `CI requires action (${readiness?.failures.detail || "approval needed"})`;
      actionHint = "Inspect CI Checks →";
    } else if (prItem?.reviewDecision === "CHANGES_REQUESTED" && !fixSuppressesChangesRequested) {
      state = "attention";
      next = "fix";
      headline = "Changes requested on GitHub";
      actionHint = "Address PR Comments →";
    } else if (postedUnfixedFindingsCount > 0) {
      state = "attention";
      next = "fix";
      headline = `Review posted · ${postedUnfixedFindingsCount} ${postedUnfixedFindingsCount === 1 ? "finding" : "findings"} to address`;
      actionHint = "Fix PR →";
    } else if (prDraft && standing.state === "done") {
      state = "attention";
      next = "ready";
      headline = draftCiRan
        ? "Draft PR reviewed · its checks ran · mark it ready"
        : "Draft PR reviewed · mark ready to start CI";
      subline = "Marking it ready promotes the draft on GitHub";
      actionHint = draftCiRan ? "Mark ready →" : "Mark ready (starts CI) →";
    } else if (prDraft && standing.state === "open") {
      // A review of the pull request that was not posted, behind a fix of before it.
      state = "attention";
      next = "fix";
      headline = "Draft PR reviewed · its findings are open";
      subline = readyAsk;
      actionHint = "See the Findings →";
    } else if (prDraft && standing.state === "stale") {
      state = "attention";
      next = "review";
      headline = "Draft PR · reviewed before the last commits";
      subline = draftCiRan
        ? "Review the new commits; marking it ready does not review"
        : "Review the new commits; marking it ready starts CI and does not review";
      actionHint = "Review Again →";
    } else if (prDraft && standing.state === "lane") {
      state = "attention";
      next = "review";
      headline = "Draft PR open · reviewed in the lane only";
      subline = readyAsk;
      actionHint = "Review the Draft →";
    } else if (prDraft) {
      state = "attention";
      next = "review";
      headline = draftCiRan
        ? "Draft PR open · review it before marking it ready"
        : "Draft PR open · review before triggering CI";
      subline = readyAsk;
      actionHint = "Review the Draft →";
    } else if (hasRunningCi) {
      state = "active";
      next = "wait";
      headline = settling
        ? "Waiting for its CI checks"
        : `CI checks running (${readiness?.failures.detail || "in progress"})`;
    } else if (
      prOpen &&
      ((readiness?.counts.passed ?? 0) > 0 ||
        prItem?.reviewDecision === "APPROVED" ||
        fixedAfterReview ||
        reviewClearedWithoutFix)
    ) {
      // Its checks alone let it be merged, but the review step is done only once it was
      // reviewed, as the stage's own card says (#246).
      const reviewed =
        standing.state === "done" || fixedAfterReview || prItem?.reviewDecision === "APPROVED";
      state = reviewed ? "done" : "upcoming";
      next = "merge";
      headline = fixedAfterReview
        ? "Review posted & fixes pushed · ready to merge"
        : !reviewed
          ? [unreviewedSays(standing), readiness?.failures.detail].filter(Boolean).join(" · ")
          : (readiness?.counts.passed ?? 0) > 0
            ? `All clear · ${readiness.failures.detail}`
            : "Review approved · ready to merge";
      if (!reviewed) actionHint = "Review PR →";
    } else if (prOpen) {
      state = "upcoming";
      next = "review";
      headline = "Awaiting review or CI checks";
      actionHint = "Review PR →";
    }
  }

  return {
    id: "review_ci",
    title: "Review & CI",
    state,
    byChecks,
    // The pull request's checks fail, whatever the stage waits for first.
    checksFailing: Boolean(hasPr && prOpen && hasFailingCi),
    unpushedFix: hasPr && prOpen ? unpushedFix : null,
    next,
    review: standing,
    prState: !hasPr ? null : prMerged ? "merged" : prClosed ? "closed" : "open",
    ahead,
    headline,
    subline,
    chips,
    preview,
    actionHint,
    target: {
      kind: "review_ci",
      prNumber,
      prPipelineId: prPipeline?.id ?? null,
      threadId: thread?.id ?? ownerPipeline?.id ?? null,
    },
  };
}

// What the Review stage of a pull request that can be merged says of a review not done, as
// its card does (hub-stages.js, `saysOf`).
function unreviewedSays(standing) {
  if (standing.state === "stale") return "Reviewed before the last commits";
  if (standing.state === "lane") return "Reviewed in the lane only";
  if (standing.state !== "open") return "Not reviewed";
  if (standing.why === "changes") return "Changes requested";

  const found = standing.findings;

  return `${found} ${found === 1 ? "finding" : "findings"} open`;
}

// `mergesHere`: Postil's Merge is offered, as the work that opened the pull request can merge
// it; else it is merged on GitHub. An issue's own thread is that work when it holds the record.
function buildMergeStage({
  prItem,
  ownerPipeline,
  thread,
  reviewCiNext,
  hasPr,
  skippedByLocalEnd,
  mergesHere = null,
}) {
  const pr = effectivePullRequest(thread, ownerPipeline);
  const prNumber = prItem?.number ?? (pr ? Number(prNumberOf(pr.url)) || null : null);
  const prMerged = !prItem && pr?.state === "merged";
  const prClosed = !prItem && pr?.state === "closed";
  const prDraft = prItem ? Boolean(prItem.isDraft) : pr ? pr.isDraft !== false : false;
  const prOpen = Boolean(prItem || pr?.state === "open");

  const chips = [];
  if (prNumber) chips.push({ label: `PR #${prNumber}`, tone: prMerged ? "ok" : "neutral" });
  if (prOpen) {
    chips.push({ label: prDraft ? "Draft" : "Merge commit", tone: prDraft ? "warn" : "neutral" });
  }

  let state = "upcoming";
  let headline = "Auto-retires once merged";
  let subline = "";
  let actionHint = "";

  if (skippedByLocalEnd && !hasPr) {
    state = "skipped";
    headline = "Skipped";
  } else if (prMerged) {
    state = "done";
    headline = "Merged — lifecycle complete";
  } else if (prClosed) {
    state = "failed";
    headline = "Closed without merging";
    actionHint = "Clean Up Worktree →";
  } else if (hasPr && prDraft) {
    state = "upcoming";
    headline = "Mark Ready & pass CI before merging";
  } else if (hasPr && reviewCiNext === "merge" && prOpen) {
    state = "attention";
    headline = `PR #${prNumber ?? ""} ready to merge`.trim();

    // Postil merges only what a thread of its own opened (docs/design.md, "A pull request is
    // merged from the work that opened it"): the words follow the dock's Merge.
    subline =
      (mergesHere ?? Boolean(pr))
        ? "Regular merge commit · deletes the local branch & retires item"
        : "Merge it on GitHub";
    actionHint = "Merge PR →";
  }

  return {
    id: "merge",
    title: "Merge",
    state,
    headline,
    subline,
    chips,
    preview: "",
    actionHint,
    target: {
      kind: "merge",
      prNumber,
      threadId: thread?.id ?? ownerPipeline?.id ?? null,
    },
  };
}

function buildIssueTimeline(item, nowMs, { discarded = null } = {}) {
  const hubItem = item.hubItem ?? null;
  const prItem = item.linkedPrItem ?? null;
  const pipeline = item.pipeline ?? null;
  const prPipeline = item.prReviewPipeline ?? null;
  const thread = item.thread ?? null;
  const planSession = item.plan ?? null;
  const liveRun = item.liveRun ?? null;
  const postFix = summarizePostFixReview(item.postFixReview);
  const pr = effectivePullRequest(thread, pipeline);
  const hasPr = Boolean(prItem || pr || hubItem?.linkedPr);
  const threadState = effectiveThreadState(thread, pipeline);

  // A lane discarded leaves nothing of it to go on with: the issue reads as not started.
  if (isItemLaneDiscarded(item)) {
    return buildIssueTimeline({ ...item, pipeline: null, thread: null, liveRun: null }, nowMs, {
      discarded: pipeline,
    });
  }

  const skippedByLocalEnd = !hasPr && (threadState === "applied" || threadState === "discarded");

  const triage = buildIssueTriageStage(
    item,
    hubItem,
    Boolean(pipeline || hasPr || planSession),
    nowMs,
  );
  const plan = buildIssuePlanStage(item, pipeline, planSession, liveRun, nowMs);
  const what = discarded ? `(${laneLabel(discarded.lane)} lane, ${discarded.id})` : "";
  if (discarded && isPlanningPhase(discarded) && plan.state === "upcoming") {
    plan.headline = `Plan discarded ${what}`;
  }

  const implement = buildIssueImplementStage(
    item,
    pipeline,
    thread,
    liveRun,
    hasPr,
    postFix,
    nowMs,
  );
  if (discarded && !isPlanningPhase(discarded) && implement.state === "upcoming") {
    implement.headline = `Build discarded ${what}`;
  }

  const openPr = buildIssueOpenPrStage(
    item,
    pipeline,
    thread,
    prItem,
    implement.state,
    postFix,
    nowMs,
  );
  const prThread = item.prThread ?? thread;

  // The thread that built the issue speaks for the pull request only when that is the one it
  // opened: the Hub links an issue to any pull request that names it.
  const ownPr = !prItem || (pr && Number(prNumberOf(pr.url)) === prItem.number);
  const prPostFix = item.prPostFixReview
    ? summarizePostFixReview(item.prPostFixReview)
    : ownPr
      ? postFix
      : summarizePostFixReview(null);
  const reviewCi = buildReviewAndCiStage({
    lane: ownPr ? [pipeline] : [],
    workAt: Math.max(ownPr ? (item.workAt ?? 0) : 0, item.prWorkAt ?? 0),
    prItem,
    prPipeline,
    ownerPipeline: pipeline,
    submittedPrReview: item.submittedPrReview ?? null,
    thread: prThread,
    liveRun,
    postFix: prPostFix,
    hasPr,
    skippedByLocalEnd,
    nowMs,
  });
  const merge = buildMergeStage({
    prItem,
    ownerPipeline: pipeline,
    thread: prThread,
    reviewCiNext: reviewCi.next,
    hasPr,
    skippedByLocalEnd,
  });

  const stages = [triage, plan, implement, openPr, reviewCi, merge];
  const focusId = defaultStageForTimeline(stages);
  const focus = stages.find((s) => s.id === focusId) ?? stages[0];
  const tone = stageStateToTone(focus.state);
  const microBadge = issueMicroBadge(stages, hubItem, pipeline, prItem);

  return finalizeTimeline("issue", stages, {
    headline: focus.headline,
    activity: focus.subline || focus.actionHint || focus.preview || "",
    tone,
    microBadge,
  });
}

// ---------------------------------------------------------------------------
// Track B — Standalone / Child Pull Request Lifecycle (PR Context -> Review & CI -> Merge)
// ---------------------------------------------------------------------------

function buildPrTimeline(item, nowMs) {
  const prItem = item.hubItem ?? null;
  const pipeline = item.pipeline ?? null;
  const thread = item.thread ?? null;
  const liveRun = item.liveRun ?? null;
  const postFix = summarizePostFixReview(item.postFixReview);
  const isWritableFix = Boolean(pipeline?.writablePr);

  const contextChips = [];
  if (prItem?.priority) {
    contextChips.push({ label: prItem.priority, tone: priorityChipTone(prItem.priority) });
  }

  if (prItem?.isDraft) contextChips.push({ label: "Draft", tone: "warn" });
  if (prItem?.isFork) contextChips.push({ label: "Fork PR", tone: "warn" });
  if (prItem?.changedFiles > 0) {
    contextChips.push({
      label: `${filesLabel(prItem.changedFiles)} · +${prItem.additions ?? 0} -${prItem.deletions ?? 0}`,
      tone: "neutral",
    });
  }

  const branches =
    prItem?.headRef && prItem?.baseRef ? `${prItem.headRef} → ${prItem.baseRef}` : "";
  const triageStage = {
    id: "triage",
    title: "PR Context",
    state: "done",
    headline: prItem?.isDraft ? `Draft PR #${item.number} open` : `PR #${item.number} open`,
    subline: [branches, prItem?.author ? `by @${prItem.author}` : ""].filter(Boolean).join(" · "),
    chips: contextChips,
    preview: truncateText(prItem?.aiEvaluation?.summary || prItem?.priorityReason || "", 140),
    actionHint: "",
    target: { kind: "triage", repoPath: item.repoPath, prNumber: item.number },
  };

  const stages = [triageStage];

  if (isWritableFix) {
    const fixStage = buildIssueImplementStage(
      item,
      pipeline,
      thread,
      liveRun,
      true,
      postFix,
      nowMs,
    );
    fixStage.id = "fix";
    fixStage.title = "Fix PR";
    // A Hard fix that stopped or failed while it planned ended on this stage, the pull
    // request's one stage of its lane: not one it never reached.
    if (isPlanningPhase(pipeline) && ["stopped", "failed"].includes(pipeline.status)) {
      const failed = pipeline.status === "failed";
      fixStage.state = failed ? "failed" : "attention";
      fixStage.headline = failed ? "Planning failed" : "Planning stopped";
      fixStage.actionHint = failed ? "Inspect & Retry →" : "Retry Stage →";
    }

    stages.push(fixStage);
  }

  const reviewCi = buildReviewAndCiStage({
    prItem,
    prPipeline: isWritableFix ? item.prReviewPipeline : pipeline,
    ownerPipeline: isWritableFix ? pipeline : null,
    submittedPrReview:
      item.submittedPrReview ??
      item.prReviewPipeline?.prReviewSubmitted ??
      pipeline?.prReviewSubmitted ??
      null,
    thread,
    liveRun,
    postFix,
    hasPr: true,
    skippedByLocalEnd: false,
    nowMs,
    lane: isWritableFix ? [pipeline] : [],
    workAt: item.workAt ?? 0,
    unpushedFix: item.unpushedFix ?? null,
  });
  const merge = buildMergeStage({
    prItem,
    ownerPipeline: pipeline,
    thread,
    reviewCiNext: reviewCi.next,
    hasPr: true,
    skippedByLocalEnd: false,
    // As the Merge stage's dock offers Merge (hub-view.js, `availableEmbeddedKeyForStage`).
    mergesHere: Boolean((item.isActiveRepo && prMergeKey(item)) || elsewhereMergeId(item)),
  });
  stages.push(reviewCi, merge);

  const focusId = defaultStageForTimeline(stages);
  const focus = stages.find((s) => s.id === focusId) ?? stages[0];

  return finalizeTimeline("pr", stages, {
    headline: focus.headline,
    activity: focus.subline || focus.actionHint || focus.preview || "",
    tone: stageStateToTone(focus.state),
    microBadge: prMicroBadge(stages, prItem, isWritableFix ? item.prReviewPipeline : pipeline),
  });
}

// ---------------------------------------------------------------------------
// Track C — Draft Planning Session Lifecycle (Draft & Refine -> Sub-Issues & Export -> Launch)
// ---------------------------------------------------------------------------

function buildPlanTimeline(item) {
  const plan = item.plan;
  const running = Boolean(plan?.activeRunId) || plan?.status === "running";
  const ready = isPlanReadyToPublish(plan);
  const publishedCount = plan?.publishedIssues?.length ?? 0;
  const published = plan?.status === "published" || publishedCount > 0;
  const doc = plan?.document ?? null;
  const stepCount = doc?.steps?.length ?? 0;
  const subCount = plan?.subIssues?.length ?? 0;
  const judge = plan?.judge ?? null;

  const draftChips = [];
  if (stepCount > 0) draftChips.push({ label: `${stepCount} steps`, tone: "neutral" });
  if (judge?.verdict) {
    draftChips.push({
      label: `Judge: ${judge.verdict}`,
      tone: judge.verdict === "approve" ? "ok" : "warn",
    });
  }

  let draftState = "attention";
  let draftHeadline = "Draft your architecture plan";
  let draftHint = "Ask Planner to Draft →";
  if (running) {
    draftState = "active";
    draftHeadline = plan.activeRole === "judge" ? "Plan Judge critiquing…" : "Planner drafting…";
    draftHint = "";
  } else if (plan?.lastError) {
    draftState = "failed";
    draftHeadline = "Planning run failed";
    draftHint = "Retry Turn →";
  } else if (ready || published) {
    draftState = "done";
    draftHeadline = "Architecture spec drafted";
    draftHint = "";
  }

  const draftStage = {
    id: "plan",
    title: "Draft & Refine",
    state: draftState,
    headline: draftHeadline,
    subline: running ? (plan.live?.activity ?? "") : plan?.agent ? plannedBy(plan) : "",
    chips: draftChips,
    preview: truncateText(plan?.lastError || doc?.summary || plan?.goal || "", 140),
    actionHint: draftHint,
    target: { kind: "plan", planId: plan?.id ?? null, repoPath: item.repoPath },
  };

  const publishStage = {
    id: "publish",
    title: "Sub-Issues & Export",
    state: published ? "done" : ready && !running ? "attention" : "upcoming",
    headline: published
      ? publishedCount > 0
        ? `Published ${publishedCount} GitHub ${publishedCount === 1 ? "issue" : "issues"}`
        : "Published to GitHub"
      : ready
        ? subCount > 0
          ? `${subCount} sub-issues ready to publish`
          : "Ready to publish or export to docs/plans/"
        : "Complete draft before publishing",
    subline: "",
    chips: subCount > 0 ? [{ label: `${subCount} sub-issues`, tone: "accent" }] : [],
    preview: "",
    actionHint: !published && ready && !running ? "Publish or Save Plan →" : "",
    target: { kind: "plan_publish", planId: plan?.id ?? null, repoPath: item.repoPath },
  };

  const launchStage = {
    id: "launch",
    title: "Launch",
    state: published && !running ? "attention" : "upcoming",
    headline: published ? "Ready to launch implementation" : "Starts once published",
    subline: "",
    chips: [],
    preview: "",
    actionHint: published && !running ? "Launch Lane →" : "",
    target: { kind: "plan_launch", planId: plan?.id ?? null, repoPath: item.repoPath },
  };

  const stages = [draftStage, publishStage, launchStage];
  const focusId = defaultStageForTimeline(stages);
  const focus = stages.find((s) => s.id === focusId) ?? stages[0];

  return finalizeTimeline("plan", stages, {
    headline: focus.headline,
    activity: focus.subline || focus.actionHint || focus.preview || "",
    tone: stageStateToTone(focus.state),
    microBadge: running
      ? { label: "Planning…", tone: "live" }
      : plan?.lastError
        ? { label: "Failed", tone: "failed" }
        : published
          ? { label: "Published", tone: "done" }
          : ready
            ? { label: "Ready", tone: "accent" }
            : { label: "Draft", tone: "idle" },
  });
}

// ---------------------------------------------------------------------------
// Track D — Standalone Local Thread & Open Margin Notes
// ---------------------------------------------------------------------------

function buildThreadTimeline(item, nowMs) {
  const thread = item.thread ?? null;
  const review = summarizePostFixReview(item.postFixReview);

  // A reviewer at work is the Review stage's, not the run it reviews come alive again.
  const reviewer =
    item.postFixReview?.stages?.some((stage) => stage.id === item.liveRun?.id) && item.latestRun
      ? item.liveRun
      : null;
  const run = (reviewer ? null : item.liveRun) ?? item.latestRun ?? null;
  const reviewerWaits = runAttentionReason(reviewer);
  const pr = thread?.pullRequest ?? null;
  const isLiveRun = Boolean(run && isLive(run));
  const permOrQuestion = runAttentionReason(run);
  const cancelledOrUnfinished =
    run &&
    !isLiveRun &&
    // The thread went on since: its pull request, or what was applied, has the next step.
    !pr &&
    thread?.state !== "applied" &&
    (run.status === "unfinished" ||
      (run.status === "ended" && (endReason(run) ?? "end_turn") !== "end_turn"));

  let runState = "done";
  let runHeadline = run?.readOnly ? "Read-only ask answered" : "Changes ready in worktree";
  let runHint = "";
  if (permOrQuestion) {
    runState = "attention";
    runHeadline = permOrQuestion;
    runHint = "Respond Now →";
  } else if (isLiveRun) {
    runState = "active";
    runHeadline = "Agent working…";
  } else if (run?.status === "failed") {
    runState = "failed";
    runHeadline = "Run failed";
    runHint = "Inspect Error →";
  } else if (cancelledOrUnfinished) {
    runState = "attention";
    runHeadline = run.status === "unfinished" ? "Run interrupted" : "Run stopped";
    runHint = "Follow Up or Discard →";
  }

  const failureDetail = run && Array.isArray(run.entries) ? runFailure(run) : run?.problem;
  const runStage = {
    id: "run",
    title: run?.readOnly ? "Ask" : "Run",
    state: runState,
    headline: runHeadline,
    subline: runAgentSubline(run, null, nowMs),
    chips: run?.id ? [{ label: run.id, tone: "neutral" }] : [],
    preview: truncateText(failureDetail ?? "", 140),
    actionHint: runHint,
    target: { kind: "thread_run", threadId: item.threadId, runId: run?.id ?? item.threadId },
  };

  if (run?.readOnly || thread?.mode === "read") {
    const stages = [runStage];

    return finalizeTimeline("thread", stages, {
      headline: runStage.headline,
      activity: runStage.subline || runStage.actionHint || runStage.preview,
      tone: stageStateToTone(runStage.state),
      microBadge: {
        label: runState === "active" ? "Asking" : runState === "failed" ? "Failed" : "Ask",
        tone: runState === "active" ? "live" : runState === "failed" ? "failed" : "idle",
      },
    });
  }

  let peerState = "upcoming";
  let peerHeadline = "Optional peer review";
  let peerHint = "";
  if (reviewerWaits) {
    peerState = "attention";
    peerHeadline = reviewerWaits;
    peerHint = "Respond Now →";
  } else if (review.live) {
    peerState = "active";
    peerHeadline = "Peer reviewers auditing changes…";
  } else if (review.failed) {
    peerState = "failed";
    peerHeadline = "Peer review failed";
    peerHint = "Inspect Review →";
  } else if (review.stopped) {
    peerState = "attention";
    peerHeadline = "Peer review stopped";
    peerHint = "Inspect or Re-run Review →";
  } else if (review.findings > 0) {
    peerState = "attention";
    peerHeadline = `${review.findings} ${review.findings === 1 ? "finding" : "findings"} to address`;
    peerHint = "Review Findings →";
  } else if (item.postFixReview) {
    peerState = "done";
    peerHeadline = review.label || "Peer review clean";
  } else if (thread?.state === "applied" || pr) {
    peerState = "skipped";
    peerHeadline = "Skipped";
  }

  const peerStage = {
    id: "peer_review",
    title: "Peer Review",
    state: peerState,
    headline: peerHeadline,
    subline: "",
    chips: review.findings > 0 ? [{ label: `${review.findings} findings`, tone: "warn" }] : [],
    preview: "",
    actionHint: peerHint,
    target: { kind: "thread_review", threadId: item.threadId },
  };

  const hasChanges = Boolean(thread && (!thread.fork || !thread.tip || thread.tip !== thread.fork));
  let finishState = "upcoming";
  let finishHeadline = "Apply locally or open PR";
  let finishHint = "";
  if (pr?.state === "merged" || thread?.state === "applied") {
    finishState = "done";
    finishHeadline = pr?.state === "merged" ? "PR merged" : "Applied to working tree";
  } else if (pr?.state === "closed") {
    finishState = "failed";
    finishHeadline = `PR #${prNumberOf(pr.url) ?? ""} closed on GitHub`.trim();
    finishHint = "Clean Up Worktree →";
  } else if (pr?.state === "open") {
    finishState = "attention";
    finishHeadline = `PR #${prNumberOf(pr.url) ?? ""} open`.trim();
    finishHint = "Manage PR →";
  } else if (thread?.state === "discarded") {
    finishState = "skipped";
    finishHeadline = "Discarded";
  } else if (runState === "done" && !reviewer) {
    if (hasChanges) {
      finishState = "attention";
      finishHeadline = "Ready to apply or open PR";
      finishHint = "Apply or Open PR →";
    } else {
      finishState = "upcoming";
      finishHeadline = thread ? "No committed changes yet" : "Loading worktree state…";
    }
  }

  const finishStage = {
    id: "apply_or_pr",
    title: "Apply / Open PR",
    state: finishState,
    headline: finishHeadline,
    subline: thread?.branch ?? "",
    chips: [],
    preview: "",
    actionHint: finishHint,
    target: { kind: "thread_finish", threadId: item.threadId },
  };

  const stages = [runStage, peerStage, finishStage];
  const focusId = defaultStageForTimeline(stages);
  const focus = stages.find((s) => s.id === focusId) ?? stages[0];

  return finalizeTimeline("thread", stages, {
    headline: focus.headline,
    activity: focus.subline || focus.actionHint || focus.preview || "",
    tone: stageStateToTone(focus.state),
    microBadge:
      runState === "active" || peerState === "active"
        ? { label: "Working", tone: "live" }
        : runState === "failed" || peerState === "failed" || finishState === "failed"
          ? { label: "Failed", tone: "failed" }
          : { label: "Local", tone: "attention" },
  });
}

function buildOpenNotesTimeline(item) {
  const count = item.openNotes?.length ?? 0;
  const stage = {
    id: "notes",
    title: "Open Margin Notes",
    state: count > 0 ? "attention" : "done",
    headline: count === 1 ? "1 unsent margin note ready" : `${count} unsent margin notes ready`,
    subline: "Review notes and send to an agent in an isolated worktree",
    chips: [{ label: `${count} ${count === 1 ? "note" : "notes"}`, tone: "accent" }],
    preview: truncateText(item.openNotes?.[0]?.body ?? "", 140),
    actionHint: count > 0 ? "Review & Send →" : "",
    target: { kind: "open_notes" },
  };
  return finalizeTimeline("open-notes", [stage], {
    headline: stage.headline,
    activity: stage.subline,
    tone: count > 0 ? "attention" : "idle",
    microBadge: { label: `${count} open`, tone: "attention" },
  });
}

function stageStateToTone(state) {
  if (state === "active") return "busy";
  if (state === "failed") return "failed";
  if (state === "attention") return "attention";
  if (state === "done") return "done";

  return "idle";
}

function issueMicroBadge(stages, hubItem, pipeline, prItem) {
  const byId = new Map(stages.map((s) => [s.id, s]));
  const failed = stages.find((s) => s.state === "failed");
  if (failed) {
    if (failed.id === "review_ci") {
      if (isConflictingPr(prItem)) return { label: "Conflicts", tone: "failed" };
      if ((prItem?.checks ?? []).some(isFailingCheck) || prItem?.checksState === "failing") {
        return { label: "CI failing", tone: "failed" };
      }

      return { label: "Review failed", tone: "failed" };
    }

    return { label: `${failed.title} failed`, tone: "failed" };
  }

  const active = stages.find((s) => s.state === "active");
  if (active) {
    if (active.id === "triage") return { label: "Eval…", tone: "live" };
    if (active.id === "plan") return { label: "Planning…", tone: "live" };
    if (active.id === "implement") return { label: "Working", tone: "live" };
    if (active.id === "review_ci") return { label: "CI / Review", tone: "live" };

    return { label: active.title, tone: "live" };
  }

  if (byId.get("plan")?.state === "attention") {
    return {
      label: pipeline?.status === "awaitingGate" ? "Plan Gate" : "Plan",
      tone: "attention",
    };
  }

  if (byId.get("implement")?.state === "attention")
    return { label: "Needs you", tone: "attention" };

  if (byId.get("open_pr")?.state === "attention") return { label: "Open PR", tone: "attention" };

  if (byId.get("review_ci")?.state === "attention")
    return { label: "Review PR", tone: "attention" };

  if (byId.get("merge")?.state === "attention") return { label: "Merge", tone: "done" };

  if (hubItem?.aiEvaluation?.relevance === "possiblyFixed") {
    return { label: "Fixed?", tone: "attention" };
  }

  if (hubItem?.priority) return { label: hubItem.priority, tone: "idle" };

  return { label: "Open", tone: "idle" };
}

function prMicroBadge(stages, prItem, reviewPipeline) {
  const failed = stages.find((s) => s.state === "failed");
  if (failed) {
    if (failed.id === "fix" || failed.id === "implement") {
      return { label: "Fix failed", tone: "failed" };
    }

    if (reviewPipeline?.status === "failed") return { label: "Review failed", tone: "failed" };
    if (isConflictingPr(prItem)) return { label: "Conflicts", tone: "failed" };

    return { label: "CI failing", tone: "failed" };
  }

  const active = stages.find((s) => s.state === "active");
  if (active) {
    return {
      label: active.id === "fix" || active.id === "implement" ? "Fixing…" : "Reviewing",
      tone: "live",
    };
  }

  const byId = new Map(stages.map((s) => [s.id, s]));
  if (byId.get("fix")?.state === "attention" || byId.get("implement")?.state === "attention") {
    return { label: "Needs you", tone: "attention" };
  }

  if (byId.get("merge")?.state === "attention") return { label: "Merge", tone: "done" };

  if (byId.get("review_ci")?.state === "attention") {
    return { label: prItem?.isDraft ? "Draft" : "Review", tone: "attention" };
  }

  return { label: prItem?.isDraft ? "Draft" : "Open PR", tone: "idle" };
}

// Entry point: builds the rich Timeline object for any `UnifiedItem`.
export function buildItemTimeline(item, { nowMs = Date.now() } = {}) {
  if (!item) return null;
  switch (item.kind) {
    case "issue":
      return buildIssueTimeline(item, nowMs);
    case "pr":
      return buildPrTimeline(item, nowMs);
    case "plan":
      return buildPlanTimeline(item);
    case "thread":
      return buildThreadTimeline(item, nowMs);
    case "open-notes":
      return buildOpenNotesTimeline(item);
    default:
      return null;
  }
}
