// Pure rich lifecycle timeline engine for Postil's Unified Timeline Hub.
// Turns any unified item (GitHub Issue, Standalone PR, Draft Plan, Standalone Local Thread, or
// Open Margin Notes) into a vertical sequence of glanceable milestone cards with live status,
// telemetry chips, previews, action hints, and deterministic auto-stage focus.
// Kept completely free of DOM globals so `node --test` tests every state directly.

import { formatAge, isConflictingPr, laneLabel, summarizePrReadiness } from "./hub.js";
import { isPlanReadyToPublish, planStatusLabel } from "./plan-helpers.js";
import { foldRun, isLive, openPermission, openQuestion } from "./run.js";
import { isFailingCheck, prNumberOf } from "./runs-overview.js";
import { liveRunActivity, reviewOutcome } from "./status.js";

export const STAGE_STATES = ["done", "active", "attention", "failed", "upcoming", "skipped"];

// Middle-column timeline width bounds and slim milestone rail width (px).
export const TIMELINE_DEFAULT_WIDTH = 380;
export const TIMELINE_MIN_WIDTH = 300;
export const TIMELINE_MAX_WIDTH = 520;
export const TIMELINE_RAIL_WIDTH = 56;
export const WORKBENCH_MIN_WIDTH = 440;
export const TIMELINE_GAP = 10;

// Clamps a persisted or dragged middle-timeline width inside `[min, max]` while leaving at least
// `WORKBENCH_MIN_WIDTH` px for the right Action Workbench when `shellWidth` is known.
export function clampTimelineWidth(width, shellWidth = 0) {
  const raw = Number.isFinite(width) ? Math.round(width) : TIMELINE_DEFAULT_WIDTH;
  const maxByShell =
    Number.isFinite(shellWidth) && shellWidth > 0
      ? Math.max(TIMELINE_MIN_WIDTH, shellWidth - WORKBENCH_MIN_WIDTH - TIMELINE_GAP)
      : TIMELINE_MAX_WIDTH;
  const upper = Math.min(TIMELINE_MAX_WIDTH, maxByShell);
  return Math.max(TIMELINE_MIN_WIDTH, Math.min(raw, upper));
}

// Returns true when `.hub-shell` (Middle + Right columns combined) is too narrow to show a full
// timeline beside the Action Workbench, triggering automatic slim 56px milestone rail mode.
export function shouldAutoCollapseTimeline(shellWidth) {
  return (
    Number.isFinite(shellWidth) &&
    shellWidth > 0 &&
    shellWidth < TIMELINE_MIN_WIDTH + WORKBENCH_MIN_WIDTH + TIMELINE_GAP
  );
}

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

function aiRelevanceChip(relevance) {
  switch (relevance) {
    case "relevant":
      return { label: "Relevant", tone: "ok" };
    case "possibly_fixed":
      return { label: "Possibly fixed", tone: "warn" };
    case "irrelevant":
      return { label: "Stale / irrelevant", tone: "warn" };
    case "needs_rescoping":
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

function runAgentSubline(run, stage, nowMs) {
  const parts = [];
  const agent = run?.agent ?? stage?.agent ?? null;
  const model = run?.model ?? stage?.model ?? null;
  if (agent) parts.push(model ? `${agent} · ${model}` : agent);
  const live = run && isLive(run);
  if (live && run.startedAt) {
    const elapsed = formatElapsed(run.startedAt, nowMs);
    if (elapsed) parts.push(elapsed);
  }
  const activity = run ? liveRunActivity(run) : null;
  if (activity) parts.push(activity);
  return parts.join(" · ");
}

function stageIndexOf(pipeline, kind) {
  const stages = pipeline?.stages ?? [];
  return stages.findIndex((st) => st.kind === kind);
}

function runAttentionReason(run) {
  if (!run) return null;
  if (Array.isArray(run.entries)) {
    const { items } = foldRun(run.entries);
    const perm = openPermission(items);
    if (perm) return `Permission needed: ${truncateText(perm.title || "tool call", 60)}`;
    const q = openQuestion(items);
    if (q) return `Question: ${truncateText(q.message || "waiting for answer", 60)}`;
  } else if (run.status === "waiting" || run.needsAttention) {
    return "Waiting for your response";
  }
  return null;
}

function summarizePostFixReview(postFixReview) {
  if (!postFixReview) return { live: false, failed: false, stopped: false, findings: 0, label: "" };
  const live = Boolean(postFixReview.live || postFixReview.stages?.some((stage) => isLive(stage)));
  const outcome =
    !live && (postFixReview.outcome || postFixReview.stages?.length)
      ? (postFixReview.outcome ?? reviewOutcome(postFixReview))
      : null;
  const findings = postFixReview.findings?.length ?? postFixReview.findingsCount ?? 0;
  return {
    live,
    failed: outcome?.tone === "failed",
    stopped: outcome?.icon === "stopped",
    findings,
    label: outcome?.headline ?? "",
  };
}

// Picks the stage that should be auto-opened in the Right Action Workbench when an item is
// selected: failed > attention > active > first actionable/upcoming > last done.
export function defaultStageForTimeline(stages) {
  if (!Array.isArray(stages) || stages.length === 0) return null;
  const byState = (wanted) => stages.find((stage) => stage.state === wanted);
  const urgent = byState("failed") ?? byState("attention") ?? byState("active");
  if (urgent) return urgent.id;
  // Otherwise prefer the first non-skipped upcoming stage if any earlier stage is done, else
  // the last done stage, else the first stage.
  let lastDone = null;
  for (const stage of stages) {
    if (stage.state === "done") lastDone = stage;
  }
  if (lastDone) return lastDone.id;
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

function buildIssueTriageStage(item, hubItem, hasPipelineOrPr) {
  const ai = hubItem?.aiEvaluation ?? null;
  const evaluating = Boolean(hubItem?.evaluating);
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
  } else if (ai?.relevance === "possibly_fixed" || ai?.relevance === "irrelevant") {
    state = hasPipelineOrPr ? "done" : "attention";
    headline =
      ai.relevance === "possibly_fixed"
        ? "May already be fixed in codebase"
        : "Flagged as stale or irrelevant";
    if (!hasPipelineOrPr) actionHint = "Review or Close Issue →";
  } else if (hubItem?.evaluationError && !ai && !hasPipelineOrPr) {
    state = "attention";
    headline = "AI evaluation failed";
    actionHint = "Re-evaluate or Launch →";
  } else if (!hasPipelineOrPr) {
    state = "upcoming";
    headline = ai ? "Ready to plan or implement" : "Awaiting triage or launch";
    actionHint = "Pick Lane & Launch →";
  } else {
    state = "done";
    headline = ai ? `Triaged · ${relChip?.label ?? "Relevant"}` : "Triaged";
  }

  const preview = truncateText(
    ai?.summary || hubItem?.evaluationError || hubItem?.priorityReason || "",
    150,
  );
  return {
    id: "triage",
    title: "Triage",
    state,
    headline,
    subline: hubItem?.updatedAt ? `Updated ${formatAge(hubItem.updatedAt)}` : "",
    chips,
    preview,
    actionHint,
    target: { kind: "triage", repoPath: item.repoPath, issueNumber: item.number },
  };
}

function buildIssuePlanStage(item, pipeline, planSession, liveRun, nowMs) {
  const pipeStages = pipeline?.stages ?? [];
  const planIdx = stageIndexOf(pipeline, "plan");
  const judgeIdx = stageIndexOf(pipeline, "planJudge");
  const hasHardPlanStages = planIdx !== -1 || judgeIdx !== -1;
  const planStage = planIdx !== -1 ? pipeStages[planIdx] : null;
  const judgeStage = judgeIdx !== -1 ? pipeStages[judgeIdx] : null;
  const planDoc = pipeline?.plan ?? planSession?.document ?? null;
  const planJudge = pipeline?.planJudge ?? planSession?.judge ?? null;
  const stepCount = planDoc?.steps?.length ?? 0;
  const subCount = planSession?.subIssues?.length ?? 0;
  const proposalCount = planJudge?.proposals?.length ?? 0;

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
  } else if (
    pipeline?.status === "running" &&
    (planStage?.status === "running" || judgeStage?.status === "running")
  ) {
    const active = judgeStage?.status === "running" ? judgeStage : planStage;
    state = "active";
    headline =
      judgeStage?.status === "running" ? "Plan Judge critiquing plan…" : "Architect drafting plan…";
    subline = runAgentSubline(liveRun, active, nowMs);
  } else if (
    pipeline?.status === "failed" &&
    (planStage?.status === "failed" || judgeStage?.status === "failed")
  ) {
    const failed = judgeStage?.status === "failed" ? judgeStage : planStage;
    state = "failed";
    headline = `${failed.label ?? "Plan"} failed`;
    preview = truncateText(failed.error ?? "Stage failed", 140);
    actionHint = "Inspect & Retry →";
  } else if (
    pipeline?.status === "stopped" &&
    (planStage?.status === "pending" ||
      planStage?.status === "running" ||
      judgeStage?.status === "pending" ||
      judgeStage?.status === "running")
  ) {
    state = "attention";
    headline = "Planning stopped";
    actionHint = "Retry Stage →";
  } else if (hasHardPlanStages && planDoc) {
    state = "done";
    headline = "Architecture plan approved";
  } else if (planSession) {
    const running = Boolean(planSession.activeRunId) || planSession.status === "running";
    if (running) {
      state = "active";
      headline =
        planSession.activeRole === "judge" ? "Plan Judge reviewing…" : "Planner drafting spec…";
      subline = planSession.liveActivity ?? "";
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

function buildIssueImplementStage(item, pipeline, thread, liveRun, hasPr, nowMs) {
  const stages = pipeline?.stages ?? [];
  const currentStage = stages[pipeline?.currentStage ?? 0] ?? null;
  const implIdx = stageIndexOf(pipeline, "implement");
  const isPlanRunningOrGated =
    pipeline?.status === "awaitingGate" ||
    (pipeline?.status === "running" &&
      (currentStage?.kind === "plan" || currentStage?.kind === "planJudge")) ||
    (pipeline?.status === "failed" &&
      (currentStage?.kind === "plan" || currentStage?.kind === "planJudge"));

  const isFollowUpLive = Boolean(liveRun && isLive(liveRun)) && pipeline?.status !== "running";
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
  } else if (isPlanRunningOrGated) {
    state = "upcoming";
    headline = "Waiting for approved plan";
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
  } else if (permOrQuestion && !hasPr) {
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
  } else if (!hasPr && thread?.state === "discarded") {
    state = "attention";
    headline = "Worktree discarded";
    actionHint = "Delete or Relaunch →";
  } else if (!hasPr && thread?.state === "applied") {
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
      runId: liveRun?.id ?? pipeline?.implementRunId ?? pipeline?.id ?? null,
      threadId: thread?.id ?? pipeline?.id ?? null,
    },
  };
}

function buildIssueOpenPrStage(item, pipeline, thread, prItem, implState, postFix, nowMs) {
  const pr = thread?.pullRequest ?? null;
  const prNumber = prItem?.number ?? (pr ? Number(prNumberOf(pr.url)) || null : null);
  const hasPr = Boolean(prItem || pr);
  const prDraft = prItem ? Boolean(prItem.isDraft) : pr ? pr.isDraft !== false : false;
  const threadApplied = !hasPr && thread?.state === "applied";
  const threadDiscarded = !hasPr && thread?.state === "discarded";

  const chips = [];
  if (prNumber) {
    chips.push({
      label: prDraft ? `PR #${prNumber} · Draft` : `PR #${prNumber}`,
      tone: prDraft ? "warn" : "ok",
    });
  }
  if (prItem?.changedFiles > 0) {
    chips.push({ label: `${prItem.changedFiles} files`, tone: "neutral" });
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
    headline = prDraft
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
  } else if (implState === "done") {
    if (postFix.live) {
      state = "active";
      headline = "Running pre-PR peer review…";
      subline = runAgentSubline(item.liveRun, null, nowMs);
    } else if (postFix.failed) {
      state = "failed";
      headline = "Pre-PR review failed";
      actionHint = "Inspect Review or Open PR →";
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

function buildReviewAndCiStage({
  prItem,
  prPipeline,
  thread,
  liveRun,
  postFix,
  hasPr,
  implDone,
  nowMs,
}) {
  const pr = thread?.pullRequest ?? null;
  const prOpen = prItem ? true : pr?.state === "open";
  const prMerged = !prItem && pr?.state === "merged";
  const prClosed = !prItem && pr?.state === "closed";
  const prDraft = prItem ? Boolean(prItem.isDraft) : pr ? pr.isDraft !== false : false;
  const ahead = Boolean(prOpen && pr?.lastPushed && thread?.tip && pr.lastPushed !== thread.tip);
  const readiness = prItem ? summarizePrReadiness(prItem) : null;
  const hasConflicts = isConflictingPr(prItem);
  const hasFailingCi =
    prItem?.checksState === "failing" || (prItem?.checks ?? []).some(isFailingCheck);
  const hasRunningCi = prItem?.checksState === "pending" || (readiness?.counts.running ?? 0) > 0;
  const isFollowUpLive = Boolean(liveRun && isLive(liveRun)) && !postFix.live && hasPr;
  const permOrQuestion = hasPr ? runAttentionReason(liveRun) : null;
  const prReviewLive = Boolean(
    prPipeline && (prPipeline.status === "running" || prPipeline.status === "awaitingGate"),
  );
  const prReviewFailed = prPipeline?.status === "failed";
  const prReviewUnposted = Boolean(
    prPipeline &&
    prPipeline.kind === "pullRequest" &&
    !prPipeline.writablePr &&
    prPipeline.status === "completed" &&
    !prPipeline.prReviewSubmitted,
  );

  const chips = [];
  if (readiness) {
    chips.push({
      label: `Review: ${readiness.review.label}`,
      tone: mapReadinessTone(readiness.review.tone),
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

  if (hasPr && implDone) {
    if (prMerged) {
      state = "done";
      headline = "Reviewed & checks passed";
    } else if (prClosed) {
      state = "done";
      headline = "PR closed on GitHub";
    } else if (permOrQuestion) {
      state = "attention";
      headline = permOrQuestion;
      subline = runAgentSubline(liveRun, null, nowMs);
      actionHint = "Respond Now →";
    } else if (isFollowUpLive) {
      state = "active";
      headline = "Applying PR follow-up fixes…";
      subline = runAgentSubline(liveRun, null, nowMs);
    } else if (prReviewLive) {
      const stage = prPipeline.stages?.[prPipeline.currentStage ?? 0] ?? null;
      state = prPipeline.status === "awaitingGate" ? "attention" : "active";
      headline =
        prPipeline.status === "awaitingGate"
          ? "Fix PR Plan Gate awaiting approval"
          : `${stage?.label ?? "Reviewing PR"}…`;
      subline = runAgentSubline(liveRun, stage, nowMs);
      if (state === "attention") actionHint = "Approve Plan →";
    } else if (postFix.live) {
      state = "active";
      headline = "Running final pre-push review…";
      subline = runAgentSubline(liveRun, null, nowMs);
    } else if (prReviewFailed) {
      const failed = prPipeline.stages?.find((st) => st.status === "failed");
      state = "failed";
      headline = `${failed?.label ?? "PR review"} failed`;
      preview = truncateText(failed?.error ?? "Retry PR review", 140);
      actionHint = "Retry Review →";
    } else if (postFix.failed) {
      state = "failed";
      headline = "Final review failed";
      actionHint = "Inspect or Re-run Review →";
    } else if (postFix.findings > 0) {
      state = "attention";
      headline = `Final review found ${postFix.findings} ${postFix.findings === 1 ? "issue" : "issues"}`;
      actionHint = "Fix Findings →";
    } else if (prReviewUnposted) {
      const n = prPipeline.findings?.length ?? 0;
      state = "attention";
      headline =
        n > 0
          ? `PR review ready · ${n} ${n === 1 ? "finding" : "findings"}`
          : "PR review clean · ready to submit";
      actionHint = "Submit PR Review →";
    } else if (ahead) {
      state = "attention";
      headline = "Unpushed fixes ready to push";
      actionHint = "Review & Push Updates →";
    } else if (hasConflicts && hasFailingCi) {
      state = "failed";
      headline = "Merge conflicts & failing CI";
      preview = truncateText(prItem?.ciFailureExcerpt ?? "", 140);
      actionHint = "Resolve Conflicts & Fix CI →";
    } else if (hasConflicts) {
      state = "failed";
      headline = "Merge conflicts with base branch";
      actionHint = "Resolve Conflicts →";
    } else if (hasFailingCi) {
      state = "failed";
      headline = `CI failing (${readiness?.failures.detail || "check logs"})`;
      preview = truncateText(prItem?.ciFailureExcerpt ?? "", 140);
      actionHint = "Fix Failing CI →";
    } else if (prItem?.reviewDecision === "CHANGES_REQUESTED") {
      state = "attention";
      headline = "Changes requested on GitHub";
      actionHint = "Address PR Comments →";
    } else if (prDraft) {
      state = "attention";
      headline = "Draft PR open · review before triggering CI";
      subline = "Mark Ready when adversarial review is complete";
      actionHint = "Review or Mark Ready →";
    } else if (hasRunningCi) {
      state = "active";
      headline = `CI checks running (${readiness?.failures.detail || "in progress"})`;
    } else if (prOpen) {
      state = "done";
      headline =
        (readiness?.counts.passed ?? 0) > 0
          ? `All clear · ${readiness.failures.detail}`
          : "PR ready for merge";
    }
  }

  return {
    id: "review_ci",
    title: "Review & CI",
    state,
    headline,
    subline,
    chips,
    preview,
    actionHint,
    target: {
      kind: "review_ci",
      prNumber: prItem?.number ?? (pr ? Number(prNumberOf(pr.url)) || null : null),
      prPipelineId: prPipeline?.id ?? null,
      threadId: thread?.id ?? null,
    },
  };
}

function buildMergeStage({ prItem, thread, reviewCiState, hasPr }) {
  const pr = thread?.pullRequest ?? null;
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

  if (prMerged) {
    state = "done";
    headline = "Merged — lifecycle complete";
  } else if (prClosed) {
    state = "failed";
    headline = "Closed without merging";
    actionHint = "Clean Up Worktree →";
  } else if (hasPr && reviewCiState === "done" && prOpen) {
    state = "attention";
    headline = `PR #${prNumber ?? ""} ready to merge`.trim();
    subline = "Regular merge commit · deletes branch & retires item";
    actionHint = "Merge PR →";
  } else if (hasPr && prDraft) {
    state = "upcoming";
    headline = "Mark Ready & pass CI before merging";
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
      threadId: thread?.id ?? null,
    },
  };
}

function buildIssueTimeline(item, nowMs) {
  const hubItem = item.hubItem ?? null;
  const prItem = item.linkedPrItem ?? null;
  const pipeline = item.pipeline ?? null;
  const prPipeline = item.prReviewPipeline ?? null;
  const thread = item.thread ?? null;
  const planSession = item.plan ?? null;
  const liveRun = item.liveRun ?? null;
  const postFix = summarizePostFixReview(item.postFixReview);
  const hasPr = Boolean(prItem || thread?.pullRequest);

  const triage = buildIssueTriageStage(item, hubItem, Boolean(pipeline || hasPr || planSession));
  const plan = buildIssuePlanStage(item, pipeline, planSession, liveRun, nowMs);
  const implement = buildIssueImplementStage(item, pipeline, thread, liveRun, hasPr, nowMs);
  const openPr = buildIssueOpenPrStage(
    item,
    pipeline,
    thread,
    prItem,
    implement.state,
    postFix,
    nowMs,
  );
  const reviewCi = buildReviewAndCiStage({
    prItem,
    prPipeline,
    thread,
    liveRun,
    postFix,
    hasPr,
    implDone: implement.state === "done",
    nowMs,
  });
  const merge = buildMergeStage({ prItem, thread, reviewCiState: reviewCi.state, hasPr });

  const stages = [triage, plan, implement, openPr, reviewCi, merge];
  const focusId = defaultStageForTimeline(stages);
  const focus = stages.find((s) => s.id === focusId) ?? stages[0];
  const tone = stageStateToTone(focus.state);
  const microBadge = issueMicroBadge(stages, hubItem);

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
      label: `${prItem.changedFiles} files · +${prItem.additions ?? 0} -${prItem.deletions ?? 0}`,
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
    const fixStage = buildIssueImplementStage(item, pipeline, thread, liveRun, true, nowMs);
    fixStage.title = "Fix PR";
    stages.push(fixStage);
  }

  const implDone = isWritableFix ? stages[1].state === "done" : true;
  const reviewCi = buildReviewAndCiStage({
    prItem,
    prPipeline: isWritableFix ? item.prReviewPipeline : pipeline,
    thread,
    liveRun,
    postFix,
    hasPr: true,
    implDone,
    nowMs,
  });
  const merge = buildMergeStage({
    prItem,
    thread,
    reviewCiState: reviewCi.state,
    hasPr: true,
  });
  stages.push(reviewCi, merge);

  const focusId = defaultStageForTimeline(stages);
  const focus = stages.find((s) => s.id === focusId) ?? stages[0];
  return finalizeTimeline("pr", stages, {
    headline: focus.headline,
    activity: focus.subline || focus.actionHint || focus.preview || "",
    tone: stageStateToTone(focus.state),
    microBadge: prMicroBadge(stages, prItem),
  });
}

// ---------------------------------------------------------------------------
// Track C — Draft Planning Session Lifecycle (Draft & Refine -> Sub-Issues & Export -> Launch)
// ---------------------------------------------------------------------------

function buildPlanTimeline(item) {
  const plan = item.plan;
  const running = Boolean(plan?.activeRunId) || plan?.status === "running";
  const ready = isPlanReadyToPublish(plan);
  const published = plan?.status === "published" || (plan?.publishedIssues?.length ?? 0) > 0;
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
    subline: running
      ? (plan.liveActivity ?? "")
      : plan?.agent
        ? `${plan.agent}${plan.model ? ` · ${plan.model}` : ""}`
        : "",
    chips: draftChips,
    preview: truncateText(plan?.lastError || doc?.summary || plan?.goal || "", 140),
    actionHint: draftHint,
    target: { kind: "plan", planId: plan?.id ?? null, repoPath: item.repoPath },
  };

  const publishStage = {
    id: "publish",
    title: "Sub-Issues & Export",
    state: published ? "done" : ready ? "attention" : "upcoming",
    headline: published
      ? `Published ${plan.publishedIssues?.length ?? 1} GitHub issue${(plan.publishedIssues?.length ?? 1) === 1 ? "" : "s"}`
      : ready
        ? subCount > 0
          ? `${subCount} sub-issues ready to publish`
          : "Ready to publish or export to docs/plans/"
        : "Complete draft before publishing",
    subline: plan?.exportedPath ? `Saved to ${plan.exportedPath}` : "",
    chips: subCount > 0 ? [{ label: `${subCount} sub-issues`, tone: "accent" }] : [],
    preview: "",
    actionHint: !published && ready ? "Publish or Save Plan →" : "",
    target: { kind: "plan_publish", planId: plan?.id ?? null, repoPath: item.repoPath },
  };

  const launchStage = {
    id: "launch",
    title: "Launch",
    state: published ? "attention" : "upcoming",
    headline: published ? "Ready to launch implementation" : "Starts once published",
    subline: "",
    chips: [],
    preview: "",
    actionHint: published ? "Launch Lane →" : "",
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
        : ready
          ? { label: "Ready", tone: "accent" }
          : { label: "Draft", tone: "idle" },
  });
}

// ---------------------------------------------------------------------------
// Track D — Standalone Local Thread & Open Margin Notes
// ---------------------------------------------------------------------------

function buildThreadTimeline(item, nowMs) {
  const run = item.liveRun ?? item.latestRun ?? null;
  const thread = item.thread ?? null;
  const review = summarizePostFixReview(item.postFixReview);
  const pr = thread?.pullRequest ?? null;
  const isLiveRun = Boolean(run && isLive(run));
  const permOrQuestion = runAttentionReason(run);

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
  }

  const runStage = {
    id: "run",
    title: run?.readOnly ? "Ask" : "Run",
    state: runState,
    headline: runHeadline,
    subline: runAgentSubline(run, null, nowMs),
    chips: run?.id ? [{ label: run.id, tone: "neutral" }] : [],
    preview: truncateText(run?.problem ?? "", 140),
    actionHint: runHint,
    target: { kind: "thread_run", threadId: item.threadId, runId: run?.id ?? item.threadId },
  };

  if (run?.readOnly || thread?.mode === "read") {
    const stages = [runStage];
    return finalizeTimeline("thread", stages, {
      headline: runStage.headline,
      activity: runStage.subline || runStage.actionHint,
      tone: stageStateToTone(runStage.state),
      microBadge: {
        label: runState === "active" ? "Asking" : "Ask",
        tone: runState === "active" ? "live" : "idle",
      },
    });
  }

  let peerState = "upcoming";
  let peerHeadline = "Optional peer review";
  let peerHint = "";
  if (review.live) {
    peerState = "active";
    peerHeadline = "Peer reviewers auditing changes…";
  } else if (review.failed) {
    peerState = "failed";
    peerHeadline = "Peer review failed";
    peerHint = "Inspect Review →";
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

  let finishState = "upcoming";
  let finishHeadline = "Apply locally or open PR";
  let finishHint = "";
  if (pr?.state === "merged" || thread?.state === "applied") {
    finishState = "done";
    finishHeadline = pr?.state === "merged" ? "PR merged" : "Applied to working tree";
  } else if (pr?.state === "open") {
    finishState = "attention";
    finishHeadline = `PR #${prNumberOf(pr.url) ?? ""} open`.trim();
    finishHint = "Manage PR →";
  } else if (thread?.state === "discarded") {
    finishState = "skipped";
    finishHeadline = "Discarded";
  } else if (runState === "done") {
    finishState = "attention";
    finishHeadline = "Ready to apply or open PR";
    finishHint = "Apply or Open PR →";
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
        : runState === "failed" || peerState === "failed"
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

function issueMicroBadge(stages, hubItem) {
  const byId = new Map(stages.map((s) => [s.id, s]));
  const failed = stages.find((s) => s.state === "failed");
  if (failed) {
    if (failed.id === "review_ci") return { label: "CI / Conflicts", tone: "failed" };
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
  if (byId.get("plan")?.state === "attention") return { label: "Plan Gate", tone: "attention" };
  if (byId.get("implement")?.state === "attention")
    return { label: "Needs you", tone: "attention" };
  if (byId.get("open_pr")?.state === "attention") return { label: "Open PR", tone: "attention" };
  if (byId.get("review_ci")?.state === "attention")
    return { label: "Review PR", tone: "attention" };
  if (byId.get("merge")?.state === "attention") return { label: "Merge", tone: "done" };
  if (hubItem?.aiEvaluation?.relevance === "possibly_fixed") {
    return { label: "Fixed?", tone: "attention" };
  }
  if (hubItem?.priority) return { label: hubItem.priority, tone: "idle" };
  return { label: "Open", tone: "idle" };
}

function prMicroBadge(stages, prItem) {
  const failed = stages.find((s) => s.state === "failed");
  if (failed)
    return { label: isConflictingPr(prItem) ? "Conflicts" : "CI failing", tone: "failed" };
  const active = stages.find((s) => s.state === "active");
  if (active) return { label: active.id === "implement" ? "Fixing…" : "Reviewing", tone: "live" };
  const byId = new Map(stages.map((s) => [s.id, s]));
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
