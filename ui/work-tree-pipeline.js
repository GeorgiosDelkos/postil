// A pipeline in the work tree: the root of an issue or a pull request, with its stages.

import { isPipelineActive, pipelineStatusLabel } from "./runs-overview.js";
import { buildPeerReviewSubNode, summarizePeerReview } from "./work-tree-review.js";
import {
  collectFollowUps,
  entryIconKind,
  entryStatusTone,
  entryStatusWord,
  isLiveStatus,
} from "./work-tree-runs.js";

const STAGE_ICON = {
  completed: "resolved",
  running: "working",
  failed: "failed",
  skipped: "silent",
  pending: "pending",
};

const STAGE_TONE = {
  completed: "done",
  running: "live",
  failed: "failed",
  skipped: "idle",
  pending: "idle",
};

function makeStageLeaf(pipeline, stage, parentKey, runMap) {
  const run = stage.runId ? runMap.get(stage.runId) : null;
  const attention = run ? run.needsAttention : false;
  const live = stage.status === "running" || (run ? isLiveStatus(run.status) : false);
  const tone = attention ? "attention" : live ? "live" : (STAGE_TONE[stage.status] ?? "idle");
  const icon = attention ? "needs" : (STAGE_ICON[stage.status] ?? "pending");

  return {
    key: `pipeline:${pipeline.id}:stage:${stage.index}`,
    parentKey,
    kind: "stage",
    depth: 2,
    label: `${stage.index + 1}. ${stage.label}`,
    sub: `${stage.agent}${stage.runId ? ` · ${stage.runId}` : ""}`,
    badge: stage.runId ?? (stage.status === "pending" ? "" : stage.status),
    tone,
    icon,
    disabled: !stage.runId,
    children: [],
    defaultExpanded: false,
    meta: {
      pipelineId: pipeline.id,
      stageIndex: stage.index,
      runId: stage.runId ?? null,
    },
  };
}

// Builds a root tree node for a Lane pipeline (Issue or Pull Request) with nested sub-work:
// - Issue / writable PR: Plan & Gate (when present) · Run (+ follow-ups) · Review (when present)
// Canonical follow-up anchor for a pipeline: prefer the implementation stage over later review
// stages so Work Tree and Work Detail Views never diverge.
export function pipelineTailId(pipeline) {
  if (pipeline.implementRunId) return pipeline.implementRunId;
  const lastStageWithRun = [...(pipeline.stages ?? [])].reverse().find((s) => s.runId);
  return lastStageWithRun?.runId ?? pipeline.id;
}

// - Read-only PR: Audit Runs (stage list) · PR Review & Submit
export function buildPipelineNode(
  pipeline,
  runMap,
  childrenByParent,
  reviewsByTarget,
  knownViews,
  threadOf,
) {
  const rootKey = `pipeline:${pipeline.id}`;
  const stages = pipeline.stages ?? [];
  const isReadOnlyPr = pipeline.kind === "pullRequest" && !pipeline.writablePr;
  const kindWord =
    pipeline.kind === "pullRequest" ? `PR #${pipeline.number}` : `Issue #${pipeline.number}`;

  // Detect any waiting permission/question on a stage, follow-up, or post-fix peer review.
  const tailId = pipelineTailId(pipeline);
  const followUps = collectFollowUps(tailId, childrenByParent);
  const postFixReview = summarizePeerReview(pipeline.id, reviewsByTarget, knownViews);
  const stageRuns = stages.map((s) => (s.runId ? runMap.get(s.runId) : null)).filter(Boolean);
  const allPipeRuns = [...stageRuns, ...followUps];
  const waitingRun = allPipeRuns.find((r) => r.needsAttention) ?? null;
  const liveFollowUp = followUps.find((r) => isLiveStatus(r.status)) ?? null;

  const isWritablePr = pipeline.kind === "pullRequest" && Boolean(pipeline.writablePr);
  const thread = threadOf ? threadOf(pipeline.id) : null;
  const pr = thread?.pullRequest ?? null;
  const prOpen = pr?.state === "open";
  const prDraft = pr ? pr.isDraft !== false : false;
  const prMergedOrClosed = pr?.state === "merged" || pr?.state === "closed";
  const threadActionable = thread?.state === "open" || thread?.state === "evicted";
  const threadApplied = !pr && thread?.state === "applied";
  const threadDiscarded = !pr && thread?.state === "discarded";
  const ahead = Boolean(prOpen && pr?.lastPushed && thread?.tip && pr.lastPushed !== thread.tip);
  const liveWork =
    isPipelineActive(pipeline) || Boolean(liveFollowUp) || Boolean(postFixReview?.live);

  // A thread still where it started has no commit: the server refuses its pull request.
  const noCommit = Boolean(thread?.tip) && thread.tip === thread.fork;
  const readyToOpenPr =
    pipeline.kind === "issue" &&
    pipeline.status === "completed" &&
    !pr &&
    !noCommit &&
    (thread ? threadActionable : true);
  const failedOrStopped =
    pipeline.status === "failed" ||
    pipeline.status === "stopped" ||
    postFixReview?.outcome?.tone === "failed";
  const pendingPrSubmit =
    isReadOnlyPr &&
    pipeline.status === "completed" &&
    !pipeline.prReviewSubmitted &&
    !prMergedOrClosed;
  const externallyClosedWithLocalWork = prMergedOrClosed && threadActionable;

  const urgentAttention =
    pipeline.status === "awaitingGate" ||
    Boolean(waitingRun) ||
    Boolean(postFixReview?.needsAttention);
  const needsYou =
    urgentAttention ||
    (!liveWork &&
      (pipeline.status === "needsDecision" ||
        pendingPrSubmit ||
        readyToOpenPr ||
        ahead ||
        failedOrStopped ||
        externallyClosedWithLocalWork));
  const working = !needsYou && liveWork;
  const isOpenPr =
    !needsYou &&
    !working &&
    Boolean(
      prOpen ||
      (isReadOnlyPr && pipeline.prReviewSubmitted && !prMergedOrClosed) ||
      (isWritablePr && !prMergedOrClosed && !threadApplied && !threadDiscarded),
    );

  const children = [];

  if (isReadOnlyPr) {
    // Collapse the redundant Audit Runs / PR Review & Submit sub-nodes: the pipeline root
    // opens the unified Diff-First PR Review & Submit workspace directly (with an Audit Log
    // tab), while individual audit stage leaves remain expandable underneath when needed.
    const auditLeaves = stages.map((st) => makeStageLeaf(pipeline, st, rootKey, runMap));
    for (const leaf of auditLeaves) {
      leaf.depth = 1;
      children.push(leaf);
    }
  } else {
    // Issue pipeline or writable PR pipeline
    const planStages = stages.filter((s) => s.kind === "plan" || s.kind === "planJudge");
    const implStages = stages.filter((s) => s.kind === "implement");
    const revStages = stages.filter((s) => s.kind === "reviewPropose" || s.kind === "reviewJudge");

    if (planStages.length > 0) {
      const planKey = `${rootKey}:plan`;
      const planLeaves = planStages.map((st) => makeStageLeaf(pipeline, st, planKey, runMap));
      const gateWaiting = pipeline.status === "awaitingGate";
      const planAttention = gateWaiting || planLeaves.some((l) => l.tone === "attention");
      const planLive = planLeaves.some((l) => l.tone === "live");
      const planFailed = planLeaves.some((l) => l.tone === "failed");
      const planDone =
        planStages.some((s) => s.status === "completed") &&
        planStages.every((s) => s.status === "completed" || s.status === "skipped");
      children.push({
        key: planKey,
        parentKey: rootKey,
        kind: "pipeline-plan",
        depth: 1,
        label: gateWaiting ? "Plan Gate" : "Plan",
        sub: "",
        badge: gateWaiting ? "Approve" : planLive ? "Working" : planDone ? "Done" : "",
        tone: planAttention
          ? "attention"
          : planLive
            ? "live"
            : planFailed
              ? "failed"
              : planDone
                ? "done"
                : "idle",
        icon: planAttention
          ? "needs"
          : planLive
            ? "working"
            : planFailed
              ? "failed"
              : planDone
                ? "resolved"
                : "pending",
        children: planLeaves,
        defaultExpanded: planAttention || planLive,
        meta: { pipelineId: pipeline.id },
      });
    }

    // Run / Implement sub-work (plus follow-up turns)
    if (implStages.length > 0 || followUps.length > 0) {
      const runKey = `${rootKey}:run`;
      const implLeaves = implStages.map((st) => makeStageLeaf(pipeline, st, runKey, runMap));
      const followLeaves = followUps.map((turn, idx) => ({
        key: `${rootKey}:turn:${turn.id}`,
        parentKey: runKey,
        kind: "pipeline-turn",
        depth: 2,
        label: `Follow-up ${idx + 1} · ${turn.id}`,
        sub: turn.agent,
        badge: entryStatusWord(turn),
        tone: turn.needsAttention ? "attention" : entryStatusTone(turn),
        icon: turn.needsAttention ? "needs" : entryIconKind(turn),
        children: [],
        defaultExpanded: false,
        meta: { pipelineId: pipeline.id, runId: turn.id },
      }));
      const runLeaves = [...implLeaves, ...followLeaves];
      const runAttention = runLeaves.some((l) => l.tone === "attention");
      const runLive = runLeaves.some((l) => l.tone === "live");
      const runFailed = runLeaves.some((l) => l.tone === "failed");
      const runDone = runLeaves.length > 0 && runLeaves.every((l) => l.tone === "done");
      const primaryRunId = implStages[0]?.runId ?? followUps[0]?.id ?? null;
      const singleImplOnly = implStages.length === 1 && followUps.length === 0;
      children.push({
        key: singleImplOnly ? `pipeline:${pipeline.id}:stage:${implStages[0].index}` : runKey,
        parentKey: rootKey,
        kind: singleImplOnly ? "stage" : "pipeline-run",
        depth: 1,
        label: singleImplOnly ? `Run · ${implStages[0].agent}` : "Run",
        sub: "",
        badge:
          followUps.length > 0
            ? `${runLeaves.length} turns`
            : (primaryRunId ?? (runLive ? "Working" : "")),
        tone: runAttention
          ? "attention"
          : runLive
            ? "live"
            : runFailed
              ? "failed"
              : runDone
                ? "done"
                : "idle",
        icon: runAttention
          ? "needs"
          : runLive
            ? "working"
            : runFailed
              ? "failed"
              : runDone
                ? "resolved"
                : "pending",
        disabled: singleImplOnly && !primaryRunId,
        children: singleImplOnly ? [] : runLeaves,
        defaultExpanded: runAttention || runLive,
        meta: singleImplOnly
          ? { pipelineId: pipeline.id, stageIndex: implStages[0].index, runId: primaryRunId }
          : { pipelineId: pipeline.id, runId: primaryRunId },
      });
    }

    // Review sub-work (for Middle / Hard / Custom pipelines with review stages)
    if (revStages.length > 0) {
      const revKey = `${rootKey}:review`;
      const revLeaves = revStages.map((st) => makeStageLeaf(pipeline, st, revKey, runMap));
      const revAttention = revLeaves.some((l) => l.tone === "attention");
      const revLive = revLeaves.some((l) => l.tone === "live");
      const revFailed = revLeaves.some((l) => l.tone === "failed");
      const revDone =
        revStages.some((s) => s.status === "completed") &&
        revStages.every((s) => s.status === "completed" || s.status === "skipped");
      const findingsCount = pipeline.findings?.length ?? 0;
      const revBadge = revLive
        ? "Reviewing…"
        : revFailed
          ? "Failed"
          : findingsCount > 0
            ? findingsCount === 1
              ? "1 finding"
              : `${findingsCount} findings`
            : revDone
              ? "Clean"
              : "";
      children.push({
        key: revKey,
        parentKey: rootKey,
        kind: "pipeline-review",
        depth: 1,
        label: "Review",
        sub: "",
        badge: revBadge,
        tone: revAttention
          ? "attention"
          : revLive
            ? "live"
            : revFailed
              ? "failed"
              : findingsCount > 0
                ? "attention"
                : revDone
                  ? "done"
                  : "idle",
        icon: revAttention
          ? "needs"
          : revLive
            ? "working"
            : revFailed
              ? "failed"
              : findingsCount > 0
                ? "needs"
                : revDone
                  ? "resolved"
                  : "pending",
        children: revLeaves,
        defaultExpanded: revAttention || revLive,
        meta: { pipelineId: pipeline.id },
      });
    }

    if (postFixReview) {
      children.push(
        buildPeerReviewSubNode(
          rootKey,
          pipeline.id,
          postFixReview,
          revStages.length > 0 ? "Final Review" : "Review",
        ),
      );
    }
  }

  let sub;
  if (pipeline.status === "awaitingGate") sub = `${kindWord} · Plan Gate`;
  else if (waitingRun || postFixReview?.needsAttention) sub = `${kindWord} · Needs you`;
  else if (postFixReview?.live) sub = `${kindWord} · Reviewing…`;
  else if (working) sub = `${kindWord} · Working`;
  else if (pipeline.status === "needsDecision") sub = `${kindWord} · Needs Decision`;
  else if (failedOrStopped) sub = `${kindWord} · ${pipelineStatusLabel(pipeline.status)}`;
  else if (pendingPrSubmit) sub = `${kindWord} · Ready to submit`;
  else if (externallyClosedWithLocalWork) sub = `${kindWord} · PR closed (local commits)`;
  else if (ahead) sub = `${kindWord} · Review & push`;
  else if (readyToOpenPr) sub = `${kindWord} · Open draft PR`;
  else if (prOpen) sub = `${kindWord} · ${prDraft ? "Draft PR" : "Open PR"}`;
  else if (isReadOnlyPr && pipeline.prReviewSubmitted && !prMergedOrClosed) {
    sub = `${kindWord} · Reviewed · Open PR`;
  } else if (threadApplied) sub = `${kindWord} · Applied locally`;
  else if (threadDiscarded) sub = `${kindWord} · Discarded`;
  else if (pr?.state === "merged") sub = `${kindWord} · PR merged`;
  else if (pr?.state === "closed") sub = `${kindWord} · PR closed`;
  else if (!pr && noCommit) sub = `${kindWord} · No changes`;
  else sub = `${kindWord} · Open PR`;

  const tone = urgentAttention
    ? "attention"
    : working
      ? "live"
      : pipeline.status === "failed" || postFixReview?.outcome?.tone === "failed"
        ? "failed"
        : needsYou
          ? "attention"
          : "done";
  const hasReview =
    isReadOnlyPr ||
    Boolean(postFixReview) ||
    stages.some((s) => s.kind === "reviewPropose" || s.kind === "reviewJudge");

  return {
    key: rootKey,
    parentKey: null,
    kind: "pipeline",
    depth: 0,
    label: pipeline.title,
    sub,
    badge: "",
    tone,
    icon: pipeline.kind === "pullRequest" ? "pr" : "issue",
    mark: pipeline.kind === "pullRequest" ? "PR" : "#",
    children,
    defaultExpanded: needsYou || working,
    meta: {
      pipelineId: pipeline.id,
      pipeline,
      needsYou,
      working,
      isOpenPr,
      hasReview,
      pendingPrSubmit,
    },
  };
}
