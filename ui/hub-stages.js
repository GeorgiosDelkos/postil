// Stage-specific Right Action Workbench builders for the Unified Timeline Hub.
// Keeps `hub-view.js` focused on orchestration while providing reusable stage cards for
// PR Readiness & CI Checks, Plan summaries, Merge Readiness Checklists, upcoming/cross-repo
// stage bridges, and deterministic embedded `runsView` routing.

import { hero, lamps, pill } from "./cockpit-parts.js";
import { actOnSecondClick, el, uiIcon, webUrl } from "./dom.js";
import {
  checkBucket,
  isConflictingPr,
  laneLabel,
  openPrInfo,
  prQuickFixAction,
  summarizePrReadiness,
} from "./hub.js";
import { isFailingCheck, isPipelineActive, prNumberOf } from "./runs-overview.js";
import { evaluatePostedPrReview, reviewRecord, summarizePostFixReview } from "./timeline-model.js";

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

// Whether local worktree commits exist that have not yet been pushed to the open PR branch.
export function hasUnpushedStageCommits(item, pr = null) {
  const effective = pr ?? effectiveStagePr(item, item?.pipeline);
  if (!effective) return false;
  if (effective.hasUnpushedCommits) return true;
  const activeThread = item?.prThread?.pullRequest ? item.prThread : item?.thread;
  if (activeThread?.state === "discarded") return false;
  const tip = activeThread?.tip ?? null;
  const lastPushed = effective.lastPushed ?? null;
  return Boolean(tip && lastPushed && tip !== lastPushed);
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

// Whether the pull request of `item` was reviewed, in `reviewRecord`'s words: "none", "live" or
// "done".
export function reviewRecordOf(item) {
  if (!item) return "none";
  const ofPr = item.kind === "pr";
  const reader = ofPr && item.pipeline && !item.pipeline.writablePr ? item.pipeline : null;
  return reviewRecord({
    postFix: summarizePostFixReview(item.prPostFixReview ?? item.postFixReview),
    pipelines: [item.pipeline, item.prReviewPipeline],
    readOnlyReview: reader ?? item.prReviewPipeline,
    submitted:
      item.submittedPrReview ??
      item.prReviewPipeline?.prReviewSubmitted ??
      item.pipeline?.prReviewSubmitted ??
      null,
    prItem: ofPr ? item.hubItem : item.linkedPrItem,
  });
}

function isEmbeddablePipeline(pipe, localPipelineIds = null) {
  if (!pipe?.id || pipe.runsElsewhere) return false;
  if (localPipelineIds && !localPipelineIds.has(pipe.id)) return false;
  return true;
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
  if (item.kind === "issue" && stage.id === "plan") {
    const activePipe =
      item.isActiveRepo && isEmbeddablePipeline(item.pipeline, localPipelineIds)
        ? item.pipeline
        : null;
    const hasPlanStage = Boolean(
      activePipe &&
      (activePipe.status === "awaitingGate" ||
        (activePipe.stages ?? []).some((s) => s.kind === "plan" || s.kind === "planJudge")),
    );
    if (hasPlanStage && (!item.plan?.id || planSubMode !== "plan")) {
      return {
        kind: "runs",
        key: `pipeline:${activePipe.id}`,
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
          nativeLabel: prReviewPipe ? "CI & Readiness" : "Review",
          embeddedLabel: prReviewPipe ? "Pipeline & Review" : "Work",
        };
      }
      if (!targetPipe && item.thread?.id && reviewSubMode !== "ci") {
        return {
          kind: "runs",
          key: `thread:${item.thread.id}`,
          prViewTab: null,
          canToggleNative: true,
          nativeLabel: "Review",
          embeddedLabel: "Work",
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
          nativeLabel: "Merge Checklist",
          embeddedLabel: "PR Controls",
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
          nativeLabel: "CI & Readiness",
          embeddedLabel: "Pipeline & Review",
        };
      }
      if (!pipe && item.thread?.id && reviewSubMode !== "ci") {
        return {
          kind: "runs",
          key: `thread:${item.thread.id}`,
          prViewTab: null,
          canToggleNative: Boolean(item.hubItem),
          nativeLabel: "CI & Readiness",
          embeddedLabel: "Thread & PR",
        };
      }
      return null;
    }
    if (stage.id === "merge") {
      const mergeKey = pipe?.writablePr
        ? `pipeline:${pipe.id}`
        : item.thread?.id
          ? `thread:${item.thread.id}`
          : null;
      if (mergeKey && mergeSubMode === "embedded") {
        return {
          kind: "runs",
          key: mergeKey,
          prViewTab: null,
          canToggleNative: true,
          nativeLabel: "Merge Checklist",
          embeddedLabel: "PR Controls",
        };
      }
      return null;
    }
  }

  return null;
}

// Whether an Issue's `plan` stage has BOTH a Hard-Lane Plan Gate and an attached Draft Plan.
export function hasDualPlanModes(item, stage, { localPipelineIds = null } = {}) {
  if (!item || item.kind !== "issue" || stage?.id !== "plan" || !item.plan?.id) return false;
  if (!item.isActiveRepo) return false;
  const activePipe = isEmbeddablePipeline(item.pipeline, localPipelineIds) ? item.pipeline : null;
  if (!activePipe) return false;
  return (
    activePipe.status === "awaitingGate" ||
    (activePipe.stages ?? []).some((s) => s.kind === "plan" || s.kind === "planJudge")
  );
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
// and Retry.
export function reviewSubModeFor(item, stage, { localPipelineIds = null } = {}) {
  if (stage?.id !== "review_ci") return "embedded";
  const pr = item.kind === "pr" ? item.hubItem : item.linkedPrItem;
  if (stage.byChecks && prQuickFixAction(pr)) return "ci";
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
    if (item.kind === "pr") {
      if (pipe?.writablePr) return `pipeline:${pipe.id}`;
      if (item.thread?.id) return `thread:${item.thread.id}`;
    }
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
    // Whether a review of it is on record (`reviewRecordOf`): without one, Mark ready asks twice.
    reviewed = false,
    // What the Review light says where GitHub and the pull request's own pipeline know of no
    // review, and one is on record here: `{ label, detail, tone }`.
    reviewHere = null,
  },
) {
  if (!prItem || prItem.kind !== "pullRequest") return { nodes: [], acts: [] };
  const readiness = summarizePrReadiness(prItem);
  if (reviewHere && readiness.review.label === "Not reviewed") readiness.review = reviewHere;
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
    fix.title = `${fixAction.labelBase} in ${laneLabel(ciLane)} Lane`;
    if (!fixIsMain) acts.push(fix);
  }
  if (prItem.isDraft && onMarkReady) {
    const ready = markReadyPill({
      reviewed,
      key: "mark-ready",
      run: () => onMarkReady(prItem, ready),
    });
    acts.push(ready);
  }
  if (fix && fixIsMain) acts.push(fix);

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
  return { nodes, acts };
}

export const MARK_READY_LABEL = "Mark ready (starts CI)";
export const MARK_READY_ARMED = "Start CI without a review?";

// What Mark ready says of itself, so that nobody takes it for the review.
export function markReadyTitle(reviewed) {
  const what =
    "Promotes the draft on GitHub, which starts its CI. It does not review the pull request.";
  return reviewed ? what : `${what} No review is on record: hold, or click twice.`;
}

// The button that marks a draft ready, named for what it does. `main` once that is the thing to
// do next. Not `reviewed`, it asks once more before it runs `run`: the review may have been done
// on GitHub, so it is asked, never refused.
export function markReadyPill({ reviewed = false, main = false, key, run, disabled = false }) {
  const button = pill(MARK_READY_LABEL, reviewed ? run : null, {
    main,
    tone: main ? "cyan" : null,
    icon: "pr",
    key,
    disabled,
  });
  if (main) button.classList.add("dock-main");
  button.classList.add("mark-ready");
  button.title = markReadyTitle(reviewed);
  if (reviewed) return button;
  const text = button.lastChild;
  actOnSecondClick(button, {
    arm: () => {
      button.classList.add("is-armed");
      text.textContent = MARK_READY_ARMED;
    },
    disarm: () => {
      button.classList.remove("is-armed");
      text.textContent = MARK_READY_LABEL;
    },
    act: () => {
      button.classList.remove("is-armed");
      text.textContent = MARK_READY_LABEL;
      run();
    },
  });
  return button;
}

// What the dock of an issue's Review stage offers, in order, the main one last and marked so:
// `[{ id, main }]`, `id` one of "review", "ready", "merge" and "fix". `record` is the review on
// record (`reviewRecordOf`), `review` how one can be started or seen, or null. With none on
// record the review leads and Mark ready stands by it; with one, a draft's next step is to be
// marked ready and a ready one's is the merge. A fix the checks wait for leads over all.
export function reviewStageActs({
  isDraft = false,
  record = "none",
  review = null,
  canMarkReady = false,
  fixLeads = false,
  canMerge = false,
} = {}) {
  const reviewed = record === "done";
  const acts = [];
  if (review && reviewed) acts.push({ id: "review", main: false });
  if (isDraft && canMarkReady) acts.push({ id: "ready", main: reviewed });
  if (review && !reviewed) acts.push({ id: "review", main: true });
  if (!isDraft && reviewed && canMerge) acts.push({ id: "merge", main: true });
  if (fixLeads) {
    for (const act of acts) act.main = false;
    acts.push({ id: "fix", main: true });
  }
  return acts;
}

// What leads the dock of a thread whose pull request is open: new commits are pushed first, a
// draft is reviewed before it is marked ready, which starts its CI and reviews nothing, and a
// ready one is merged.
export function prNextStep({ ahead = false, isDraft = false, reviewed = false } = {}) {
  if (ahead) return "push";
  if (!isDraft) return "merge";
  return reviewed ? "ready" : "review";
}

const RECORD_SAYS = {
  none: { title: "not reviewed", tone: "you", say: "Not reviewed yet" },
  live: { title: "review running", tone: "work", say: "Reviewing…" },
  done: { title: "reviewed", tone: "done", say: "Reviewed" },
};

// The Review light for a review GitHub does not know of.
const HERE_SAYS = {
  none: null,
  live: { label: "Reviewing…", detail: "A review of it runs here", tone: "accent" },
  done: { label: "Reviewed", detail: "A review of it is on record here", tone: "done" },
};

// The Review stage of an issue whose pull request is open: the pull request and whether it was
// reviewed, how ready GitHub says it is with a row per check, and the ways into its review and
// its changes. The dock is about the review: Review leads for a draft none is on record for,
// and Mark ready, which starts CI, only after one. Each `on…` is left out where the item has no
// such thing: `onReview` starts a review, `onOpenReview` shows the one there is, `onReviewPr`
// goes to the pull request's own item to start one there, `onChanges` shows the diff,
// `onOpenWork` the work that built it, and `onMerge` goes on to the merge.
export function buildReviewStage(
  item,
  stage,
  {
    lane = "easy",
    launching = false,
    starting = false,
    onFixCi,
    onMarkReady,
    onReview = null,
    onOpenReview = null,
    onReviewPr = null,
    onChanges = null,
    onOpenPr = null,
    onMerge = null,
  } = {},
) {
  const prHub = item.linkedPrItem ?? null;
  const pr = effectiveStagePr(item, item.pipeline);
  const number = prHub?.number ?? (pr ? prNumberOf(pr.url) : null);
  const isDraft = prHub ? Boolean(prHub.isDraft) : pr ? pr.isDraft !== false : false;
  const record = reviewRecordOf(item);
  const says = RECORD_SAYS[record];
  const local = summarizePostFixReview(item.prPostFixReview ?? item.postFixReview);
  const name = `${isDraft ? "Draft PR" : "PR"}${number ? ` #${number}` : ""}`;

  const sub = [];
  if (prHub?.headRef) sub.push(`${prHub.headRef} → ${prHub.baseRef || "main"}`);
  else if (item.thread?.branch) sub.push(item.thread.branch);
  if (isDraft) sub.push(record === "done" ? "ready to start CI" : "CI starts once it is ready");
  const head = hero({
    tone: says.tone,
    icon: isDraft ? "prDraft" : "pr",
    title: `${name} · ${says.title}`,
    sub,
    busy: record === "live",
  });
  head.classList.add("review-head");
  head.dataset.review = record;
  if (stage?.headline) head.title = stage.headline;

  const readiness = buildPrReadiness(prHub, {
    activePipe: isPipelineActive(item.prReviewPipeline),
    lane,
    launching,
    onFixCi,
    fixIsMain: true,
    reviewHere: HERE_SAYS[record],
  });
  const fix = readiness.acts.find((act) => act.classList.contains("dock-main")) ?? null;

  const rows = el("div", "review-rows");
  const row = (key, icon, label, say, tone, run) => {
    const line = el(run ? "button" : "div", `sheet-row is-link tone-${tone}`);
    if (run) {
      line.type = "button";
      line.addEventListener("click", run);
    }
    line.dataset.focusKey = `review-row:${key}`;
    line.append(uiIcon(icon), el("span", "sheet-row-text", label));
    line.append(el("span", "sheet-row-say", say));
    rows.append(line);
  };
  const found = local.findings;
  const reviewSay = local.label || (found > 0 ? `${found} found` : says.say);
  const reviewTone = local.failed ? "fail" : found > 0 ? "you" : says.tone;
  row("review", "shieldCheck", "Review", reviewSay, reviewTone, onOpenReview);
  if (onChanges || prHub) {
    const size = prHub
      ? `+${prHub.additions ?? 0} −${prHub.deletions ?? 0} · ${filesWord(prHub.changedFiles ?? 0)}`
      : "Open the diff";
    row("changes", "diff", "Changes", size, "rest", onChanges);
  }
  if (prHub && onOpenPr) {
    const title = prHub.title || "Pull request";
    row("pr", isDraft ? "prDraft" : "pr", `PR #${prHub.number}`, title, "rest", onOpenPr);
  }

  const how =
    record === "live" ? onOpenReview && "open" : onReview ? "start" : onReviewPr && prHub && "pr";
  const plan = reviewStageActs({
    isDraft,
    record,
    review: how || null,
    canMarkReady: Boolean(onMarkReady),
    fixLeads: Boolean(fix),
    canMerge: stage?.state === "done" && Boolean(onMerge),
  });
  const acts = plan.map(({ id, main }) => {
    if (id === "fix") return fix;
    if (id === "merge") {
      return main
        ? mainPill("Merge…", "gitMerge", onMerge, "cyan")
        : pill("Merge…", onMerge, { icon: "gitMerge", key: "to-merge" });
    }
    if (id === "ready") {
      const button = markReadyPill({
        reviewed: record === "done",
        main,
        key: main ? "dock-main" : "mark-ready",
        run: () => onMarkReady(button),
      });
      return button;
    }
    const word = record === "done" ? "Review again" : "Review";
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
  return { nodes: [head, ...(lights ? [lights] : []), rows, ...checks], acts, record };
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

// An attached plan to open, a Plan Gate in another repository, or the offer to make a plan.
export function buildPlanBridgeStage(
  item,
  stage,
  { hasOpenPr = false, onOpenPlanSession, onPlanIssue, onSwitchRepo },
) {
  const plan = item.plan;
  if (plan) {
    const count = (n, word) => (n > 0 ? `${n} ${word}${n === 1 ? "" : "s"}` : null);
    const said = stage?.id === "judge" ? plan.judge?.summary : plan.document?.goal;
    const head = hero({
      tone: plan.lastError ? "fail" : "you",
      icon: "plan",
      title: plan.title || item.title,
      sub: [
        plan.id,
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
  if (item.pipeline && !item.isActiveRepo) {
    return buildStageFallbackCard({
      title: `The plan waits in ${item.repoName}`,
      hint: `Pipeline ${item.pipeline.id} runs there. Switch to it to read and approve the plan.`,
      primaryLabel: onSwitchRepo ? `Switch to ${item.repoName}` : null,
      onPrimary: onSwitchRepo,
    });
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

// What must be right before a merge, a light each.
export function buildMergeChecklistStage(
  item,
  {
    launching = false,
    canOpenEmbedded = false,
    onMarkReady,
    // Goes to the Review stage: the main thing to do for a draft no review is on record for.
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
  const unpushed = hasUnpushedStageCommits(item, prThread);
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
  const reviewed = reviewRecordOf(item) === "done";
  const reviewFirst = isDraft && !reviewed && Boolean(onReview);
  const ready =
    isDraft && prHub && onMarkReady
      ? markReadyPill({
          reviewed,
          main: !reviewFirst,
          key: reviewFirst ? "mark-ready" : "dock-main",
          run: () => onMarkReady(prHub, ready),
        })
      : null;
  if (canOpenEmbedded && onOpenEmbeddedControls) {
    // The work's own dock merges or pushes: this one says which is next there.
    const next = unpushed ? "Push…" : conflicts ? "Merge or push" : "Merge…";
    const open = mainPill(next, "gitMerge", () => onOpenEmbeddedControls(), "cyan");
    if (ready || reviewFirst) open.classList.remove("is-main", "dock-main", "tone-cyan");
    acts.push(open);
  } else if (!item.isActiveRepo && item.pipeline && onSwitchRepo) {
    acts.push(pill(`Switch to ${item.repoName}`, () => onSwitchRepo(), { icon: "arrowRight" }));
  }
  if (ready) acts.push(ready);
  if (reviewFirst) {
    const title = "The draft has no review on record: go to its Review stage";
    acts.push(reviewPill("Review", onReview, true, title));
  }
  const nodes = [lamps(items)];
  const number = prHub?.number ?? fallbackPr?.number ?? null;
  const url = webUrl(prHub?.url ?? fallbackPr?.url ?? prThread?.url);
  const clear = !isDraft && !conflicts && !settling && failingChecks === 0 && pendingChecks === 0;
  if (url && clear && !prThread) {
    // No thread of Postil's opened it, so its controls cannot merge it.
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
