// Stage-specific Right Action Workbench builders for the Unified Timeline Hub.
// Keeps `hub-view.js` focused on orchestration while providing reusable stage cards for
// PR Readiness & CI Checks, Plan summaries, Merge Readiness Checklists, upcoming/cross-repo
// stage bridges, and deterministic embedded `runsView` routing.

import { confirmPill, hero, lamps, pill } from "./cockpit-parts.js";
import { el, webUrl } from "./dom.js";
import { CONFIRM_AFTER_MS, actOnSecondClick } from "./second-click.js";
import { uiIcon } from "./ui-icons.js";
import { confirmOf } from "./confirm-keys.js";
import {
  checkBucket,
  checksRanOn,
  formatAge,
  isConflictingPr,
  laneLabel,
  openPrInfo,
  prQuickFixAction,
  summarizePrReadiness,
  unpushedState,
} from "./hub.js";
import {
  canRetryPipeline,
  isFailingCheck,
  isPipelineActive,
  pipelineStatusLabel,
  prNumberOf,
  pullWorkText,
} from "./runs-overview.js";
import {
  buildItemTimeline,
  elsewhereMergeId,
  evaluatePostedPrReview,
  isEmbeddablePipeline,
  isItemLaneDiscarded,
  issueStageOfPipeline,
  prMergeKey,
  summarizePostFixReview,
} from "./timeline-model.js";
import { planTag } from "./plan-helpers.js";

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

// Summarizes the Code Review row of the Merge Readiness Checklist consistently with
// `evaluatePostedPrReview`: only marks a locally posted review green when it was clean or
// followed by a completed, pushed Fix PR.
export function summarizeMergeCodeReview(
  item,
  { prHub = null, prThread = null, unpushed = false } = {},
) {
  const reviewDecision = prHub?.reviewDecision ?? null;
  const submittedReview =
    item?.submittedPrReview ??
    item?.prReviewPipeline?.prReviewSubmitted ??
    item?.pipeline?.prReviewSubmitted ??
    null;
  const fixPipeline = item?.pipeline?.writablePr
    ? item.pipeline
    : item?.prReviewPipeline?.writablePr
      ? item.prReviewPipeline
      : null;
  const activeThread = item?.prThread?.pullRequest ? item.prThread : (item?.thread ?? null);
  const {
    fixedAfterReview,
    fixSuppressesChangesRequested,
    reviewClearedWithoutFix,
    postedUnfixedFindingsCount,
    changesRequestedLocally,
  } = evaluatePostedPrReview({
    reviewSubmitted: submittedReview,
    fixPipeline,
    thread: activeThread,
    prItem: prHub,
    pr: prThread,
    ahead: unpushed,
  });

  if (reviewDecision === "APPROVED") {
    return { value: "Approved", tone: "done", icon: "check" };
  }

  if (reviewDecision === "CHANGES_REQUESTED" && !fixSuppressesChangesRequested) {
    return { value: "Changes requested", tone: "attention", icon: "alertCircle" };
  }

  if (fixedAfterReview) {
    return { value: "Review posted & fixes pushed", tone: "done", icon: "check" };
  }

  if (reviewClearedWithoutFix) {
    return { value: "Review posted", tone: "done", icon: "check" };
  }

  if (changesRequestedLocally) {
    return { value: "Changes requested", tone: "attention", icon: "alertCircle" };
  }

  if (postedUnfixedFindingsCount > 0) {
    return {
      value: `Review posted · ${postedUnfixedFindingsCount} ${postedUnfixedFindingsCount === 1 ? "finding" : "findings"}`,
      tone: "attention",
      icon: "alertCircle",
    };
  }

  if (submittedReview) {
    return { value: "Review posted", tone: "attention", icon: "alertCircle" };
  }

  return { value: "Awaiting review", tone: "neutral", icon: "issue" };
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

const NO_REVIEW = { state: "none", source: null, findings: 0, why: null };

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

// Every builder below returns `{ nodes, acts }`: what the stage shows, and the dock's actions
// for it with the main one last.

// How ready a pull request is: a light each for its review, checks, tests and E2E tests, then
// a row per check.
export function buildPrReadiness(
  prItem,
  {
    activePipe = false,
    lane = "easy",
    launching = false,
    onFixCi,
    fixIsMain = false,
    onMarkReady,
    // Where its review stands and what its Review stage waits for (`reviewStageOf`): Mark
    // ready leads only when that is next, and asks once more unless the review is done.
    standing = NO_REVIEW,
    next = null,
    // What the Review light says where GitHub and the pull request's own pipeline know of no
    // review, and one is on record here: `{ label, detail, tone }`.
    reviewHere = null,
  },
) {
  if (!prItem || prItem.kind !== "pullRequest") {
    return { nodes: [], acts: [], ran: false, checksRan: false };
  }

  const readiness = summarizePrReadiness(prItem);
  if (reviewHere && readiness.review.none) readiness.review = reviewHere;
  const hasConflicts = isConflictingPr(prItem);
  const lamp = (label, icon, { label: value, detail, tone }) => ({
    label,
    icon,
    value,
    tone,
    title: [value, detail].filter(Boolean).join(", "),
  });
  const nodes = [
    lamps([
      lamp("Review", "shieldCheck", readiness.review),
      lamp("Checks", "activity", readiness.failures),
      lamp("Tests", "check", readiness.tests),
      lamp("E2E", "sparkles", readiness.e2e),
    ]),
  ];

  const acts = [];
  const fixAction = !activePipe ? prQuickFixAction(prItem) : null;
  let fix = null;
  if (fixAction && onFixCi) {
    const ciLane = lane === "custom" ? "easy" : lane;
    const run = () => onFixCi(prItem, ciLane, fixAction);
    fix = fixIsMain
      ? mainPill(launching ? "Starting…" : fixAction.labelBase, "bolt", run)
      : pill("Fix", run, { icon: "bolt", key: "fix-ci" });
    fix.disabled = launching;
    fix.title = fixAction.resolveConflicts
      ? fixAction.kind === "conflicts_and_ci"
        ? "Postil merges the base branch, and the pull request's own agent resolves the conflicts. Fixing the failing checks is the next step"
        : "Postil merges the base branch, and the pull request's own agent resolves the conflicts"
      : `${fixAction.labelBase} in ${laneLabel(ciLane)} Lane`;
    if (!fixIsMain) acts.push(fix);
  }

  let ready = null;
  if (prItem.isDraft && onMarkReady) {
    ready = markReadyPill({
      standing,
      main: next === "ready" && !(fix && fixIsMain),
      checksRan: checksRanOn(prItem),
      armKey: markReadyArmKey(prItem),
      run: () => onMarkReady(prItem, ready),
    });
  }

  if (ready && !ready.classList.contains("dock-main")) acts.push(ready);
  if (fix && fixIsMain) acts.push(fix);
  if (ready?.classList.contains("dock-main")) acts.push(ready);

  if (readiness.counts.total > 0 || hasConflicts) {
    const rows = el("div", "row-card check-rows");
    const row = (bucket, name, detail, end = []) => {
      const line = el("div", `row-line tone-${CHECK_TONE[bucket]}`);
      line.title = [name, detail, bucket].filter(Boolean).join(" · ");
      const right = el("span", "row-end");
      right.append(...end);
      line.append(uiIcon(CHECK_ICON[bucket]), el("span", "row-name", name), right);
      rows.append(line);
    };
    if (hasConflicts) row("failed", "Merge conflicts", "with the base branch");
    for (const chk of readiness.sortedChecks) {
      const end = [];
      if (webUrl(chk.detailsUrl)) {
        const log = el("a", "icon-button");
        log.href = webUrl(chk.detailsUrl);
        log.rel = "noopener noreferrer";
        log.title = "Open the log on GitHub";
        log.setAttribute("aria-label", `Open the log of ${chk.name}`);
        log.append(uiIcon("externalLink"));
        end.push(log);
      }
      row(checkBucket(chk), chk.name, chk.workflowName, end);
    }

    nodes.push(rows);
  }

  if (prItem.ciFailureExcerpt) {
    nodes.push(el("pre", "hub-ci-excerpt", prItem.ciFailureExcerpt));
  }

  return {
    nodes,
    acts,
    ran: readiness.counts.total > 0 || hasConflicts,
    checksRan: checksRanOn(prItem),
  };
}

export const MARK_READY_LABEL = "Mark ready (starts CI)";

// What Mark ready reads once the draft's checks ran: marking it ready starts no CI then.
export const MARK_READY_RAN_LABEL = "Mark ready";

const markReadyLabel = (checksRan) => (checksRan ? MARK_READY_RAN_LABEL : MARK_READY_LABEL);

// Mark ready waits as long as every Merge does before a second click confirms (second-click.js).
export { CONFIRM_AFTER_MS };

const STANDING_SAYS = {
  none: {
    title: "not reviewed",
    tone: "you",
    armed: "Not reviewed · click again",
    why: "No review of it is on record.",
  },
  live: {
    title: "review running",
    tone: "work",
    armed: "Review runs · click again",
    why: "A review of it still runs.",
  },
  done: { title: "reviewed", tone: "done", armed: "", why: "" },
  stale: {
    title: "reviewed before the last commits",
    tone: "you",
    armed: "Review is old · click again",
    why: "Its review is of before the last commits.",
  },
  open: {
    title: "review found issues",
    tone: "you",
    armed: "Findings open · click again",
    why: "A review of it found what is still open.",
  },
  lane: {
    title: "reviewed in the lane",
    tone: "you",
    armed: "Lane review only · click again",
    why: "Only the lane that built it reviewed it.",
  },
};

const saysOf = (standing) => {
  const says = STANDING_SAYS[standing?.state] ?? STANDING_SAYS.none;
  if (standing?.state !== "open") return says;

  if (standing.why === "changes") {
    return {
      ...says,
      title: "changes requested",
      armed: "Changes asked · click again",
      why: "Changes were requested in a review of it.",
    };
  }

  const found = standing.findings;

  return { ...says, title: `${found} ${found === 1 ? "finding" : "findings"} open` };
};

// What Mark ready says of itself, so that nobody takes it for the review. `standing` is where
// the review stands (`reviewStandingOf`), `checksRan` whether any check ran on the draft.
export function markReadyTitle(standing, checksRan = false) {
  const what = checksRan
    ? "Promotes the draft on GitHub. Its checks already ran. It does not review the pull request."
    : "Promotes the draft on GitHub, which starts its CI. It does not review the pull request.";
  if (standing?.state === "done") return what;
  return `${what} ${saysOf(standing).why} A second click confirms.`;
}

// What Mark ready asks once it was clicked without a review that is done.
export function markReadyAsk(standing) {
  return saysOf(standing).armed;
}

// The button that marks a draft ready, named for what it does. It is the main one only when
// asked to be (`main`) and the review is done (`standing`): at any other standing it is never
// main, and its first click only asks, in the reason's own words. The review may have been
// done on GitHub, so it is asked, never refused. The second click runs `run`, unless it comes
// within [`CONFIRM_AFTER_MS`] of the first, and holding it down does nothing: the question is
// to be read. The focus leaving it, or [`ARMED_FOR_MS`] passing, takes the question back.
// `armKey` names the pull request (`markReadyArmKey`): a redraw between the two clicks draws
// it still asking, so the second click answers rather than asks again (second-click.js,
// `actOnSecondClick`). Only while it asks the same: a review that ends between the clicks
// asks anew, and the second click must not answer a question that was never read.
// Both wordings lie in the button, one over the other (cockpit.css, `.mark-ready-text`), so
// it keeps its width. Its `key` is the same whether it leads or not, so that the focus a
// redraw gives back by key never lands on it from another main button. `checksRan` is whether
// any check ran on the draft (`checksRanOn`): it then says nothing of starting CI.
export function markReadyPill({
  standing = NO_REVIEW,
  main = false,
  checksRan = false,
  key = "mark-ready",
  armKey = null,
  run,
  disabled = false,
  clock = Date.now,
}) {
  const sure = standing?.state === "done";
  const leads = main && sure;
  const label = markReadyLabel(checksRan);
  const button = pill(label, sure ? run : null, {
    main: leads,
    tone: leads ? "cyan" : null,
    icon: "pr",
    key,
    disabled,
  });
  if (leads) button.classList.add("dock-main");
  button.classList.add("mark-ready");
  button.title = markReadyTitle(standing, checksRan);
  if (sure) return button;

  const text = button.lastChild;
  text.textContent = "";
  text.classList.add("mark-ready-text");
  text.append(
    el("span", "mark-ready-say", label),
    el("span", "mark-ready-ask", markReadyAsk(standing)),
  );
  const disarm = () => button.classList.remove("is-armed");
  actOnSecondClick(button, {
    armKey: armKey === null ? null : `${armKey}?${markReadyAsk(standing)}`,
    confirmAfter: CONFIRM_AFTER_MS,
    hold: false,
    clock,
    arm: () => button.classList.add("is-armed"),
    disarm,
    act: () => {
      disarm();
      run();
    },
  });

  return button;
}

// The `armKey` of the Mark ready of the pull request `pr` (`markReadyPill`), the same wherever
// it is drawn.
export function markReadyArmKey(pr) {
  return pr ? `mark-ready:${pr.repoPath}::${pr.number}` : null;
}

// What the dock of an issue's Review stage offers, in order, the main one last and marked so:
// `[{ id, main }]`. `next` is what the stage waits for and `standing` where the review stands
// (`reviewStageOf`). The ids: "work" goes to the work, to answer a run, see it or push;
// "review" starts or shows a review; "findings" shows what one found; "pr" goes to the pull
// request's own item; "fix" is the checks' quick fix; "ready" marks the draft ready; "merge"
// goes on to the merge. `can` names the ones the item has a way to. Mark ready leads only when
// it is what is next, which it is only once the review is done; a pull request that is merged
// or closed, `prState`, offers nothing.
export function reviewStageActs({
  next = null,
  standing = NO_REVIEW,
  prState = "open",
  isDraft = false,
  can = {},
} = {}) {
  if (prState !== "open") return [];

  const toWork = ["respond", "work", "push"].includes(next);
  const wanted =
    next === "wait"
      ? standing.state === "live" && "review"
      : next in STAGE_LEADS
        ? STAGE_LEADS[next]
        : "review";
  const lead = wanted && can[wanted] && (wanted !== "ready" || isDraft) ? wanted : null;
  const acts = [];
  // New commits are reviewed before they are pushed; a run that asks is answered first.
  if (can.review && lead !== "review" && !["respond", "work"].includes(next)) {
    acts.push({ id: "review", main: false });
  }

  if (isDraft && can.ready && lead !== "ready" && !toWork) acts.push({ id: "ready", main: false });
  if (lead) acts.push({ id: lead, main: true });

  return acts;
}

// What leads the Review stage's dock for each thing the stage waits for; the review for the
// rest, and nothing while only the checks are waited for.
const STAGE_LEADS = {
  respond: "work",
  work: "work",
  push: "work",
  "fix-ci": "fix",
  fix: "findings",
  submit: "pr",
  ready: "ready",
  merge: "merge",
  checks: null,
};

const WORK_SAYS = {
  respond: ["Answer in Work", "terminal", "A run of the work waits for an answer"],
  work: ["See the work", "terminal", "A run changes the work"],
  push: ["Push…", "cloud", "Commits are not pushed yet: the work's own dock pushes them"],
};

// The Review stage of an issue whose pull request is open: the pull request and where its
// review stands, what the review found, how ready GitHub says it is with a row per check, and
// the ways into its review and its changes. The dock leads with what the stage waits for
// (`reviewStageActs`): the review of a draft none is done for, and Mark ready, which starts
// CI, only after one. A pull request that is merged or closed shows that, and offers nothing.
// Each `on…` is left out where the item has no such thing: `onReview` starts a review,
// `onOpenReview` shows the one there is, `onReviewPr` goes to the pull request's own item,
// `onChanges` shows the diff, `onOpenWork` the work that built it, and `onMerge` goes on to
// the merge.
export function buildReviewStage(
  item,
  stage,
  {
    lane = "easy",
    launching = false,
    starting = false,
    nowMs = Date.now(),
    onFixCi,
    onMarkReady,
    onReview = null,
    onOpenReview = null,
    onReviewPr = null,
    onChanges = null,
    onOpenPr = null,
    onOpenWork = null,
    onMerge = null,
  } = {},
) {
  const prHub = item.linkedPrItem ?? null;
  const pr = effectiveStagePr(item, item.pipeline);
  const number = prHub?.number ?? (pr ? prNumberOf(pr.url) : null);
  const isDraft = prHub ? Boolean(prHub.isDraft) : pr ? pr.isDraft !== false : false;
  const standing = stage?.review ?? NO_REVIEW;
  const next = stage?.next ?? null;
  const prState = stage?.prState ?? "open";
  const says = saysOf(standing);
  const review = item.prPostFixReview ?? item.postFixReview ?? null;
  const local = summarizePostFixReview(review);
  const branch = prHub?.headRef
    ? `${prHub.headRef} → ${prHub.baseRef || "main"}`
    : (item.thread?.branch ?? null);

  const rows = el("div", "review-rows");
  // A row that leads somewhere is a button and looks like one; one that only says is neither.
  const row = (key, icon, label, say, tone, run = null) => {
    const line = el(run ? "button" : "div", `sheet-row tone-${tone}${run ? " is-link" : ""}`);
    if (run) {
      line.type = "button";
      line.addEventListener("click", run);
      line.dataset.focusKey = `review-row:${key}`;
    }

    line.dataset.row = key;
    line.append(uiIcon(icon), el("span", "sheet-row-text", label));
    line.append(el("span", "sheet-row-say", say));
    rows.append(line);

    return line;
  };
  const changesRow = () => {
    if (!onChanges && !prHub) return;
    const size = prHub
      ? `+${prHub.additions ?? 0} −${prHub.deletions ?? 0} · ${filesWord(prHub.changedFiles ?? 0)}`
      : "Open the diff";
    row("changes", "diff", "Changes", size, "rest", onChanges);
  };

  if (prState !== "open") {
    const merged = prState === "merged";
    const head = hero({
      tone: merged ? "done" : "rest",
      icon: merged ? "gitMerge" : "pr",
      title: `PR${number ? ` #${number}` : ""} · ${prState}`,
      sub: [branch, merged ? "nothing is left to review" : "closed on GitHub without a merge"],
    });
    head.classList.add("review-head");
    head.dataset.review = prState;
    changesRow();

    return { nodes: [head, ...(rows.children.length ? [rows] : [])], acts: [], standing };
  }

  const name = `${isDraft ? "Draft PR" : "PR"}${number ? ` #${number}` : ""}`;

  // Commits GitHub does not have come first, whatever was reviewed: the review may be of
  // before them, which nothing here can tell.
  const unpushed = next === "push";
  const sub = [branch];
  if (unpushed) sub.push(says.title);
  else if (next === "respond") sub.push("a run waits for your answer");
  else if (next === "work") sub.push("a run is changing it");
  else if (isDraft && checksRanOn(prHub)) sub.push(REVIEW_CI_RAN);
  else if (isDraft) sub.push(next === "ready" ? "ready to start CI" : REVIEW_CI_WAITS);
  const head = hero({
    tone: unpushed ? "you" : says.tone,
    icon: isDraft ? "prDraft" : "pr",
    title: `${name} · ${unpushed ? "commits not pushed" : says.title}`,
    sub,
    busy: standing.state === "live",
  });
  head.classList.add("review-head");
  head.dataset.review = standing.state;
  if (stage?.headline) head.title = stage.headline;

  const readiness = buildPrReadiness(prHub, {
    activePipe: isPipelineActive(item.prReviewPipeline),
    lane,
    launching,
    onFixCi,
    fixIsMain: true,
    reviewHere: HERE_SAYS[standing.state] ?? null,
  });
  const fix = readiness.acts.find((act) => act.classList.contains("dock-main")) ?? null;

  // The review: what it came to, who made it and when, then what it found.
  const ofHere = standing.source === "here" || (!standing.source && Boolean(review));
  const said = ofHere ? local.label : "";
  if (standing.state !== "none" || said) {
    const tone = local.failed && ofHere ? "fail" : says.tone;
    const say = [said || REVIEW_SAYS[standing.state], reviewBy(standing, item, nowMs)];
    row("review", "shieldCheck", "Review", say.filter(Boolean).join(" · "), tone, onOpenReview);
  }

  const found = standing.source === "here" ? (review?.findings ?? []) : [];
  for (const finding of found.slice(0, FINDINGS_SHOWN)) {
    const where = finding.path ? `${finding.path}${finding.line ? `:${finding.line}` : ""}` : "";
    const line = row(
      `finding:${finding.id}`,
      "alertCircle",
      `${finding.id} · ${finding.text ?? ""}`,
      [where, finding.verdict?.word].filter(Boolean).join(" · "),
      finding.verdict?.word === "rejected" ? "rest" : "you",
    );
    line.classList.add("review-found");
    line.title = [finding.text, finding.verdict?.text].filter(Boolean).join("\n");
  }

  if (found.length > FINDINGS_SHOWN) {
    const more = found.length - FINDINGS_SHOWN;
    row("findings-more", "alertCircle", `and ${more} more`, "", "rest", onOpenReview).classList.add(
      "review-found",
    );
  }

  changesRow();
  if (prHub && onOpenPr) {
    const title = prHub.title || "Pull request";
    row("pr", isDraft ? "prDraft" : "pr", `PR #${prHub.number}`, title, "rest", onOpenPr);
  }

  // A draft's checks have not run: one line says so, not a light each with nothing in it.
  const unrun = isDraft && !readiness.ran;
  if (unrun) row("checks", "activity", "Checks", `Not run · ${REVIEW_CI_WAITS}`, "rest");

  const how =
    standing.state === "live"
      ? onOpenReview && "open"
      : onReview
        ? "start"
        : onReviewPr && prHub && "pr";
  const toFindings = standing.source === "here" ? onOpenReview : prHub && onReviewPr;
  const plan = reviewStageActs({
    next,
    standing,
    prState,
    isDraft,
    can: {
      work: Boolean(onOpenWork),
      review: Boolean(how),
      findings: Boolean(toFindings),
      pr: Boolean(prHub && onReviewPr),
      fix: Boolean(fix),
      ready: Boolean(onMarkReady),
      merge: Boolean(onMerge),
    },
  });
  const acts = plan.map(({ id, main }) => {
    if (id === "fix") return fix;
    if (id === "merge") return mainPill("Merge…", "gitMerge", onMerge, "cyan");

    if (id === "work") {
      const [label, icon, title] = WORK_SAYS[next];
      const button = mainPill(label, icon, onOpenWork, "cyan");
      button.title = title;

      return button;
    }

    if (id === "findings") {
      const label = standing.source === "here" ? "See the findings" : `Address in PR #${number}`;

      return reviewPill(label, toFindings, true, "Go to what the review found, to have it fixed");
    }

    if (id === "pr") {
      const title = "Go to the pull request, where its review waits to be posted";

      return reviewPill(`Submit in PR #${prHub.number}`, onReviewPr, true, title);
    }

    if (id === "ready") {
      const checksRan = readiness.checksRan;

      // Until the Hub reads the pull request, the thread names it: the same key, so a redraw
      // between the two clicks, the Hub's read of it among them, still asks (issue #399).
      const armKey = markReadyArmKey(prHub ?? (number && { repoPath: item.repoPath, number }));
      const run = () => onMarkReady(button);
      const button = markReadyPill({ standing, main, checksRan, armKey, run });

      return button;
    }

    const word = ["done", "stale", "open"].includes(standing.state) ? "Review again" : "Review";
    if (how === "open") {
      return reviewPill("See the review", onOpenReview, main, "Open the review that runs");
    }

    if (how === "pr") {
      const title = "Go to the pull request to start a review of it";

      return reviewPill(`${word} PR #${prHub.number}`, onReviewPr, main, title);
    }

    const title = "Review the pull request's changes with the reviewers of Settings";
    const button = reviewPill(starting ? "Starting…" : word, onReview, main, title);
    button.disabled = starting || launching;

    return button;
  });

  const [lights, ...checks] = readiness.nodes;

  return {
    nodes: [head, ...(lights && !unrun ? [lights] : []), rows, ...checks],
    acts,
    standing,
  };
}

// How many of a review's findings the Review stage lists; the rest are a click away.
const FINDINGS_SHOWN = 5;

const REVIEW_CI_WAITS = "CI starts when you mark it ready";
// Most repositories run CI on drafts: once a check ran, marking it ready starts none.
const REVIEW_CI_RAN = "its checks already ran";

// What the Review row says where the review itself gave no word for what it came to.
const REVIEW_SAYS = {
  live: "Reviewing…",
  done: "Clean",
  stale: "Of before the last commits",
  open: "Open",
  lane: "Reviewed in the lane",
};

// The Review light for a review GitHub does not know of.
const HERE_SAYS = {
  live: { label: "Reviewing…", detail: "A review of it runs here", tone: "accent" },
  done: { label: "Reviewed", detail: "A review of it is on record here", tone: "done" },
  stale: {
    label: "Review is old",
    detail: "Reviewed here before the last commits",
    tone: "attention",
  },
  open: { label: "Findings open", detail: "A review here found issues", tone: "attention" },
  lane: { label: "Lane only", detail: "Reviewed by the lane that built it", tone: "attention" },
};

// Who reviewed and when, for the Review row: the reviewers of a review made here and how long
// ago its last one started, else where the review is.
function reviewBy(standing, item, nowMs) {
  if (standing.source === "here") {
    const stages = (item.prPostFixReview ?? item.postFixReview)?.stages ?? [];
    const who = [...new Set(stages.map((each) => each.agent).filter(Boolean))].join(", ");
    const at = stages.at(-1)?.startedAt;

    return [who, at ? formatAge(at, nowMs) : ""].filter(Boolean).join(" · ");
  }

  if (standing.source === "lane") return (standing.by ?? []).join(", ");
  if (standing.source === "posted") return "posted to GitHub";
  if (standing.source === "github") return "on GitHub";
  if (standing.source === "pr") return "of the pull request, not posted";

  return "";
}

function reviewPill(label, run, isMain, title) {
  const button = isMain
    ? mainPill(label, "shieldCheck", run, "cyan")
    : pill(label, run, { icon: "shieldCheck", key: "review" });
  button.classList.add("review-act");
  button.title = title;

  return button;
}

function filesWord(count) {
  return `${count} ${count === 1 ? "file" : "files"}`;
}

const CHECK_TONE = {
  failed: "fail",
  action: "you",
  running: "work",
  passed: "done",
  skipped: "rest",
};

const CHECK_ICON = {
  failed: "close",
  action: "alertCircle",
  running: "activity",
  passed: "check",
  skipped: "arrowRight",
};

// The Plan stage of an issue whose pipeline runs in another repository.
// `waits`: its plan waits at the gate or is drafted there (`planGateOf`); else the pipeline is
// past its plan or has none, as an Easy lane's, and nothing there waits to be approved. A plan
// at its gate is read and approved here, over the Hub, with `onReviewGate` (issue #302);
// switching to the repository stays possible, never needed.
function planElsewhereCard(item, onSwitchRepo, waits = true, onReviewGate = null, onStop = null) {
  const id = item.pipeline.id;
  const atGate = waits && item.pipeline.status === "awaitingGate" && onReviewGate;
  if (atGate) {
    return buildStageFallbackCard({
      icon: "plan",
      title: `The plan waits in ${item.repoName}`,
      hint: `Pipeline ${id} runs there. Read and approve the plan here, or switch to it.`,
      primaryLabel: "Read the plan",
      onPrimary: onReviewGate,
      secondaryLabel: onSwitchRepo ? `Switch to ${item.repoName}` : null,
      onSecondary: onSwitchRepo,
    });
  }

  // At its gate, the plan waits; before it, the plan is still being drafted (or judged) there.
  const drafted = waits && item.pipeline.status !== "awaitingGate";
  const { title, state, why } = standsElsewhere(item.pipeline, item.repoName);
  const card = buildStageFallbackCard({
    title: drafted
      ? `The plan is being drafted in ${item.repoName}`
      : waits
        ? `The plan waits in ${item.repoName}`
        : title,
    hint: drafted
      ? `Pipeline ${id} drafts its plan there. Stop it here, or switch to it to follow it.`
      : waits
        ? `Pipeline ${id}'s plan waits at its gate there. Switch to it to read it.`
        : `Pipeline ${id} ${state ?? "runs there"}, no plan of it waiting. Switch to it ${why}.`,
    primaryLabel: onSwitchRepo ? `Switch to ${item.repoName}` : null,
    onPrimary: onSwitchRepo,
  });

  return withStop(card, item, onStop);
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

// Stop of run `runId` of `item`'s repository, asking once more, as Stop does in the open
// project's run (`onStop(runId)`, issue #340).
function stopPill(item, runId, onStop) {
  return confirmPill("Stop", () => onStop(runId), {
    ...confirmOf.runStop(item.repoPath, runId),
    key: `stop-elsewhere:${runId}`,
    icon: "close",
  });
}

// The Stop of `item`'s run (`runToStopOf`), as a dock's one act, when there is one and `onStop`
// stops it; else none.
export function stopElsewhereActs(item, onStop) {
  const runId = onStop ? runToStopOf(item) : null;
  return runId ? [stopPill(item, runId, onStop)] : [];
}

// `card` with the Stop of `item`'s run (`stopElsewhereActs`) first in its dock.
function withStop(card, item, onStop) {
  card.acts.unshift(...stopElsewhereActs(item, onStop));
  return card;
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

// The Implement stage of an issue whose pipeline is in another repository: what runs there,
// stopped in place (`onStop`, issue #340) or followed by switching there; or, once it runs no
// more, how it stands.
export function buildRunsElsewhereCard(
  item,
  { onSwitchRepo = null, onStop = null, onTriage = null },
) {
  const pipe = item.pipeline;
  const { title, state, why } = standsElsewhere(pipe, item.repoName);
  const card = buildStageFallbackCard({
    icon: "bolt",
    title,
    hint: state
      ? `Pipeline ${pipe.id}, ${laneLabel(pipe.lane)} Lane, ${state}. Switch to that repository ${why}.`
      : `Pipeline ${pipe.id}, ${laneLabel(pipe.lane)} Lane. Stop it here, or switch to that repository to follow it.`,
    primaryLabel: onSwitchRepo ? `Switch to ${item.repoName}` : null,
    onPrimary: onSwitchRepo,
    secondaryLabel: onTriage ? "Triage" : null,
    onSecondary: onTriage,
  });

  return withStop(card, item, onStop);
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

// What a stage of an issue's lane is called on its spine.
const STAGE_NAMES = { plan: "Plan", implement: "Build" };

// A stage of `item`, an issue of another repository, after stage `at` where its pipeline
// stopped or failed (`endedBeforeElsewhere`): nothing reached it, and the way back leads to
// that stage (`onJump(at)`), whose Retry runs the pipeline again there (issue #359). One whose
// thread has ended since cannot be retried: the way is then to Triage, for a new lane.
export function buildEndedBeforeCard(item, stage, at, { onJump = null } = {}) {
  const pipe = item.pipeline;
  const ended = pipe.status === "failed" ? "failed" : "stopped";
  const name = STAGE_NAMES[at];
  const retries = canRetryPipeline(pipe, pipe.threadState ?? null);
  const then = retries
    ? `Retry it from ${name}.`
    : "Its thread has ended: pick a lane in Triage to start the issue again.";
  const to = retries ? at : "triage";

  return buildStageFallbackCard({
    icon: stage?.id === "open_pr" ? "pr" : "bolt",
    title: stage?.id === "open_pr" ? "No pull request yet" : "Nothing built yet",
    hint: `Pipeline ${pipe.id} ${ended} in ${item.repoName} at ${name}, before this stage. ${then}`,
    primaryLabel: onJump ? (retries ? name : "Pick a lane") : null,
    onPrimary: onJump ? () => onJump(to) : null,
  });
}

// The stage of `item`, of another repository, where its pipeline stopped or failed there
// (issue #337; a pull request's fix, #360): nothing runs, and Retry, which runs it again in
// that repository's runner with the open project left as it is (#301), leads; switching there
// stays the second way. One whose thread has ended since cannot be retried: a new lane in
// Triage works on the item again.
export function buildEndedElsewhereCard(
  item,
  { onRetry = null, onSwitchRepo = null, onTriage = null },
) {
  const pipe = item.pipeline;
  const failed = pipe.status === "failed";
  const ended = failed ? "failed" : "stopped";
  const retries = Boolean(onRetry) && canRetryPipeline(pipe, pipe.threadState ?? null);
  const head = hero({
    tone: failed ? "fail" : "you",
    icon: failed ? "close" : "alertCircle",
    title: `${failed ? "Failed" : "Stopped"} in ${item.repoName}`,
    sub: [`${laneLabel(pipe.lane)} Lane`, pipe.id],
  });
  head.title = retries
    ? `Pipeline ${pipe.id} ${ended} there and runs no more. Retry runs it again there, this project left open; or switch to ${item.repoName}.`
    : `Pipeline ${pipe.id} ${ended} there, and its thread has ended. Pick a lane in Triage to start the ${item.kind === "pr" ? "pull request" : "issue"} again.`;

  const nodes = [head];

  // Why it ended, as the stage says it in its own project: Next lands here first (issue #380).
  const error = endedStageError(pipe);
  if (error) {
    const why = el("div", "hub-banner tone-error ended-why", error.split("\n")[0]);
    why.title = error;
    nodes.push(why);
  }

  const acts = [];
  if (onSwitchRepo)
    acts.push(pill(`Switch to ${item.repoName}`, onSwitchRepo, { icon: "arrowRight" }));
  if (retries) {
    acts.push(mainPill("Retry", "refresh", onRetry, "cyan"));
  } else if (onTriage) {
    acts.push(mainPill("Pick a lane", "arrowRight", onTriage, "cyan"));
  }

  return { nodes, acts };
}

// What the stage where pipeline `pipe` ended says of why (`error` of its stage, as
// src/hub/pipelines.rs sums it up): the stage it is on, else the last that says; or null.
export function endedStageError(pipe) {
  const stages = pipe?.stages ?? [];
  return (
    stages[pipe?.currentStage]?.error ?? stages.findLast((stage) => stage.error)?.error ?? null
  );
}

// The stage of `item`, whose pipeline runs in another repository, where a run of it waits for
// the engineer's answer (`pipeline.waiting`, src/hub/pipelines.rs; issue #270). `onAnswer`
// opens the request over the Hub, answered there in the runner that holds the run (issue
// #302); switching to the repository stays, as the second way.
export function buildWaitsElsewhereCard(item, onSwitchRepo, onAnswer = null, onStop = null) {
  const waiting = item.pipeline?.waiting;
  const asks = waiting?.kind === "question" ? "Question" : "Permission needed";

  // The run that asks, then its pipeline, named by its first run: once when that is it (#297).
  const names = new Set([waiting?.runId, item.pipeline?.id]);
  const head = hero({
    tone: "you",
    icon: "alertCircle",
    agent: waiting?.agent || null,
    title: `Waits for your answer in ${item.repoName}`,
    sub: [`${asks}: ${waiting?.title || "see the run"}`, ...names],
  });
  const where = onAnswer
    ? `Answer it here, or switch to ${item.repoName}.`
    : `Switch to ${item.repoName} to answer it there.`;

  // The pipeline is named by its first run: when that run is the one that asks, it is said
  // once (#297, #311).
  const runId = waiting?.runId ?? "";
  const pipelineId = item.pipeline?.id ?? "";
  const who = runId === pipelineId ? `Run ${runId}` : `Run ${runId} of pipeline ${pipelineId}`;
  head.title = `${who} waits for you. ${where}`;
  const acts = [];
  if (onSwitchRepo) {
    acts.push(
      onAnswer
        ? pill(`Switch to ${item.repoName}`, onSwitchRepo, { icon: "arrowRight" })
        : mainPill(`Switch to ${item.repoName}`, "arrowRight", onSwitchRepo, "cyan"),
    );
  }

  if (onAnswer) acts.push(mainPill("Answer", "alertCircle", onAnswer, "cyan"));

  return withStop({ nodes: [head], acts }, item, onStop);
}

// An attached plan to open, a Plan Gate in another repository, or the offer to make a plan.
// `gateElsewhere`: that gate is what the stage shows, though a plan is attached too.
export function buildPlanBridgeStage(
  item,
  stage,
  {
    hasOpenPr = false,
    gateElsewhere = false,
    onOpenPlanSession,
    onPlanIssue,
    onSwitchRepo,
    onReviewGate = null,
    onStop = null,
  },
) {
  const plan = item.plan;
  if (gateElsewhere) return planElsewhereCard(item, onSwitchRepo, true, onReviewGate, onStop);

  if (plan) {
    const count = (n, word) => (n > 0 ? `${n} ${word}${n === 1 ? "" : "s"}` : null);
    const said = stage?.id === "judge" ? plan.judge?.summary : plan.document?.goal;
    const head = hero({
      tone: plan.lastError ? "fail" : "you",
      icon: "plan",
      title: plan.title || item.title,
      sub: [
        planTag(plan.id),
        stage?.headline || plan.status || "Draft",
        count(plan.document?.steps?.length ?? 0, "step"),
        count(plan.subIssues?.length ?? 0, "sub-issue"),
        plan.judge?.verdict ? `Judge: ${plan.judge.verdict}` : null,
      ],
    });
    if (said) head.title = said;
    const nodes = [head];
    if (plan.lastError) nodes.push(el("div", "hub-banner tone-error", plan.lastError));
    const acts = onOpenPlanSession
      ? [mainPill("Open the plan", "plan", () => onOpenPlanSession(plan.id))]
      : [];

    return { nodes, acts };
  }

  // One discarded there left nothing: its issue reads as never started (#336).
  if (item.pipeline && !item.isActiveRepo && !isItemLaneDiscarded(item)) {
    return planElsewhereCard(item, onSwitchRepo, Boolean(planGateOf(item)), onReviewGate, onStop);
  }

  const canPlan = !hasOpenPr && item.hubItem && onPlanIssue;

  return buildStageFallbackCard({
    icon: "plan",
    title: "No plan",
    hint: hasOpenPr
      ? "A pull request is open for this issue, so a plan comes too late."
      : "A planner and a judge can write one before the work starts.",
    primaryLabel: canPlan ? "Make a plan" : null,
    onPrimary: () => onPlanIssue(item.hubItem),
  });
}

// What must be right before a merge, a light each. `merge` is the work that merges the pull
// request here, `{ id, record, failure, run }`: its thread, the thread's record (its pull
// request work under way or failed), why the last merge asked from here was refused, and the
// merge itself, the thread's own (runs-view.js, `mergeThread`), or, in a repository that is
// not open, the same merge sent to its runner (issue #311). With it, Merge merges at its second
// click, as the thread's does; without, Merge… opens the work.
export function buildMergeChecklistStage(
  item,
  {
    launching = false,
    canOpenEmbedded = false,
    merge = null,
    onMarkReady,
    // Goes to the Review stage: the main thing to do for a draft whose review is not done.
    onReview = null,
    onFixConflicts,
    onOpenEmbeddedControls,
    onSwitchRepo,
  },
) {
  const prHub = item.kind === "pr" ? item.hubItem : item.linkedPrItem;
  const fallbackPr = item.kind === "issue" && item.hubItem ? openPrInfo(item.hubItem) : null;
  const prThread = effectiveStagePr(item, item.pipeline);

  if (!prHub && !fallbackPr && !prThread) {
    return buildStageFallbackCard({
      icon: "gitMerge",
      title: "No pull request yet",
      hint: "Once one is open, what it still needs before the merge shows here.",
    });
  }

  const isDraft = Boolean(prHub?.isDraft ?? fallbackPr?.isDraft ?? prThread?.isDraft);
  const checks = prHub?.checks ?? [];
  const failingChecks = checks.filter(isFailingCheck).length;
  const pendingChecks = checks.filter((c) => checkBucket(c) === "running").length;
  const conflicts = Boolean(prHub && isConflictingPr(prHub));
  const commits = stageCommitsState(item, prThread);
  const unpushed = commits === "push";
  const codeReviewRow = summarizeMergeCodeReview(item, { prHub, prThread, unpushed });

  const some = (n, word) => `${n} ${word}`;

  // Just pushed to or marked ready: the checks the Hub holds are of before.
  const settling = Boolean(prHub?.settling);
  const checksLamp = settling
    ? ["Waiting", "live"]
    : failingChecks > 0
      ? [some(failingChecks, "failing"), "failed"]
      : pendingChecks > 0
        ? [some(pendingChecks, "running"), "live"]
        : checks.length > 0
          ? [`${checks.length} pass`, "done"]
          : ["None", "neutral"];
  const items = [
    {
      label: "Pull request",
      icon: isDraft ? "prDraft" : "pr",
      value: isDraft ? "Draft" : "Ready",
      tone: isDraft ? "attention" : "done",
      title: isDraft ? "a draft, to be marked ready before the merge" : "ready for review",
    },
    { label: "Review", ...codeReviewRow, icon: "shieldCheck" },
    { label: "Checks", icon: "activity", value: checksLamp[0], tone: checksLamp[1] },
    {
      label: "Merge",
      icon: "gitMerge",
      value: !prHub ? "Checking" : conflicts ? "Conflicts" : "No conflicts",
      tone: !prHub ? "neutral" : conflicts ? "failed" : "done",
      title: conflicts ? "conflicts with the base branch" : undefined,
    },
  ];
  if (unpushed) {
    items.push({
      label: "Commits",
      icon: "cloud",
      value: "Not pushed",
      tone: "attention",
      title: "commits in the worktree are to be pushed before the merge",
    });
  } else if (commits === "outdated") {
    items.push({
      label: "Commits",
      icon: "cloud",
      value: "Out of date",
      tone: "neutral",
      title: "the work's commits were made on a head the pull request moved on from: not to push",
    });
  }

  const acts = [];
  if (conflicts && prHub && onFixConflicts) {
    const fix = pill("Fix conflicts", () => onFixConflicts(prHub), {
      icon: "bolt",
      disabled: launching,
      key: "fix-conflicts",
    });
    acts.push(fix);
  }

  // The Review stage says what is next for a draft: until that is to mark it ready, the way
  // there leads, and Mark ready stands by, asking once more.
  const reviewStage = reviewStageOf(item);
  const standing = reviewStage?.review ?? NO_REVIEW;
  const readyNext = reviewStage?.next === "ready";
  const reviewFirst = isDraft && !readyNext && Boolean(onReview);
  const ready =
    isDraft && prHub && onMarkReady
      ? markReadyPill({
          standing,
          main: readyNext,
          checksRan: checksRanOn(prHub),
          armKey: markReadyArmKey(prHub),
          run: () => onMarkReady(prHub, ready),
        })
      : null;
  const clear = !isDraft && !conflicts && !settling && failingChecks === 0 && pendingChecks === 0;

  // Nothing in the way that only the work's own dock deals with: Merge merges from here.
  const direct = Boolean(
    (canOpenEmbedded || !item.isActiveRepo) &&
    merge?.run &&
    !unpushed &&
    !conflicts &&
    commits !== "outdated",
  );
  const work = merge?.record?.pullRequestWork ?? null;
  const failed = merge?.failure || (work?.kind === "failed" ? `PR error: ${work.error}` : "");
  if (direct) {
    // As the thread's Merge: it leads once the pull request is ready, its checks pass and its
    // Review stage says the merge is next; else it stays at hand, asking once more all the
    // same. A draft is marked ready first, as GitHub merges none.
    const reviewed = (reviewStage?.next ?? "merge") === "merge";
    const lead = clear && reviewed && !reviewFirst;
    const busy = Boolean(work && work.kind !== "failed");
    // Armed by what it merges: a thread id is its repository's own, so another repository's
    // thread of the same id never takes the second click.
    const button = confirmPill("Merge", () => merge.run(), {
      key: lead ? "dock-main" : `merge-stage:${merge.id}`,
      ...confirmOf.stageMerge(item.repoPath, merge.id, {
        head: prThread?.lastPushed ?? prHub?.headOid,
      }),
      main: lead,
      tone: lead ? "cyan" : null,
      disabled: isDraft || busy || launching,
      icon: "gitMerge",
    });
    if (lead) button.classList.add("dock-main");
    if (isDraft) button.title = "A draft is marked ready before it is merged";
    acts.push(button);
  } else if (canOpenEmbedded && onOpenEmbeddedControls) {
    // The work's own dock merges or pushes: this one says which is next there.
    const next =
      commits === "outdated"
        ? "Open the work…"
        : unpushed
          ? "Push…"
          : conflicts
            ? "Merge or push"
            : "Merge…";
    const open = mainPill(next, "gitMerge", () => onOpenEmbeddedControls(), "cyan");
    // Out of date, the work's dock has nothing to merge or push: it leads nothing.
    if (ready || reviewFirst || commits === "outdated") {
      open.classList.remove("is-main", "dock-main", "tone-cyan");
    }

    acts.push(open);
  } else if (!item.isActiveRepo && item.pipeline && onSwitchRepo) {
    acts.push(pill(`Switch to ${item.repoName}`, () => onSwitchRepo(), { icon: "arrowRight" }));
  }

  if (ready) acts.push(ready);
  if (reviewFirst) {
    const title = `The draft is not ready to be marked so (${saysOf(standing).title}): go to its Review stage`;
    acts.push(reviewPill("Review", onReview, true, title));
  }

  const nodes = [lamps(items)];

  // What the merge, or other pull request work of the thread, is doing or why it failed, in
  // place: the thread's dock says the same.
  const doing = pullWorkText(work);
  if (doing) nodes.push(el("div", "hub-banner tone-info", doing));
  if (failed) nodes.push(el("div", "hub-banner tone-error merge-failed", failed));
  const number = prHub?.number ?? fallbackPr?.number ?? null;
  const url = webUrl(prHub?.url ?? fallbackPr?.url ?? prThread?.url);

  // In the repository open here, with no work to merge from, GitHub is the way to merge.
  const mergesHere = Boolean(canOpenEmbedded && onOpenEmbeddedControls);
  if (url && clear && (!prThread || (item.isActiveRepo && !mergesHere))) {
    // No thread of Postil's opened it, or none is at hand, so its controls cannot merge it.
    const merge = el("a", "pill is-main dock-main tone-cyan");
    merge.href = url;
    merge.rel = "noopener noreferrer";
    merge.dataset.focusKey = "dock-main";
    merge.title = "Open the pull request on GitHub to merge it";
    merge.append(uiIcon("gitMerge"), el("span", "", "Merge on GitHub"));
    acts.push(merge);
  } else if (url) {
    const link = el("a", "pill");
    link.href = url;
    link.rel = "noopener noreferrer";
    link.title = "Open the pull request on GitHub";
    link.append(uiIcon("externalLink"), el("span", "", number ? `PR #${number}` : "Pull request"));
    const row = el("div", "peeks");
    row.append(link);
    nodes.push(row);
  }

  return { nodes, acts };
}

function mainPill(label, icon, run, tone = null) {
  const button = pill(label, run, { main: true, tone, icon, key: "dock-main" });
  button.classList.add("dock-main");
  return button;
}

// A stage with nothing of its own yet: what it is in a few words, the rest as hover text, and
// where to go from here.
export function buildStageFallbackCard({
  icon = "compass",
  title,
  hint,
  primaryLabel = null,
  onPrimary = null,
  secondaryLabel = null,
  onSecondary = null,
}) {
  const head = hero({ tone: "rest", icon, title });
  if (hint) head.title = hint;
  const acts = [];
  if (secondaryLabel && onSecondary) acts.push(pill(secondaryLabel, onSecondary));
  if (primaryLabel && onPrimary) acts.push(mainPill(primaryLabel, "arrowRight", onPrimary));

  return { nodes: [head], acts };
}
