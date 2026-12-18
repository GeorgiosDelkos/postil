// Stage-specific Right Action Workbench builders for the Unified Timeline Hub.
// Keeps `hub-view.js` focused on orchestration while providing reusable stage cards for
// PR Readiness & CI Checks, Plan summaries, Merge Readiness Checklists, upcoming/cross-repo
// stage bridges, and deterministic embedded `runsView` routing.

import { hero, lamps, pill } from "./cockpit-parts.js";
import { el, uiIcon, webUrl } from "./dom.js";
import {
  checkBucket,
  isConflictingPr,
  laneLabel,
  openPrInfo,
  prQuickFixAction,
  summarizePrReadiness,
} from "./hub.js";
import { isFailingCheck } from "./runs-overview.js";
import { evaluatePostedPrReview } from "./timeline-model.js";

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
          canToggleNative: Boolean(item.linkedPrItem),
          nativeLabel: "CI & Readiness",
          embeddedLabel: "Pipeline & Review",
        };
      }
      if (!targetPipe && item.thread?.id && reviewSubMode !== "ci") {
        return {
          kind: "runs",
          key: `thread:${item.thread.id}`,
          prViewTab: null,
          canToggleNative: Boolean(item.linkedPrItem),
          nativeLabel: "CI & Readiness",
          embeddedLabel: "Thread & PR",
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

// Which side of the Review stage opens: "embedded", the work, or "ci", the checks, whose Fix is
// what a pull request in conflict or with a red check waits for. One that a run of Postil's
// failed keeps the run in view, with its error and Retry.
export function reviewSubModeFor(item, stage) {
  const pr = item.kind === "pr" ? item.hubItem : item.linkedPrItem;
  return stage?.id === "review_ci" && stage.byChecks && prQuickFixAction(pr) ? "ci" : "embedded";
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
  { activePipe = false, lane = "easy", launching = false, onFixCi, fixIsMain = false, onMarkReady },
) {
  if (!prItem || prItem.kind !== "pullRequest") return { nodes: [], acts: [] };
  const readiness = summarizePrReadiness(prItem);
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
  if (prItem.isDraft && onMarkReady) {
    const ready = pill("Mark ready", () => onMarkReady(prItem, ready), {
      icon: "check",
      key: "mark-ready",
    });
    ready.title = "Mark the pull request ready for review";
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
  const ready =
    isDraft && prHub && onMarkReady
      ? mainPill("Mark ready", "check", () => onMarkReady(prHub, ready), "cyan")
      : null;
  if (canOpenEmbedded && onOpenEmbeddedControls) {
    // The work's own dock merges or pushes: this one says which is next there.
    const next = unpushed ? "Push…" : conflicts ? "Merge or push" : "Merge…";
    const open = mainPill(next, "gitMerge", () => onOpenEmbeddedControls(), "cyan");
    if (ready) open.classList.remove("is-main", "dock-main", "tone-cyan");
    acts.push(open);
  } else if (!item.isActiveRepo && item.pipeline && onSwitchRepo) {
    acts.push(pill(`Switch to ${item.repoName}`, () => onSwitchRepo(), { icon: "arrowRight" }));
  }
  if (ready) acts.push(ready);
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
