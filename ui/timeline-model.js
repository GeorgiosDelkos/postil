// Pure rich lifecycle timeline engine for Postil's Unified Timeline Hub.
// Turns any unified item (GitHub Issue, Standalone PR, Draft Plan, Standalone Local Thread, or
// Open Margin Notes) into a vertical sequence of glanceable milestone cards with live status,
// telemetry chips, previews, action hints, and deterministic auto-stage focus.
// Kept completely free of DOM globals so `node --test` tests every state directly.

import { filesLabel, formatAge, isConflictingPr, laneLabel } from "./hub.js";
import { blockerOf } from "./blocked.js";
import { whoRuns } from "./effort.js";
import { isPlanReadyToPublish, planStatusLabel } from "./plan-helpers.js";
import { isLive } from "./run.js";
import { isFailingCheck, prNumberOf } from "./runs-overview.js";
import { endReason, runFailure } from "./run-reply.js";
import { summarizePostFixReview } from "./review-standing.js";
import {
  isPlanStageEntry,
  isPlanJudgeStageEntry,
  isImplementStageEntry,
  isPlanningPhase,
  effectivePullRequest,
  prMergeKey,
  elsewhereMergeId,
  effectiveThreadState,
  isItemLaneDiscarded,
} from "./pipeline-rules.js";
import { truncateText, runAgentSubline, runAttentionReason } from "./timeline-parts.js";
import { buildReviewAndCiStage, buildMergeStage } from "./timeline-review.js";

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

// Who drafted `plan` last, as it ran; before the first draft, who is picked to.
function plannedBy(plan) {
  const { agent, model, effort } =
    plan.turns?.findLast((turn) => turn.role === "planner" && turn.agent) ?? plan;

  return whoRuns(agent, model, typeof effort === "object" ? effort : null);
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
  const needsAttention = indexed.some((s) => s.state === "attention" || s.state === "failed");
  const isActive = indexed.some((s) => s.state === "active");

  return {
    track,
    tone,
    headline,
    activity,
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
