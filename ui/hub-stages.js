// Which stage of an item shows what: its own page or the Work or Plan view, which side of a stage
// with two, and where the work of another repository stands.

import { laneLabel, prQuickFixAction, unpushedState } from "./hub.js";
import { canRetryPipeline, pipelineStatusLabel, prNumberOf } from "./runs-overview.js";
import {
  buildItemTimeline,
  isEmbeddablePipeline,
  issueStageOfPipeline,
  prMergeKey,
} from "./timeline-model.js";
import { elsewhereMergeId } from "./timeline-model.js";

export { elsewhereMergeId };

// Resolves the effective PR record across active-repo `Thread.pullRequest` (which carries
// `lastPushed` + `thread.tip`, not `hasUnpushedCommits`) and `HubPipelineSummary.pullRequest`.
export function effectiveStagePr(item, pipe = null) {
  return (
    item?.prThread?.pullRequest ??
    item?.thread?.pullRequest ??
    pipe?.pullRequest ??
    item?.hubItem?.pipeline?.pullRequest ??
    null
  );
}

// What the Triage stage's last-run row says of finished pipeline `pipe` of Hub item `item`, with
// `selected` the timeline item when the item's repository is the open one (its threads are read
// then): `{ summaryText, pr, linkedOpenPr, threadState, readyWritablePr, readyForAction }`. A
// read-only PR review's thread ends once its run does, so its "discarded" says nothing of the
// engineer: the review waits to be submitted, or was, in any repository, and one that failed or
// was stopped says only that. A review of a pull request since closed or merged waits for
// nothing.
export function lastRunSummary(item, pipe, selected = null) {
  const pr = effectiveStagePr(selected, pipe);
  const threadState =
    selected?.thread?.state ?? pipe.threadState ?? item.pipeline?.threadState ?? null;
  const prSubmitted = Boolean(pipe.prReviewSubmitted ?? item.pipeline?.prReviewSubmitted);
  const prNum = prNumberOf(pr?.url);
  const linkedOpenPr = item.kind === "issue" && !pr ? (item.linkedPr ?? null) : null;
  const readOnlyPrReview = item.kind === "pullRequest" && !pipe.writablePr;
  const readyWritablePr =
    pipe.status === "completed" &&
    item.kind === "pullRequest" &&
    pipe.writablePr &&
    threadState === "open" &&
    pr?.state === "open" &&
    hasUnpushedStageCommits(selected, pr);
  const lane = `${laneLabel(pipe.lane)} Lane`;
  let summaryText = `${lane} · ${pipelineStatusLabel(pipe.status)}`;
  if (pipe.status === "needsDecision") {
    summaryText = `${lane} · Needs your decision`;
  } else if (readyWritablePr) {
    summaryText = `${lane} · Completed — Ready to Review & Push`;
  } else if (pr) {
    const draftSuffix = pr.state === "open" && pr.isDraft ? " · draft" : "";
    summaryText = `${lane} · ${prNum ? `PR #${prNum}` : "PR"} (${pr.state}${draftSuffix})`;
  } else if (linkedOpenPr) {
    const suffix = linkedOpenPr.isDraft ? "open · draft" : "open";
    summaryText = `${lane} · PR #${linkedOpenPr.number} (${suffix})`;
  } else if (
    !readOnlyPrReview &&
    (((pipe.status === "failed" || pipe.status === "stopped") &&
      !canRetryPipeline(pipe, threadState)) ||
      (pipe.status === "completed" && (threadState === "discarded" || threadState === "applied")))
  ) {
    // Discarded at its Plan Gate, or its thread ended since (once it finished too, with no
    // pull request): the lanes below start it again.
    const ended = threadState === "applied" ? "Applied" : "Discarded";
    summaryText = `${lane} · ${pipelineStatusLabel(pipe.status)} · ${ended}`;
  } else if (pipe.status === "completed" && item.kind === "issue" && threadState === "open") {
    summaryText = `${lane} · Completed — Ready to Open PR`;
  } else if (pipe.status === "completed" && readOnlyPrReview) {
    summaryText = prSubmitted
      ? `${lane} · Review Submitted`
      : `${lane} · Completed — Ready to Submit Review`;
  }

  const readyForAction =
    pipe.status === "needsDecision" ||
    readyWritablePr ||
    (pipe.status === "completed" &&
      ((item.kind === "issue" && !pr && !linkedOpenPr && threadState === "open") ||
        (readOnlyPrReview && !prSubmitted && (!pr || pr.state === "open"))));

  return { summaryText, pr, linkedOpenPr, threadState, readyWritablePr, readyForAction };
}

// Where the stage's own commits stand against the open PR branch (`unpushedState`): "none",
// "push", or "outdated" when they were made on a head the pull request moved on from.
export function stageCommitsState(item, pr = null) {
  const effective = pr ?? effectiveStagePr(item, item?.pipeline);
  if (!effective) return "none";
  if (effective.hasUnpushedCommits) return "push";
  if (effective.outOfDate) return "outdated";

  const activeThread = item?.prThread?.pullRequest ? item.prThread : item?.thread;
  if (activeThread?.state === "discarded") return "none";

  const hub = item?.kind === "pr" ? item.hubItem : item?.linkedPrItem;

  return unpushedState(effective, activeThread?.tip ?? null, hub);
}

// Whether local worktree commits exist that have not yet been pushed to the open PR branch, and
// may be: not those made on a head the pull request moved on from.
export function hasUnpushedStageCommits(item, pr = null) {
  return stageCommitsState(item, pr) === "push";
}

// Whether `item` has a pull request, as the Hub read it from GitHub or as the thread that opened
// it holds it.
export function itemHasPr(item) {
  if (!item) return false;
  if (item.kind === "pr") return true;
  return Boolean(item.linkedPrItem || effectiveStagePr(item, item.pipeline));
}

// The ids of `items` whose pull request is new since `had`, a Map of id to whether it had one,
// which is brought up to date. An item seen for the first time is not new: nothing was shown
// of it without the pull request. Nor is one without a pull request while `isPending(item)`,
// its thread being read: it is left as it was, so that a thread read again is no arrival.
export function prArrivals(had, items, isPending = () => false) {
  const arrived = [];
  const seen = new Set();
  for (const item of items) {
    if (!item?.id || item.kind !== "issue") continue;

    seen.add(item.id);
    const has = itemHasPr(item);
    if (!has && isPending(item)) continue;
    if (has && had.get(item.id) === false) arrived.push(item.id);
    had.set(item.id, has);
  }

  for (const id of had.keys()) {
    if (!seen.has(id)) had.delete(id);
  }

  return arrived;
}

export const NO_REVIEW = { state: "none", source: null, findings: 0, why: null };

// The Review stage of `item`'s timeline, or null: what it waits for (`next`) and where the
// review of its pull request stands (`review`) are read there by every dock that offers to
// review it, mark it ready or merge it, so that they lead with the same thing as its headline.
export function reviewStageOf(item) {
  if (!item) return null;
  const timeline = item.timeline ?? buildItemTimeline(item);
  return timeline?.stages?.find((stage) => stage.id === "review_ci") ?? null;
}

// Where the review of the pull request of `item` stands (timeline-model.js, `reviewStanding`).
export function reviewStandingOf(item) {
  return reviewStageOf(item)?.review ?? NO_REVIEW;
}

// Resolves whether `(item, stage)` should host `runsView` or `planView` inline inside the Right
// Action Workbench, returning `{ kind, key, prViewTab, canToggleNative, ... }` or null.
export function resolveEmbeddedTarget(
  item,
  stage,
  {
    planSubMode = "gate",
    reviewSubMode = "embedded",
    mergeSubMode = "checklist",
    localPipelineIds = null,
  } = {},
) {
  if (!item || !stage) return null;

  if (item.kind === "plan" && item.plan?.id) {
    return { kind: "plan", key: item.plan.id, prViewTab: null, canToggleNative: false };
  }

  if (item.kind === "open-notes") {
    return { kind: "runs", key: "open-notes", prViewTab: null, canToggleNative: false };
  }

  if (item.kind === "thread" && item.threadId) {
    if (stage.id === "peer_review" && item.postFixReview) {
      return {
        kind: "runs",
        key: `thread:${item.threadId}:review`,
        prViewTab: null,
        canToggleNative: false,
      };
    }

    return {
      kind: "runs",
      key: `thread:${item.threadId}`,
      prViewTab: null,
      canToggleNative: false,
    };
  }

  // Issues with an attached Planning Mode session can embed `planView` on their `plan` stage
  // regardless of which repo is currently open in Code mode (Plan API is multi-repo). When both
  // a Hard-Lane Plan Gate and an attached Draft Plan exist, `planSubMode` toggles between them.
  // A gate of another repository is not embedded: its native card leads there (#245).
  if (item.kind === "issue" && stage.id === "plan") {
    // Another repository's lane that ended while it planned: its card says so (#359).
    if (endedElsewhere(item, stage) && planSubMode !== "plan") return null;

    const gate = planGateOf(item, localPipelineIds);
    if (gate && (!item.plan?.id || planSubMode !== "plan")) {
      if (!gate.here) return null;

      return {
        kind: "runs",
        key: `pipeline:${gate.pipe.id}`,
        prViewTab: null,
        canToggleNative: false,
      };
    }

    if (item.plan?.id) {
      return { kind: "plan", key: item.plan.id, prViewTab: null, canToggleNative: false };
    }

    return null;
  }

  if (!item.isActiveRepo) return null;

  const pipe = isEmbeddablePipeline(item.pipeline, localPipelineIds) ? item.pipeline : null;
  const prReviewPipe = isEmbeddablePipeline(item.prReviewPipeline, localPipelineIds)
    ? item.prReviewPipeline
    : null;
  const prRecord = effectiveStagePr(item, pipe);

  if (item.kind === "issue") {
    if (stage.id === "implement" && pipe) {
      return { kind: "runs", key: `pipeline:${pipe.id}`, prViewTab: null, canToggleNative: false };
    }

    if (stage.id === "open_pr" && pipe && !item.linkedPrItem) {
      return { kind: "runs", key: `pipeline:${pipe.id}`, prViewTab: null, canToggleNative: false };
    }

    if (stage.id === "review_ci") {
      const targetPipe = prReviewPipe ?? (pipe && (prRecord || item.linkedPrItem) ? pipe : null);
      if (targetPipe && reviewSubMode !== "ci") {
        return {
          kind: "runs",
          key: `pipeline:${targetPipe.id}`,
          prViewTab: targetPipe.writablePr || targetPipe === pipe ? null : "review",
          canToggleNative: true,
        };
      }

      if (!targetPipe && item.thread?.id && reviewSubMode !== "ci") {
        return {
          kind: "runs",
          key: `thread:${item.thread.id}`,
          prViewTab: null,
          canToggleNative: true,
        };
      }

      return null;
    }

    if (stage.id === "merge") {
      const mergePipe = prReviewPipe?.writablePr
        ? prReviewPipe
        : pipe && (prRecord || item.linkedPrItem)
          ? pipe
          : null;
      const mergeKey = mergePipe
        ? `pipeline:${mergePipe.id}`
        : item.thread?.id
          ? `thread:${item.thread.id}`
          : null;
      if (mergeKey && mergeSubMode === "embedded") {
        return {
          kind: "runs",
          key: mergeKey,
          prViewTab: null,
          canToggleNative: true,
        };
      }

      return null;
    }
  }

  if (item.kind === "pr") {
    if (stage.id === "fix" && pipe) {
      return { kind: "runs", key: `pipeline:${pipe.id}`, prViewTab: null, canToggleNative: false };
    }
    if (stage.id === "review_ci") {
      if (pipe && reviewSubMode !== "ci") {
        return {
          kind: "runs",
          key: `pipeline:${pipe.id}`,
          prViewTab: pipe.writablePr ? null : "review",
          canToggleNative: Boolean(item.hubItem),
        };
      }
      if (!pipe && item.thread?.id && reviewSubMode !== "ci") {
        return {
          kind: "runs",
          key: `thread:${item.thread.id}`,
          prViewTab: null,
          canToggleNative: Boolean(item.hubItem),
        };
      }

      return null;
    }
    if (stage.id === "merge") {
      const mergeKey = prMergeKey(item, localPipelineIds);
      if (mergeKey && mergeSubMode === "embedded") {
        return {
          kind: "runs",
          key: mergeKey,
          prViewTab: null,
          canToggleNative: true,
        };
      }

      return null;
    }
  }

  return null;
}

function hasPlanStages(pipe) {
  return (pipe.stages ?? []).some((s) => s.kind === "plan" || s.kind === "planJudge");
}

// The lane pipeline whose plan issue `item`'s Plan stage shows, as `{ pipe, here }`, or null.
// `here`: it runs in the project open in this window and can be embedded; any of its plan
// stages counts. Else, one of another repository counts only while its plan waits at the gate
// or is being drafted, the page leading there (`buildPlanBridgeStage`'s `gateElsewhere`).
export function planGateOf(item, localPipelineIds = null) {
  const pipe = item?.pipeline;
  if (!pipe?.id) return null;

  if (item.isActiveRepo) {
    if (!isEmbeddablePipeline(pipe, localPipelineIds)) return null;

    return pipe.status === "awaitingGate" || hasPlanStages(pipe) ? { pipe, here: true } : null;
  }

  const drafting =
    pipe.status === "running" &&
    ["plan", "planJudge"].includes(pipe.stages?.[pipe.currentStage ?? 0]?.kind);

  return pipe.status === "awaitingGate" || drafting ? { pipe, here: false } : null;
}

// Whether an Issue's `plan` stage has BOTH a Hard-Lane Plan Gate and an attached Draft Plan.
// So has one of another repository whose lane stopped or failed while it planned
// (`endedElsewhere`): its card first, then the attached plan.
export function hasDualPlanModes(item, stage, { localPipelineIds = null } = {}) {
  if (!item || item.kind !== "issue" || stage?.id !== "plan" || !item.plan?.id) return false;
  return Boolean(planGateOf(item, localPipelineIds)) || endedElsewhere(item, stage);
}

// What a pull request's page says of a fix of it that is not pushed (`unpushedFixOf` in
// hub-model.js): `{ pipelineId, text, shown }`, or null when none waits. `shown` is whether the
// page shows the fix's thread in place of its own pipeline: as the engineer `chose` of this
// fix (`{ pipelineId, shown }`; a choice of an earlier fix says nothing of a later one), and
// until then when pushing is what the Review stage, the one open, waits for. A fix made on a
// head the pull request moved on from (`outdated`) is said to be out of date, and never leads.
export function fixNoticeOf(item, stage, chose = null) {
  const fix = item?.unpushedFix ?? null;
  if (!fix || !item.isActiveRepo) return null;

  const leads = stage?.id === "review_ci" && stage.next === "push" && Boolean(stage.unpushedFix);
  const shown = chose?.pipelineId === fix.pipelineId ? chose.shown : leads;
  const by = fix.agent || "an agent";
  const text = fix.outdated
    ? shown
      ? `The earlier fix by ${by}, out of date: the pull request moved on after it`
      : `An earlier fix by ${by} is out of date: the pull request moved on after it`
    : shown
      ? `The fix by ${by}, not pushed yet`
      : `A fix by ${by} is not pushed yet`;

  return { pipelineId: fix.pipelineId, text, shown, outdated: Boolean(fix.outdated) };
}

// Whether the embedded side of an issue's Review stage is the work that built it: so it is
// unless a pipeline of the pull request's own, its review or its fix, is there to show. That
// side is then the way back to the work, and the stage's own page is the review.
export function reviewEmbedsBuild(item, { localPipelineIds = null } = {}) {
  return item?.kind === "issue" && !isEmbeddablePipeline(item.prReviewPipeline, localPipelineIds);
}

// Which side of the Review stage opens: "embedded", a pipeline of the pull request, or "ci",
// the stage's own page: the pull request, how ready it is and its checks, whose Fix is what one
// in conflict or with a red check waits for. An issue whose embedded side would be the work
// that built it opens on its own page, so that a pull request once open is what shows, not the
// build again. A pipeline of the pull request that failed keeps its run in view, with its error
// and Retry, and so does a run that asks something or still changes the work: its own page
// would have nothing to answer it with.
export function reviewSubModeFor(item, stage, { localPipelineIds = null } = {}) {
  if (stage?.id !== "review_ci") return "embedded";

  const pr = item.kind === "pr" ? item.hubItem : item.linkedPrItem;
  if (stage.byChecks && prQuickFixAction(pr)) return "ci";
  if (stage.next === "respond" || stage.next === "work") return "embedded";

  return reviewEmbedsBuild(item, { localPipelineIds }) ? "ci" : "embedded";
}

// Whether an active-repo PR pipeline or thread exists that can be toggled into embedded view
// from the `review_ci` or `merge` stage header.
export function availableEmbeddedKeyForStage(item, stage, { localPipelineIds = null } = {}) {
  if (!item?.isActiveRepo || !stage) return null;

  const pipe = isEmbeddablePipeline(item.pipeline, localPipelineIds) ? item.pipeline : null;
  const prReviewPipe = isEmbeddablePipeline(item.prReviewPipeline, localPipelineIds)
    ? item.prReviewPipeline
    : null;
  const prRecord = effectiveStagePr(item, pipe);
  if (stage.id === "review_ci") {
    if (item.kind === "issue") {
      const target = prReviewPipe ?? (pipe && (prRecord || item.linkedPrItem) ? pipe : null);
      if (target) return `pipeline:${target.id}`;
      if (item.thread?.id) return `thread:${item.thread.id}`;

      return null;
    }
    if (item.kind === "pr") {
      if (pipe) return `pipeline:${pipe.id}`;
      if (item.thread?.id) return `thread:${item.thread.id}`;
    }
  }

  if (stage.id === "merge") {
    if (item.kind === "issue") {
      const target = prReviewPipe?.writablePr
        ? prReviewPipe
        : pipe && (prRecord || item.linkedPrItem)
          ? pipe
          : null;
      if (target) return `pipeline:${target.id}`;
      if (item.thread?.id) return `thread:${item.thread.id}`;

      return null;
    }
    if (item.kind === "pr") return prMergeKey(item, localPipelineIds);
  }

  return null;
}

// The run of `item`'s pipeline, of another repository, that its Stop stops there (issue
// #340): the one that waits for the engineer, else the one at work while the pipeline runs in
// this process. Null when nothing of it runs here: another Postil process's runner no route
// of this one reaches.
export function runToStopOf(item) {
  const pipe = item?.pipeline;
  if (item?.isActiveRepo || !pipe?.id || pipe.runsElsewhere) return null;
  if (pipe.waiting?.runId) return pipe.waiting.runId;

  return pipe.status === "running" ? (pipe.activeRunId ?? null) : null;
}

// How pipeline `pipe` of `repoName`, another repository, stands there: `title` for its card,
// `state` for its hint, null while it runs, and `why` one switches there.
export function standsElsewhere(pipe, repoName) {
  if (pipe.status === "completed")
    return { title: `Built in ${repoName}`, state: "is done there", why: "to see its work" };
  if (pipe.status === "needsDecision")
    return {
      title: `Needs your decision in ${repoName}`,
      state: "stopped there for your decision",
      why: "to decide",
    };
  if (pipe.status === "failed")
    return { title: `Failed in ${repoName}`, state: "failed there", why: "to see its work" };
  if (pipe.status === "stopped")
    return { title: `Stopped in ${repoName}`, state: "stopped there", why: "to see its work" };

  return { title: `It runs in ${repoName}`, state: null, why: "to follow it" };
}

// The stage of `item`, of another repository, where its pipeline stopped or failed there, or
// null: for an issue, Plan when it ended while it planned, else Implement
// (`issueStageOfPipeline`); for a pull request, the Fix stage of its fix (`writablePr`).
export function endedStageElsewhere(item) {
  const pipe = item?.pipeline;
  if (item?.isActiveRepo || !pipe?.id) return null;
  if (pipe.status !== "failed" && pipe.status !== "stopped") return null;
  if (item.kind === "issue") return issueStageOfPipeline(pipe);

  return item.kind === "pr" && pipe.writablePr ? "fix" : null;
}

// Whether `stage` of `item`, of another repository, is where its pipeline stopped or failed:
// nothing runs there, and its card says so (`buildEndedElsewhereCard`). A Hard lane that ended
// while it built keeps its Plan stage, which it passed, as it was. One that ended while it
// planned says so on its Plan stage over an attached plan too, which the stage's Plan side
// still shows (`hasDualPlanModes`), while Retry can run it again: once its thread has ended (a
// plan discarded at its gate), the attached plan is the stage again, to start over from.
export function endedElsewhere(item, stage) {
  if (!stage?.id || stage.id !== endedStageElsewhere(item)) return false;
  const pipe = item.pipeline;
  return stage.id !== "plan" || !item.plan || canRetryPipeline(pipe, pipe.threadState ?? null);
}

// The stages of an issue's lane after the one where it ended (`endedStageElsewhere`).
const STAGES_AFTER = { plan: ["implement", "open_pr"], implement: ["open_pr"] };

// The stage where the pipeline of `item`, an issue of another repository, stopped or failed,
// when `stage` comes after it: nothing reached `stage` (issue #359). Else null.
export function endedBeforeElsewhere(item, stage) {
  const at = item?.kind === "issue" ? endedStageElsewhere(item) : null;
  return at && STAGES_AFTER[at].includes(stage?.id) ? at : null;
}

// What the stage where pipeline `pipe` ended says of why (`error` of its stage, as
// src/hub/pipelines.rs sums it up): the stage it is on, else the last that says; or null.
export function endedStageError(pipe) {
  const stages = pipe?.stages ?? [];
  return (
    stages[pipe?.currentStage]?.error ?? stages.findLast((stage) => stage.error)?.error ?? null
  );
}
