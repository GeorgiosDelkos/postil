// Stage-specific Right Action Workbench builders for the Unified Timeline Hub.
// Keeps `hub-view.js` focused on orchestration while providing reusable stage cards for
// PR Readiness & CI Checks, Plan summaries, Merge Readiness Checklists, upcoming/cross-repo
// stage bridges, and deterministic embedded `runsView` routing.

import { el, uiIcon, webUrl } from "./dom.js";
import {
  checkBucket,
  classifyCheck,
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

// Builds the PR Readiness Signal Strip (Review / Status / Tests / E2E Tests) and CI Checks
// breakdown card for a GitHub Pull Request item.
export function buildPrReadinessSections(
  prItem,
  { activePipe = false, lane = "easy", launching = false, onFixCi, onMarkReady },
) {
  const sections = [];
  if (!prItem || prItem.kind !== "pullRequest") return sections;

  const readiness = summarizePrReadiness(prItem);
  const signalSec = el("section", "hub-doc-section");
  const signalGrid = el("div", "hub-pr-signals");
  const signalDefs = [
    { title: "Review", icon: "shieldCheck", data: readiness.review },
    { title: "CI", icon: "activity", data: readiness.failures },
    { title: "Tests", icon: "check", data: readiness.tests },
    { title: "E2E", icon: "sparkles", data: readiness.e2e },
  ];
  for (const { title, icon, data } of signalDefs) {
    const tile = el("div", `hub-pr-signal tone-${data.tone}`);
    tile.title = `${title}: ${data.label} — ${data.detail}`;
    const top = el("div", "hub-pr-signal-top");
    const iconBadge = el("span", `hub-pr-signal-icon tone-${data.tone}`);
    iconBadge.append(uiIcon(icon));
    top.append(iconBadge, el("span", "hub-pr-signal-label", title));
    const val = el("div", `hub-pr-signal-value tone-${data.tone}`, data.label);
    tile.append(top, val);
    signalGrid.append(tile);
  }
  signalSec.append(signalGrid);
  sections.push(signalSec);

  const hasConflicts = isConflictingPr(prItem);
  const fixAction = !activePipe ? prQuickFixAction(prItem) : null;
  if (readiness.counts.total > 0 || prItem.isDraft || hasConflicts) {
    const ciSec = el("section", "hub-doc-section");
    const ciHead = el("div", "hub-roster-head");
    const ciHeadLeft = el("div", "hub-ci-head-left");
    ciHeadLeft.append(
      el("div", "hub-subhead", readiness.counts.total > 0 ? "Checks" : "Readiness"),
    );
    if (readiness.counts.total > 0 || hasConflicts) {
      const pills = el("div", "hub-ci-summary-pills");
      if (hasConflicts) {
        pills.append(el("span", "hub-ci-pill tone-failed", "Conflicts"));
      }
      if (readiness.counts.failed > 0) {
        pills.append(el("span", "hub-ci-pill tone-failed", `${readiness.counts.failed} failed`));
      }
      if (readiness.counts.action > 0) {
        pills.append(el("span", "hub-ci-pill tone-attention", `${readiness.counts.action} action`));
      }
      if (readiness.counts.running > 0) {
        pills.append(
          el("span", "hub-ci-pill tone-attention", `${readiness.counts.running} running`),
        );
      }
      if (readiness.counts.passed > 0) {
        pills.append(el("span", "hub-ci-pill tone-done", `${readiness.counts.passed} passed`));
      }
      if (readiness.counts.skipped > 0) {
        pills.append(el("span", "hub-ci-pill tone-muted", `${readiness.counts.skipped} skipped`));
      }
      ciHeadLeft.append(pills);
    }
    ciHead.append(ciHeadLeft);

    const quickBar = el("div", "runs-thread-actions");
    if (fixAction && onFixCi) {
      const ciLane = lane === "custom" ? "easy" : lane;
      const fixBtn = el("button", "button hub-icon-btn");
      fixBtn.type = "button";
      fixBtn.disabled = launching;
      fixBtn.title = `${fixAction.labelBase} in ${laneLabel(ciLane)} Lane`;
      fixBtn.append(
        uiIcon("bolt"),
        el("span", "", `${fixAction.labelBase} (${laneLabel(ciLane)})`),
      );
      fixBtn.addEventListener("click", () => onFixCi(prItem, ciLane, fixAction));
      quickBar.append(fixBtn);
    }
    if (prItem.isDraft && onMarkReady) {
      const readyBtn = el("button", "button hub-icon-btn");
      readyBtn.type = "button";
      readyBtn.append(uiIcon("check"), el("span", "", "Mark Ready for Review"));
      readyBtn.addEventListener("click", () => onMarkReady(prItem, readyBtn));
      quickBar.append(readyBtn);
    }
    if (quickBar.childElementCount > 0) ciHead.append(quickBar);
    ciSec.append(ciHead);

    if (readiness.counts.total > 0) {
      const ciCard = el("div", "hub-ci-card");
      const bar = el("div", "hub-ci-bar");
      const total = readiness.counts.total;
      const segs = [
        ["failed", readiness.counts.failed],
        ["action", readiness.counts.action],
        ["running", readiness.counts.running],
        ["passed", readiness.counts.passed],
        ["skipped", readiness.counts.skipped],
      ];
      for (const [kind, count] of segs) {
        if (count <= 0) continue;
        const seg = el("span", `hub-ci-bar-seg seg-${kind}`);
        seg.style.width = `${(count / total) * 100}%`;
        bar.append(seg);
      }
      ciCard.append(bar);

      const rows = el("div", "hub-ci-rows");
      const catLabels = { e2e: "E2E", test: "Tests", lint: "Lint" };
      const bucketGlyph = { failed: "✕", action: "!", running: "●", passed: "✓", skipped: "–" };
      for (const chk of readiness.sortedChecks) {
        const bucket = checkBucket(chk);
        const cat = classifyCheck(chk);
        const row = el("div", `hub-ci-row bucket-${bucket}`);
        const badge = el("span", `hub-ci-glyph bucket-${bucket}`, bucketGlyph[bucket]);
        const main = el("div", "hub-ci-row-main");
        main.append(el("span", "hub-ci-row-name", chk.name));
        if (chk.workflowName) {
          main.append(el("span", "hub-ci-row-wf", chk.workflowName));
        }
        const right = el("div", "hub-ci-row-right");
        if (cat && catLabels[cat]) {
          right.append(el("span", `hub-ci-cat cat-${cat}`, catLabels[cat]));
        }
        if (webUrl(chk.detailsUrl)) {
          const link = el("a", "md-link hub-ci-log-link", "Log ↗");
          link.href = webUrl(chk.detailsUrl);
          link.rel = "noopener noreferrer";
          right.append(link);
        }
        row.append(badge, main, right);
        rows.append(row);
      }
      ciCard.append(rows);
      ciSec.append(ciCard);
    }
    if (prItem.ciFailureExcerpt) {
      ciSec.append(el("pre", "hub-ci-excerpt", prItem.ciFailureExcerpt));
    }
    sections.push(ciSec);
  }

  return sections;
}

// Builds a clean Plan summary & handoff card for Draft Plans and Issue Plan stages (while full
// inline Plan editing arrives in PR 3).
export function buildPlanBridgeStage(
  item,
  stage,
  { hasOpenPr = false, onOpenPlanSession, onPlanIssue, onSwitchRepo },
) {
  const wrap = el("div", "hub-plan-bridge-card");
  const plan = item.plan;

  if (plan) {
    const head = el("div", "hub-roster-head");
    head.append(
      el("div", "hub-subhead", `Plan ${plan.id}`),
      el("span", "hub-timeline-chip tone-info", stage?.headline || plan.status || "Draft"),
    );
    wrap.append(head);
    wrap.append(el("h3", "hub-plan-bridge-title", plan.title || item.title));
    if (plan.document?.goal) {
      wrap.append(el("p", "hub-plan-bridge-desc", plan.document.goal));
    }
    const meta = el("div", "hub-timeline-chips");
    const stepsCount = plan.document?.steps?.length ?? 0;
    if (stepsCount > 0) {
      meta.append(el("span", "hub-timeline-chip tone-neutral", `${stepsCount} steps`));
    }
    if (plan.judge?.verdict) {
      const tone =
        plan.judge.verdict === "approve"
          ? "done"
          : plan.judge.verdict === "reject"
            ? "failed"
            : "attention";
      meta.append(el("span", `hub-timeline-chip tone-${tone}`, `Judge: ${plan.judge.verdict}`));
    }
    const subCount = plan.subIssues?.length ?? 0;
    if (subCount > 0) {
      meta.append(el("span", "hub-timeline-chip tone-neutral", `${subCount} sub-issues`));
    }
    if (meta.childElementCount > 0) wrap.append(meta);

    if (stage?.id === "judge" && plan.judge?.summary) {
      wrap.append(el("p", "hub-plan-bridge-desc", plan.judge.summary));
    }
    if (plan.lastError) {
      wrap.append(el("div", "hub-roster-error", plan.lastError));
    }

    const actions = el("div", "hub-plan-bridge-actions");
    if (onOpenPlanSession) {
      const openBtn = el("button", "button primary hub-icon-btn");
      openBtn.type = "button";
      openBtn.append(el("span", "", "Open Plan Workspace"), uiIcon("arrowRight"));
      openBtn.addEventListener("click", () => onOpenPlanSession(plan.id));
      actions.append(openBtn);
    }
    wrap.append(actions);
    return wrap;
  }

  // Non-active-repo Hard-lane Plan Gate
  if (item.pipeline && !item.isActiveRepo) {
    wrap.append(
      el("h3", "hub-plan-bridge-title", `Plan Gate in ${item.repoName}`),
      el(
        "p",
        "hub-plan-bridge-desc",
        `Pipeline ${item.pipeline.id} is running in ${item.repoName}. Switch to that repository to review and approve its plan gate inline.`,
      ),
    );
    const actions = el("div", "hub-plan-bridge-actions");
    if (onSwitchRepo) {
      const btn = el("button", "button primary hub-icon-btn");
      btn.type = "button";
      btn.append(el("span", "", `Switch to ${item.repoName}`), uiIcon("arrowRight"));
      btn.addEventListener("click", () => onSwitchRepo());
      actions.append(btn);
    }
    wrap.append(actions);
    return wrap;
  }

  // Optional Plan stage on an Issue with no plan yet
  wrap.append(
    el("h3", "hub-plan-bridge-title", "Optional Architecture Plan"),
    el(
      "p",
      "hub-plan-bridge-desc",
      hasOpenPr
        ? "A pull request is already open for this issue, so starting a new plan is paused."
        : "Draft a structured spec with a Planner & Judge before launching an implementation lane, or skip straight to Triage & Launch.",
    ),
  );
  if (!hasOpenPr && item.hubItem && onPlanIssue) {
    const actions = el("div", "hub-plan-bridge-actions");
    const btn = el("button", "button primary hub-icon-btn");
    btn.type = "button";
    btn.append(el("span", "", "Start Planning Session"), uiIcon("arrowRight"));
    btn.addEventListener("click", () => onPlanIssue(item.hubItem));
    actions.append(btn);
    wrap.append(actions);
  }
  return wrap;
}

// Builds the Merge Readiness Checklist card for the final `merge` timeline stage.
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
  const prUrl = prHub?.url ?? fallbackPr?.url ?? prThread?.url ?? null;
  const prNumber = prHub?.number ?? fallbackPr?.number ?? null;

  if (!prHub && !fallbackPr && !prThread) {
    return buildStageFallbackCard({
      title: "Pull Request not open yet",
      hint: "Finish implementation and open a Pull Request first. Once open, its merge readiness checklist appears here.",
    });
  }

  const card = el("div", "hub-merge-card");
  const head = el("div", "hub-roster-head");
  head.append(
    el("div", "hub-subhead", prNumber ? `Merge Readiness · PR #${prNumber}` : "Merge Readiness"),
  );
  if (webUrl(prUrl)) {
    const link = el("a", "icon-button hub-timeline-ext-btn");
    link.href = webUrl(prUrl);
    link.rel = "noopener noreferrer";
    link.title = "Open PR on GitHub";
    link.setAttribute("aria-label", "Open PR on GitHub");
    link.append(uiIcon("externalLink"));
    head.append(link);
  }
  card.append(head);

  const isDraft = Boolean(prHub?.isDraft ?? fallbackPr?.isDraft ?? prThread?.isDraft);
  const checks = prHub?.checks ?? [];
  const failingChecks = checks.filter(isFailingCheck).length;
  const pendingChecks = checks.filter((c) => checkBucket(c) === "running").length;
  const conflicts = Boolean(prHub && isConflictingPr(prHub));
  const unpushed = hasUnpushedStageCommits(item, prThread);
  const codeReviewRow = summarizeMergeCodeReview(item, { prHub, prThread, unpushed });

  const rows = [
    {
      label: "Pull request status",
      value: isDraft ? "Draft — mark ready before merging" : "Ready for review",
      tone: isDraft ? "attention" : "done",
      icon: isDraft ? "alertCircle" : "check",
    },
    {
      label: "Code review",
      ...codeReviewRow,
    },
    {
      label: "CI checks",
      value:
        checks.length === 0
          ? "No checks reported"
          : failingChecks > 0
            ? `${failingChecks} failing check${failingChecks === 1 ? "" : "s"}`
            : pendingChecks > 0
              ? `${pendingChecks} check${pendingChecks === 1 ? "" : "s"} running`
              : `All ${checks.length} checks passing`,
      tone:
        failingChecks > 0
          ? "failed"
          : pendingChecks > 0
            ? "attention"
            : checks.length > 0
              ? "done"
              : "neutral",
      icon:
        failingChecks > 0
          ? "close"
          : pendingChecks > 0
            ? "activity"
            : checks.length > 0
              ? "check"
              : "issue",
    },
    {
      label: "Branch mergeability",
      value: !prHub
        ? "Checking mergeability"
        : conflicts
          ? "Merge conflicts with base branch"
          : "No merge conflicts",
      tone: !prHub ? "neutral" : conflicts ? "failed" : "done",
      icon: !prHub ? "issue" : conflicts ? "close" : "check",
    },
  ];
  if (unpushed) {
    rows.push({
      label: "Local commits",
      value: "Unpushed commits in worktree — push before merging",
      tone: "attention",
      icon: "alertCircle",
    });
  }

  const list = el("ul", "hub-merge-checklist");
  for (const row of rows) {
    const li = el("li", `hub-merge-row tone-${row.tone}`);
    const left = el("span", "hub-merge-row-left");
    const glyph = el("span", `hub-merge-glyph tone-${row.tone}`);
    glyph.append(uiIcon(row.icon));
    left.append(glyph, el("span", "", row.label));
    li.append(left, el("span", `hub-merge-val tone-${row.tone}`, row.value));
    list.append(li);
  }
  card.append(list);

  const actions = el("div", "hub-plan-bridge-actions");
  if (isDraft && prHub && onMarkReady) {
    const readyBtn = el("button", "button primary hub-icon-btn");
    readyBtn.type = "button";
    readyBtn.append(uiIcon("check"), el("span", "", "Mark Ready for Review"));
    readyBtn.addEventListener("click", () => onMarkReady(prHub, readyBtn));
    actions.append(readyBtn);
  }
  if (conflicts && prHub && onFixConflicts) {
    const fixBtn = el("button", "button hub-icon-btn");
    fixBtn.type = "button";
    fixBtn.disabled = launching;
    fixBtn.append(uiIcon("bolt"), el("span", "", "Resolve Conflicts"));
    fixBtn.addEventListener("click", () => onFixConflicts(prHub));
    actions.append(fixBtn);
  }
  if (canOpenEmbedded && onOpenEmbeddedControls) {
    const ctrlBtn = el("button", isDraft ? "button hub-icon-btn" : "button primary hub-icon-btn");
    ctrlBtn.type = "button";
    ctrlBtn.append(uiIcon("gitMerge"), el("span", "", "Merge & Push Controls"));
    ctrlBtn.addEventListener("click", () => onOpenEmbeddedControls());
    actions.append(ctrlBtn);
  } else if (!item.isActiveRepo && item.pipeline && onSwitchRepo) {
    const switchBtn = el("button", "button hub-icon-btn");
    switchBtn.type = "button";
    switchBtn.append(el("span", "", `Switch to ${item.repoName}`), uiIcon("arrowRight"));
    switchBtn.addEventListener("click", () => onSwitchRepo());
    actions.append(switchBtn);
  }
  if (actions.childElementCount > 0) card.append(actions);
  return card;
}

// Generic calm bridge card for upcoming stages or pipelines in a non-active repository.
export function buildStageFallbackCard({
  title,
  hint,
  primaryLabel = null,
  onPrimary = null,
  secondaryLabel = null,
  onSecondary = null,
}) {
  const card = el("div", "hub-plan-bridge-card");
  card.append(el("h3", "hub-plan-bridge-title", title));
  if (hint) card.append(el("p", "hub-plan-bridge-desc", hint));
  if (primaryLabel || secondaryLabel) {
    const actions = el("div", "hub-plan-bridge-actions");
    if (primaryLabel && onPrimary) {
      const btn = el("button", "button primary hub-icon-btn");
      btn.type = "button";
      btn.append(el("span", "", primaryLabel), uiIcon("arrowRight"));
      btn.addEventListener("click", onPrimary);
      actions.append(btn);
    }
    if (secondaryLabel && onSecondary) {
      const btn = el("button", "button", secondaryLabel);
      btn.type = "button";
      btn.addEventListener("click", onSecondary);
      actions.append(btn);
    }
    card.append(actions);
  }
  return card;
}
