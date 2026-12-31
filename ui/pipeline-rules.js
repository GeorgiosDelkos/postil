// What a pipeline is to the item it works on: the stage it is at, what merges its pull request,
// and whether anything of it is left.

import { isLive } from "./run.js";
import { prNumberOf } from "./runs-overview.js";

// Both a full `PipelineStage` and the Hub's `HubPipelineStageSummary` carry `kind`; labels are
// not read, as lanes reword them.
export function isPlanStageEntry(stage) {
  return stage?.kind === "plan";
}

export function isPlanJudgeStageEntry(stage) {
  return stage?.kind === "planJudge";
}

// Whether `liveRun`, the live run of `pipeline`'s own work, carries out the engineer's answer to
// the decision it waited for: its status says it waits until that turn ends. An item's `liveRun`
// can be another pipeline's or thread's (hub-model.js joins them): ask its `isAnswered` instead.
export function isDecisionAnswered(pipeline, liveRun) {
  return pipeline?.status === "needsDecision" && isLive(liveRun);
}

// Whether the plan of `pipeline`, whose thread is in `threadState` (null when not known), is the
// engineer's to change by hand: no stage is at work, and no implementer ever started on it. The
// server refuses it otherwise (`edit_pipeline_plan`, src/run/pipeline.rs).
export function canEditPlan(pipeline, threadState = null) {
  if (!pipeline?.plan || pipeline.inOtherWindow || THREAD_ENDED.includes(threadState)) return false;
  if (!["awaitingGate", "failed", "stopped"].includes(pipeline.status)) return false;

  const stages = pipeline.stages ?? [];
  const isBuild = (stage) => stage?.kind === "implement";
  const began =
    stages.some((stage) => isBuild(stage) && stage.runId) ||
    (pipeline.earlierTries ?? []).some((done) => isBuild(stages[done.stage]));

  return !began && !pipeline.implementRunId;
}

// Whether `pipeline` ended at the judge of its plan, which the engineer may then go on without.
export function canSkipJudge(pipeline, threadState = null) {
  if (pipeline?.status !== "failed" && pipeline?.status !== "stopped") return false;
  if (!canEditPlan(pipeline, threadState)) return false;

  const stages = pipeline.stages ?? [];
  const ended = stages.find((stage) => stage.status === "failed") ?? stages[pipeline.currentStage];

  return isPlanJudgeStageEntry(ended);
}

export function isPlanningPhase(pipeline) {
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

// Effective thread/pipeline PR metadata (handles both active-repo `Thread.pullRequest` and
// non-active-repo `HubPipelineSummary.pullRequest`).
export function effectivePullRequest(thread, pipeline) {
  return thread?.pullRequest ?? pipeline?.pullRequest ?? null;
}

// The states of a thread that has ended.
export const THREAD_ENDED = ["applied", "discarded"];

// Whether `thread`, whose pull request merged or closed, still holds commits that were never
// pushed: they are nowhere else, and Postil retires no such thread by itself (src/run/ending.rs,
// `retire_if_safe`).
export function keepsUnpushed(thread) {
  const { state, lastPushed } = thread?.pullRequest ?? {};
  if (state !== "merged" && state !== "closed") return false;

  return Boolean(
    lastPushed && thread.tip && thread.tip !== lastPushed && !THREAD_ENDED.includes(thread.state),
  );
}

// What the stages say of the pull request, from the Hub's record of it (`prItem`), else from what
// Postil keeps of the one its thread opened (`pr`). The Hub holds only open ones, and the item made
// up for one it lost says how that ended (`endedAs`, hub-model.js): `gone` when that is not known.
export function pullRequestFacts(prItem, pr) {
  const ended = prItem ? prItem.endedAs : pr?.state;

  return {
    number: prItem?.number ?? (Number(prNumberOf(pr?.url)) || null),
    draft: prItem ? Boolean(prItem.isDraft) : Boolean(pr) && pr.isDraft !== false,
    open: prItem ? !ended : ended === "open",
    merged: ended === "merged",
    closed: ended === "closed" || ended === "gone",
    gone: ended === "gone",
  };
}

// Whether `pipe` can be shown in this window: it runs here and the runs view knows it.
export function isEmbeddablePipeline(pipe, localPipelineIds = null) {
  if (!pipe?.id || pipe.runsElsewhere) return false;
  if (localPipelineIds && !localPipelineIds.has(pipe.id)) return false;
  return true;
}

// The work that merges and pushes pull request item `item`, as a runs key, or null: a writable
// pipeline of its own, else the issue's pipeline whose thread opened it (`openedBy`, set only
// while that thread is open or evicted, hub-model-pipelines.js `opensHere`), else a thread of
// its own that still works on it. A read-only review's thread, or one applied or discarded, has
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

// Whether `pipeline`, an issue's of a repository that is not open, has work done that a pull
// request can be opened from, in place: a pipeline of this Postil, as in `mergesElsewhere`, which
// opened none yet.
export function opensElsewhere(pipeline) {
  if (!pipeline?.id || pipeline.runsElsewhere || pipeline.pullRequest) return false;

  return pipeline.status === "completed" && ["open", "evicted"].includes(pipeline.threadState);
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

export function effectiveThreadState(thread, pipeline) {
  return thread?.state ?? pipeline?.threadState ?? null;
}

// The stage of an issue's timeline that its lane pipeline `pipeline` is at, for the page to open
// on it: Plan while it plans, waits at its Plan Gate, or stopped there, else Implement. A Hard
// lane that has just started runs its planner, not its build.
export function issueStageOfPipeline(pipeline) {
  return isPlanningPhase(pipeline) ? "plan" : "implement";
}

// The same for a pull request's timeline.
export function prStageOfPipeline(pipeline) {
  return pipeline.writablePr ? "fix" : "review_ci";
}

// Whether issue `item`'s lane pipeline, which opened no pull request, was discarded once it
// stopped, failed or finished: at its Plan Gate, or after a Stop while it built. Its worktree is
// gone and its Retry refused, so no stage of it can run again. The issue then reads as one this
// lane never started, on its page and on its timeline lane (#336), the lane picker leading (or the
// pull request another opened for it). Read from the thread's state, so a pipeline discarded before
// it was told apart reads the same.
export function isItemLaneDiscarded(item) {
  const pipeline = item?.pipeline ?? null;
  const thread = item?.thread ?? null;

  return (
    !effectivePullRequest(thread, pipeline) &&
    effectiveThreadState(thread, pipeline) === "discarded" &&
    ["stopped", "failed", "completed"].includes(pipeline?.status)
  );
}
