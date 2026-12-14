// Pure hierarchical Work Tree model for the left rail and unified Work view.
// Organizes every main work item (Issue pipelines, PR pipelines, Note/Ask threads, and optional
// Open Notes) with nested sub-work nodes (Plan & Gate, Run / Turns / Audit, Peer Review +
// reviewer stages, and PR Review & Submit). Kept free of DOM globals for direct Node testing.

import {
  foldRun,
  isLive,
  openPermission,
  openQuestion,
  statusLine,
  statusWord,
  waitsToSend,
} from "./run.js";
import { isPipelineActive, pipelineStatusLabel } from "./runs-overview.js";
import { reviewOf, reviewOutcome } from "./status.js";

// How many finished items Done lists when the sidebar is shown outside the Work view.
export const DONE_SHOWN = 6;

const MAX_CHAIN_STEPS = 64;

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

function runNumber(id) {
  const n = Number(/^R(\d+)$/.exec(id ?? "")?.[1]);
  return Number.isFinite(n) ? n : 0;
}

function isLiveStatus(status) {
  return (
    status === "starting" || status === "running" || status === "waiting" || status === "cancelling"
  );
}

function summaryTitle(entry) {
  if (entry.title?.trim()) return entry.title.trim();
  const promptLine = entry.prompt?.trim().split("\n")[0]?.trim();
  if (promptLine) return promptLine;
  if (entry.notes?.length) return entry.notes.join(" · ");
  return entry.id;
}

function entryStatusWord(entry) {
  if (entry.entries) return statusWord(entry);
  switch (entry.status) {
    case "starting":
      return "Starting";
    case "running":
      return "Working";
    case "waiting":
      return "Needs you";
    case "cancelling":
      return "Stopping";
    case "ended":
      return entry.endReason && entry.endReason !== "end_turn" ? "Stopped" : "Done";
    case "failed":
      return "Failed";
    default:
      return "Unfinished";
  }
}

function entryStatusTone(entry) {
  if (entry.entries) {
    const tone = statusLine(entry).tone;
    if (tone === "busy") return "live";
    return tone;
  }
  switch (entry.status) {
    case "waiting":
      return "attention";
    case "starting":
    case "running":
    case "cancelling":
      return "live";
    case "failed":
      return "failed";
    case "ended":
      return entry.endReason && entry.endReason !== "end_turn" ? "idle" : "done";
    default:
      return "idle";
  }
}

function entryIconKind(entry) {
  switch (entry.status) {
    case "starting":
      return "starting";
    case "running":
    case "cancelling":
      return "working";
    case "waiting":
      return "needs";
    case "failed":
      return "failed";
    case "ended":
      return entry.endReason && entry.endReason !== "end_turn" ? "stopped" : "resolved";
    default:
      return "stopped";
  }
}

function entryNeedsAttention(entry) {
  if (entry.needsAttention) return true;
  if (entry.status === "waiting") return true;
  if (entry.entries && isLive(entry)) {
    const { items } = foldRun(entry.entries);
    return Boolean(openPermission(items) || openQuestion(items));
  }
  return false;
}

// Memoizes findings/ended extraction for immutable `view.entries` arrays across frames.
const viewSummaryCache = new WeakMap();

function summarizeViewEntries(entries) {
  if (!Array.isArray(entries)) return null;
  let cached = viewSummaryCache.get(entries);
  if (cached) return cached;
  let findingsCount = 0;
  let findingsSeen = false;
  let endReason = null;
  let endedSeen = false;
  let hasProblems = false;
  let stopsHere = false;
  for (const e of entries) {
    if (e.kind === "findings") {
      findingsSeen = true;
      findingsCount += e.findings?.length ?? 0;
      if (e.problem) {
        hasProblems = true;
        if (/stops here/.test(e.problem)) stopsHere = true;
      }
    } else if (e.kind === "ended") {
      endedSeen = true;
      endReason = e.reason ?? null;
    }
  }
  cached = { findingsCount, findingsSeen, endReason, endedSeen, hasProblems, stopsHere };
  viewSummaryCache.set(entries, cached);
  return cached;
}

// Normalizes `runIndex` (from `GET /api/runs`) and `knownViews` (from `runStore`) into one
// unified map of run summaries by id, preferring live/loaded views for fresher status.
function normalizeRuns({ runIndex = [], knownViews = [], liveRuns = [], failure = () => null }) {
  const map = new Map();
  for (const item of runIndex) {
    map.set(item.id, {
      id: item.id,
      agent: item.agent || "",
      title: item.title ?? null,
      notes: item.notes ?? [],
      startedAt: item.startedAt ?? 0,
      status: item.status ?? "unfinished",
      endReason: item.endReason ?? null,
      review: item.review ?? null,
      followUpOf: item.followUpOf ?? null,
      readOnly: Boolean(item.readOnly),
      analysis: Boolean(item.analysis),
      remember: Boolean(item.remember),
      plan: Boolean(item.plan),
      findingsCount: item.findingsCount ?? 0,
      reviewStopped: Boolean(item.reviewStopped),
      hasProblems: Boolean(item.hasProblems),
      needsAttention: Boolean(item.needsAttention),
      problem: item.problem ?? null,
      entries: null,
    });
  }
  const mergeView = (view) => {
    if (!view?.id) return;
    const prev = map.get(view.id);
    const sum = summarizeViewEntries(view.entries);
    const endReason = sum?.endedSeen ? sum.endReason : (prev?.endReason ?? null);
    const reviewStopped = Boolean(sum?.stopsHere) || Boolean(endReason && endReason !== "end_turn");
    map.set(view.id, {
      id: view.id,
      agent: view.agent || prev?.agent || "",
      title:
        view.followUp?.text?.trim().split("\n")[0]?.trim() ||
        view.prompt?.trim().split("\n")[0]?.trim() ||
        prev?.title ||
        null,
      notes: view.notes ?? prev?.notes ?? [],
      startedAt: view.startedAt ?? prev?.startedAt ?? 0,
      status: view.status,
      endReason,
      review: view.review ?? prev?.review ?? null,
      followUpOf: view.followUp?.of ?? prev?.followUpOf ?? null,
      readOnly: Boolean(view.readOnly ?? prev?.readOnly),
      analysis: Boolean(view.analysis ?? prev?.analysis),
      remember: Boolean(view.remember ?? prev?.remember),
      plan: Boolean(view.plan ?? prev?.plan),
      findingsCount: sum?.findingsSeen ? sum.findingsCount : (prev?.findingsCount ?? 0),
      reviewStopped:
        sum?.findingsSeen || sum?.endedSeen ? reviewStopped : Boolean(prev?.reviewStopped),
      hasProblems: sum?.findingsSeen ? sum.hasProblems : Boolean(prev?.hasProblems),
      needsAttention: entryNeedsAttention(view),
      problem: view.problem ?? prev?.problem ?? failure(view.id) ?? null,
      entries: view.entries ?? null,
      prompt: view.prompt,
      followUp: view.followUp,
    });
  };
  for (const view of knownViews) mergeView(view);
  for (const live of liveRuns) mergeView(live);
  return map;
}

// Summarizes the latest peer-review chain targeting `rootId` from pre-indexed review stages and
// full `knownViews` when loaded.
function summarizePeerReview(rootId, reviewsByTarget, knownViews) {
  const rawStages = reviewsByTarget.get(rootId);
  if (!rawStages?.length) return null;
  const stages = [...rawStages].sort((a, b) => runNumber(a.id) - runNumber(b.id));
  const start = stages.findLastIndex((r) => r.review.reviewer === 1);
  if (start < 0) return null;
  const chain = stages.slice(start);
  const fullReview = knownViews.length ? reviewOf(rootId, knownViews) : null;
  if (fullReview && fullReview.stages.length >= chain.length) {
    const outcome = reviewOutcome(fullReview);
    const live = fullReview.stages.some((s) => isLive(s));
    const needsAttention = fullReview.stages.some((s) => entryNeedsAttention(s));
    return {
      stages: chain,
      reviewers: fullReview.reviewers,
      findingsCount: fullReview.findings?.length ?? 0,
      live,
      needsAttention,
      outcome,
    };
  }
  const live = chain.some((s) => isLiveStatus(s.status));
  const needsAttention = chain.some((s) => s.needsAttention);
  const failed = chain.some((s) => s.status === "failed");
  const stopped = chain.some(
    (s) =>
      s.reviewStopped ||
      (!isLiveStatus(s.status) && s.status !== "ended") ||
      (s.endReason && s.endReason !== "end_turn"),
  );
  const findingsCount = chain.reduce((sum, s) => sum + (s.findingsCount ?? 0), 0);
  const hasProblems = chain.some((s) => s.hasProblems);
  let outcome;
  if (live) {
    outcome = { icon: "working", tone: "live", label: "Reviewing…" };
  } else if (failed) {
    outcome = {
      icon: "failed",
      tone: "failed",
      label: findingsCount > 0 ? `${findingsCount} findings · Failed` : "Failed",
    };
  } else if (stopped) {
    outcome = {
      icon: "stopped",
      tone: "attention",
      label: findingsCount > 0 ? `${findingsCount} findings · Stopped` : "Stopped",
    };
  } else if (findingsCount > 0) {
    outcome = {
      icon: "needs",
      tone: "attention",
      label: findingsCount === 1 ? "1 finding" : `${findingsCount} findings`,
    };
  } else if (hasProblems) {
    outcome = { icon: "needs", tone: "attention", label: "Unreadable" };
  } else {
    outcome = { icon: "resolved", tone: "done", label: "Clean" };
  }
  return {
    stages: chain,
    reviewers: chain[0].review.reviewers,
    findingsCount,
    live,
    needsAttention,
    outcome,
  };
}

// Walks `followUpOf` links starting from `startId` via bounded BFS to find all follow-up turns.
function collectFollowUps(startId, childrenByParent) {
  const turns = [];
  const seen = new Set([startId]);
  const queue = [startId];
  while (queue.length > 0 && turns.length < MAX_CHAIN_STEPS) {
    const cursor = queue.shift();
    const nexts = childrenByParent.get(cursor);
    if (!nexts?.length) continue;
    const sorted = [...nexts].sort((a, b) => runNumber(a.id) - runNumber(b.id));
    for (const next of sorted) {
      if (seen.has(next.id) || turns.length >= MAX_CHAIN_STEPS) continue;
      seen.add(next.id);
      turns.push(next);
      queue.push(next.id);
    }
  }
  return turns;
}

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
// - Read-only PR: Audit Runs (stage list) · PR Review & Submit
function buildPipelineNode(pipeline, runMap, childrenByParent) {
  const rootKey = `pipeline:${pipeline.id}`;
  const stages = pipeline.stages ?? [];
  const isReadOnlyPr = pipeline.kind === "pullRequest" && !pipeline.writablePr;
  const kindWord =
    pipeline.kind === "pullRequest" ? `PR #${pipeline.number}` : `Issue #${pipeline.number}`;

  // Detect any waiting permission/question on a stage or follow-up of this pipeline.
  const lastStageWithRun = [...stages].reverse().find((s) => s.runId);
  const tailId = lastStageWithRun?.runId ?? pipeline.id;
  const followUps = collectFollowUps(tailId, childrenByParent);
  const stageRuns = stages.map((s) => (s.runId ? runMap.get(s.runId) : null)).filter(Boolean);
  const allPipeRuns = [...stageRuns, ...followUps];
  const waitingRun = allPipeRuns.find((r) => r.needsAttention) ?? null;
  const liveFollowUp = followUps.find((r) => isLiveStatus(r.status)) ?? null;

  const pendingPrSubmit =
    isReadOnlyPr && pipeline.status === "completed" && !pipeline.prReviewSubmitted;
  const needsYou =
    pipeline.status === "awaitingGate" ||
    (pipeline.status === "needsDecision" && !liveFollowUp) ||
    Boolean(waitingRun) ||
    pendingPrSubmit;
  const working = !needsYou && (isPipelineActive(pipeline) || Boolean(liveFollowUp));

  const children = [];

  if (isReadOnlyPr) {
    // Sub-work 1: Audit Runs (all read-only review stages)
    const auditKey = `${rootKey}:audit`;
    const auditLeaves = stages.map((st) => makeStageLeaf(pipeline, st, auditKey, runMap));
    const doneStages = stages.filter((s) => s.status === "completed").length;
    const auditAttention = auditLeaves.some((l) => l.tone === "attention");
    const auditLive = auditLeaves.some((l) => l.tone === "live");
    const auditFailed = auditLeaves.some((l) => l.tone === "failed");
    const auditDone = stages.length > 0 && doneStages === stages.length;
    children.push({
      key: auditKey,
      parentKey: rootKey,
      kind: "pipeline-audit",
      depth: 1,
      label: "Audit Runs",
      sub: `${doneStages}/${stages.length}`,
      badge: `${doneStages}/${stages.length}`,
      tone: auditAttention
        ? "attention"
        : auditLive
          ? "live"
          : auditFailed
            ? "failed"
            : auditDone
              ? "done"
              : "idle",
      icon: auditAttention
        ? "needs"
        : auditLive
          ? "working"
          : auditFailed
            ? "failed"
            : auditDone
              ? "resolved"
              : "pending",
      children: auditLeaves,
      defaultExpanded: auditAttention || auditLive,
      meta: { pipelineId: pipeline.id },
    });

    // Sub-work 2: PR Review & Submit (inline diff + findings + submit)
    const findingsCount = pipeline.findings?.length ?? 0;
    const prBadge = pipeline.prReviewSubmitted
      ? "Submitted"
      : pendingPrSubmit
        ? findingsCount > 0
          ? `${findingsCount} ${findingsCount === 1 ? "finding" : "findings"}`
          : "Ready"
        : findingsCount > 0
          ? `${findingsCount}`
          : "";
    children.push({
      key: `${rootKey}:pr-review`,
      parentKey: rootKey,
      kind: "pr-review",
      depth: 1,
      label: "PR Review & Submit",
      sub: pipeline.prReviewSubmitted ? "Submitted" : "Diff & findings",
      badge: prBadge,
      tone: pendingPrSubmit ? "attention" : pipeline.prReviewSubmitted ? "done" : "idle",
      icon: pendingPrSubmit ? "needs" : pipeline.prReviewSubmitted ? "resolved" : "pending",
      children: [],
      defaultExpanded: false,
      meta: { pipelineId: pipeline.id },
    });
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
      const planDone = planStages.every((s) => s.status === "completed");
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
      const revDone = revStages.every((s) => s.status === "completed");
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
  }

  let sub;
  if (pipeline.status === "awaitingGate") sub = `${kindWord} · Plan Gate`;
  else if (pipeline.status === "needsDecision" && !liveFollowUp) {
    sub = `${kindWord} · Needs Decision`;
  } else if (waitingRun) sub = `${kindWord} · Needs you`;
  else if (pendingPrSubmit) sub = `${kindWord} · Ready to submit`;
  else if (working) sub = `${kindWord} · Working`;
  else sub = `${kindWord} · ${pipelineStatusLabel(pipeline.status)}`;

  const tone = needsYou ? "attention" : working ? "live" : "done";
  const hasReview =
    isReadOnlyPr || stages.some((s) => s.kind === "reviewPropose" || s.kind === "reviewJudge");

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
      hasReview,
      pendingPrSubmit,
    },
  };
}

// Builds a root tree node for a standalone Note/Ask thread, attaching Run (with follow-ups)
// and Peer Review (with reviewer stages) as sub-work whenever present.
function buildThreadNode(root, reviewsByTarget, childrenByParent, knownViews) {
  const rootKey = `thread:${root.id}`;
  if (root.problem && !root.agent) {
    return {
      key: rootKey,
      parentKey: null,
      kind: "thread",
      depth: 0,
      label: root.id,
      sub: "Could not be read",
      badge: "",
      tone: "done",
      icon: "stopped",
      mark: "R",
      children: [],
      defaultExpanded: false,
      meta: {
        threadId: root.id,
        root,
        latest: root,
        review: null,
        needsYou: false,
        working: false,
        hasReview: false,
        problem: root.problem,
      },
    };
  }

  const followUps = collectFollowUps(root.id, childrenByParent);
  const turns = [root, ...followUps];
  const latest = turns.at(-1) ?? root;
  const review = summarizePeerReview(root.id, reviewsByTarget, knownViews);

  const turnAttention = turns.some((t) => t.needsAttention);
  const turnLive = turns.some((t) => isLiveStatus(t.status));
  const needsYou = turnAttention || Boolean(review?.needsAttention);
  const working = !needsYou && (turnLive || Boolean(review?.live));

  const title = summaryTitle(root);
  const hasSubWork = turns.length > 1 || Boolean(review);
  const children = [];

  if (hasSubWork) {
    // Sub-work 1: Run (single leaf if 1 turn, expandable parent if follow-ups exist)
    if (turns.length === 1) {
      children.push({
        key: `${rootKey}:turn:${root.id}`,
        parentKey: rootKey,
        kind: "turn",
        depth: 1,
        label: `Run · ${root.agent || root.id}`,
        sub: "",
        badge: root.id,
        tone: root.needsAttention ? "attention" : entryStatusTone(root),
        icon: root.needsAttention ? "needs" : entryIconKind(root),
        children: [],
        defaultExpanded: false,
        meta: { threadId: root.id, runId: root.id },
      });
    } else {
      const runKey = `${rootKey}:run`;
      const turnLeaves = turns.map((turn, idx) => ({
        key: `${rootKey}:turn:${turn.id}`,
        parentKey: runKey,
        kind: "turn",
        depth: 2,
        label: idx === 0 ? `Turn 1 · ${turn.id}` : `Follow-up ${idx} · ${turn.id}`,
        sub: turn.agent,
        badge: entryStatusWord(turn),
        tone: turn.needsAttention ? "attention" : entryStatusTone(turn),
        icon: turn.needsAttention ? "needs" : entryIconKind(turn),
        children: [],
        defaultExpanded: false,
        meta: { threadId: root.id, runId: turn.id },
      }));
      children.push({
        key: runKey,
        parentKey: rootKey,
        kind: "thread-run",
        depth: 1,
        label: "Run",
        sub: "",
        badge: `${turns.length} turns`,
        tone: turnAttention ? "attention" : turnLive ? "live" : entryStatusTone(latest),
        icon: turnAttention ? "needs" : turnLive ? "working" : entryIconKind(latest),
        children: turnLeaves,
        defaultExpanded: turnAttention || turnLive,
        meta: { threadId: root.id, runId: latest.id },
      });
    }

    // Sub-work 2: Peer Review (expandable into reviewer stages)
    if (review) {
      const revKey = `${rootKey}:review`;
      const revTone = review.needsAttention
        ? "attention"
        : review.live
          ? "live"
          : review.outcome.tone === "busy"
            ? "live"
            : review.outcome.tone;
      const stageLeaves = review.stages.map((stage) => {
        const judges = review.reviewers > 1 && stage.review?.reviewer === review.reviewers;
        const role = judges ? "judges" : "proposes";
        return {
          key: `${rootKey}:review-stage:${stage.id}`,
          parentKey: revKey,
          kind: "review-stage",
          depth: 2,
          label: `${stage.review?.reviewer ?? ""}. ${stage.agent || "Reviewer"} · ${role}`,
          sub: stage.id,
          badge: stage.id,
          tone: stage.needsAttention ? "attention" : entryStatusTone(stage),
          icon: stage.needsAttention ? "needs" : entryIconKind(stage),
          children: [],
          defaultExpanded: false,
          meta: { threadId: root.id, runId: stage.id },
        };
      });
      children.push({
        key: revKey,
        parentKey: rootKey,
        kind: "thread-review",
        depth: 1,
        label: "Review",
        sub: "",
        badge: review.outcome.label,
        tone: revTone,
        icon: review.needsAttention ? "needs" : review.outcome.icon,
        children: stageLeaves,
        defaultExpanded: review.needsAttention || review.live,
        meta: { threadId: root.id, review },
      });
    }
  }

  const statusText = review?.live
    ? "Reviewing…"
    : review && !turnLive && review.findingsCount > 0
      ? `${review.findingsCount === 1 ? "1 finding" : `${review.findingsCount} findings`}`
      : entryStatusWord(latest);
  const sub = `${root.agent} · ${statusText}`;
  const initial = Array.from(title)[0] ?? "R";

  return {
    key: rootKey,
    parentKey: null,
    kind: "thread",
    depth: 0,
    label: title,
    sub,
    badge: "",
    tone: needsYou ? "attention" : working ? "live" : "done",
    icon: entryIconKind(latest),
    mark: initial,
    children,
    defaultExpanded: needsYou || working,
    meta: {
      threadId: root.id,
      root,
      latest,
      turns,
      review,
      needsYou,
      working,
      hasReview: Boolean(review),
    },
  };
}

function matchesFilterAndQuery(node, filter, needle) {
  if (filter === "pipelines" && node.kind !== "pipeline") return false;
  if (filter === "live" && !node.meta.working) return false;
  if (filter === "attention" && !node.meta.needsYou) return false;
  if (filter === "reviews" && !node.meta.hasReview) return false;
  if (filter === "completed" && (node.meta.working || node.meta.needsYou)) return false;
  if (!needle) return true;

  const parts = [node.label, node.sub];
  if (node.kind === "pipeline") {
    const p = node.meta.pipeline;
    parts.push(
      p.id,
      p.lane,
      p.kind,
      `#${p.number}`,
      p.status,
      ...(p.stages ?? []).map((s) => `${s.label} ${s.agent} ${s.model ?? ""} ${s.runId ?? ""}`),
    );
  } else if (node.kind === "thread") {
    const { root, latest, review } = node.meta;
    parts.push(
      root.id,
      latest?.id,
      root.agent,
      ...(root.notes ?? []),
      ...(review?.stages ?? []).map((s) => `${s.id} ${s.agent}`),
      node.meta.problem ?? "",
    );
  }
  return parts.filter(Boolean).join(" ").toLowerCase().includes(needle);
}

/**
 * Builds the full hierarchical Work Tree for the left rail and Work view.
 * Returns `{ openNotes, needsYou, working, done, doneCount, counts, allRoots }`.
 */
export function buildWorkTree({
  pipelines = [],
  runIndex = [],
  knownViews = [],
  liveRuns = [],
  notes = [],
  failure = () => null,
  filter = "all",
  query = "",
  everything = false,
}) {
  const runMap = normalizeRuns({ runIndex, knownViews, liveRuns, failure });

  // Index follow-ups and peer-review stages once in O(N).
  const childrenByParent = new Map();
  const reviewsByTarget = new Map();
  for (const run of runMap.values()) {
    if (run.followUpOf) {
      const list = childrenByParent.get(run.followUpOf) ?? [];
      list.push(run);
      childrenByParent.set(run.followUpOf, list);
    }
    if (run.review?.of) {
      const list = reviewsByTarget.get(run.review.of) ?? [];
      list.push(run);
      reviewsByTarget.set(run.review.of, list);
    }
  }

  // Run ids owned by pipelines are nested under their pipeline root, never duplicated as
  // standalone threads.
  const pipelineOwnedIds = new Set();
  const pipelineNodes = pipelines.map((p) => {
    pipelineOwnedIds.add(p.id);
    for (const st of p.stages ?? []) if (st.runId) pipelineOwnedIds.add(st.runId);
    for (const hid of p.historyRunIds ?? []) pipelineOwnedIds.add(hid);
    const node = buildPipelineNode(p, runMap, childrenByParent);
    return node;
  });

  // Collect standalone root threads (excluding review stages, follow-ups, analysis, remember,
  // planning turns, and pipeline-owned roots).
  const rootRuns = [...runMap.values()]
    .filter(
      (r) =>
        !r.review &&
        !r.followUpOf &&
        !r.analysis &&
        !r.remember &&
        !r.plan &&
        !pipelineOwnedIds.has(r.id),
    )
    .sort((a, b) => runNumber(b.id) - runNumber(a.id));

  const threadNodes = rootRuns.map((root) =>
    buildThreadNode(root, reviewsByTarget, childrenByParent, knownViews),
  );

  const allRoots = [...pipelineNodes, ...threadNodes];

  // Filter counts computed over unfiltered roots (excluding background plan/analysis/remember
  // runs and avoiding double-counting running pipelines whose active run is in `workLiveRuns`).
  const workLiveRuns = liveRuns.filter((r) => !r.plan && !r.analysis && !r.remember);
  const liveRunIds = new Set(workLiveRuns.map((r) => r.id));
  const extraRunningPipelines = pipelines.filter(
    (p) =>
      p.status === "running" &&
      !liveRunIds.has(p.id) &&
      !(p.stages ?? []).some((s) => s.runId && liveRunIds.has(s.runId)),
  ).length;
  const counts = {
    all: allRoots.length,
    live: workLiveRuns.length + extraRunningPipelines,
    attention: allRoots.filter((n) => n.meta.needsYou).length,
    pipelines: pipelineNodes.length,
    reviews: allRoots.filter((n) => n.meta.hasReview).length,
    completed: allRoots.filter((n) => !n.meta.working && !n.meta.needsYou).length,
  };

  const needle = query.trim().toLowerCase();
  const filteredRoots = allRoots.filter((n) => matchesFilterAndQuery(n, filter, needle));

  const needsYou = [];
  const working = [];
  const done = [];
  for (const node of filteredRoots) {
    if (node.meta.needsYou) needsYou.push(node);
    else if (node.meta.working) working.push(node);
    else done.push(node);
  }

  needsYou.sort(
    (a, b) =>
      runNumber(b.meta.pipelineId ?? b.meta.threadId) -
      runNumber(a.meta.pipelineId ?? a.meta.threadId),
  );
  working.sort(
    (a, b) =>
      runNumber(b.meta.pipelineId ?? b.meta.threadId) -
      runNumber(a.meta.pipelineId ?? a.meta.threadId),
  );
  done.sort(
    (a, b) =>
      runNumber(b.meta.pipelineId ?? b.meta.threadId) -
      runNumber(a.meta.pipelineId ?? a.meta.threadId),
  );

  const shownDone = everything ? done : done.slice(0, DONE_SHOWN);

  // Compact Open Notes entry at the top of the tree when unsent margin notes exist.
  const openNotesList = notes.filter(waitsToSend);
  const openNotes =
    openNotesList.length > 0 && (filter === "all" || filter === "attention") && !needle
      ? {
          key: "open-notes",
          parentKey: null,
          kind: "open-notes",
          depth: 0,
          label: "Open Notes",
          sub: `${openNotesList.length} ready to send`,
          badge: String(openNotesList.length),
          tone: "idle",
          icon: "open",
          mark: "¶",
          children: [],
          defaultExpanded: false,
          meta: { count: openNotesList.length },
        }
      : null;

  return {
    openNotes,
    needsYou,
    working,
    done: shownDone,
    doneCount: done.length,
    counts,
    allRoots,
  };
}

// Finds a node anywhere in `roots` (including `openNotes`) by its `key`.
export function findTreeNode(tree, key) {
  if (!key || !tree) return null;
  if (tree.openNotes?.key === key) return tree.openNotes;
  const search = (nodes) => {
    for (const node of nodes) {
      if (node.key === key) return node;
      if (node.children?.length) {
        const hit = search(node.children);
        if (hit) return hit;
      }
    }
    return null;
  };
  return search(
    tree.allRoots ?? [...(tree.needsYou ?? []), ...(tree.working ?? []), ...(tree.done ?? [])],
  );
}

// Returns the breadcrumb path `[root, ..., node]` from the top-level item down to `key`.
export function ancestorsOf(tree, key) {
  if (!key || !tree) return [];
  if (tree.openNotes?.key === key) return [tree.openNotes];
  const walk = (nodes, trail) => {
    for (const node of nodes) {
      const next = [...trail, node];
      if (node.key === key) return next;
      if (node.children?.length) {
        const hit = walk(node.children, next);
        if (hit) return hit;
      }
    }
    return null;
  };
  return walk(tree.allRoots ?? [], []) ?? [];
}

/**
 * Whether `node` is currently expanded given user overrides `expandedMap` (`Map<key, boolean>`)
 * and `forcedOpen` (set of ancestor keys of the selected node).
 */
export function isNodeExpanded(node, expandedMap, forcedOpen) {
  if (!node.children?.length) return false;
  if (forcedOpen?.has(node.key)) return true;
  if (expandedMap?.has(node.key)) return Boolean(expandedMap.get(node.key));
  return Boolean(node.defaultExpanded);
}

/**
 * Flattens visible nodes in display order for rendering and keyboard navigation.
 */
export function flattenVisibleTree(tree, expandedMap = new Map(), selectedKey = null) {
  const forcedOpen = new Set();
  if (selectedKey) {
    const trail = ancestorsOf(tree, selectedKey);
    // Ancestors of the selected node stay open so the selected sub-node is never hidden.
    for (let i = 0; i < trail.length - 1; i += 1) {
      forcedOpen.add(trail[i].key);
    }
  }
  const out = [];
  const visit = (node) => {
    const expanded = isNodeExpanded(node, expandedMap, forcedOpen);
    out.push({ node, expanded, hasChildren: Boolean(node.children?.length) });
    if (expanded) {
      for (const child of node.children) visit(child);
    }
  };
  if (tree.openNotes) visit(tree.openNotes);
  for (const node of tree.needsYou) visit(node);
  for (const node of tree.working) visit(node);
  for (const node of tree.done) visit(node);
  return out;
}

/**
 * Pure keyboard handler for macOS-style tree navigation (`ArrowDown`, `ArrowUp`, `ArrowRight`,
 * `ArrowLeft`). Returns `{ selectKey?, toggleKey?, expand?: boolean } | null`.
 */
export function stepTreeKey(visible, currentKey, key) {
  if (!visible.length) return null;
  const idx = visible.findIndex((entry) => entry.node.key === currentKey);
  if (key === "ArrowDown") {
    for (let i = idx < 0 ? 0 : idx + 1; i < visible.length; i += 1) {
      if (!visible[i].node.disabled) return { selectKey: visible[i].node.key };
    }
    return null;
  }
  if (key === "ArrowUp") {
    for (let i = idx < 0 ? visible.length - 1 : idx - 1; i >= 0; i -= 1) {
      if (!visible[i].node.disabled) return { selectKey: visible[i].node.key };
    }
    return null;
  }
  if (idx < 0) return null;
  const current = visible[idx];
  if (key === "ArrowRight") {
    if (current.hasChildren && !current.expanded) {
      return { toggleKey: current.node.key, expand: true };
    }
    if (current.hasChildren && current.expanded) {
      for (let i = idx + 1; i < visible.length; i += 1) {
        if (visible[i].node.depth <= current.node.depth) break;
        if (!visible[i].node.disabled) return { selectKey: visible[i].node.key };
      }
    }
    return null;
  }
  if (key === "ArrowLeft") {
    if (current.hasChildren && current.expanded) {
      return { toggleKey: current.node.key, expand: false };
    }
    if (current.node.parentKey) {
      return { selectKey: current.node.parentKey };
    }
    return null;
  }
  return null;
}

// Compact rail-foot summary shown in Code mode: what needs the engineer and what is under way.
export function workSummary(tree) {
  const parts = [];
  if (tree.needsYou.length) {
    parts.push(`${tree.needsYou.length} need${tree.needsYou.length === 1 ? "s" : ""} you`);
  }
  if (tree.working.length) parts.push(`${tree.working.length} working`);
  return parts.join(" · ");
}

// Unified rail badge state for the Work button (`⌘3`).
export function workBadgeState({ pipelines = [], liveRuns = [], notes = [] }) {
  const workLiveRuns = liveRuns.filter((r) => !r.plan && !r.analysis && !r.remember);
  const liveRunIds = new Set(workLiveRuns.map((r) => r.id));
  const extraRunningPipelines = pipelines.filter(
    (p) =>
      p.status === "running" &&
      !liveRunIds.has(p.id) &&
      !(p.stages ?? []).some((s) => s.runId && liveRunIds.has(s.runId)),
  ).length;
  const awaitingGate = pipelines.filter(
    (p) =>
      p.status === "awaitingGate" ||
      (p.status === "needsDecision" &&
        !workLiveRuns.some(
          (r) =>
            r.thread === p.id ||
            r.id === p.id ||
            r.followUp?.of === p.id ||
            (p.stages ?? []).some((s) => s.runId && r.followUp?.of === s.runId),
        )),
  ).length;
  const pendingPrs = pipelines.filter(
    (p) =>
      p.kind === "pullRequest" && !p.writablePr && p.status === "completed" && !p.prReviewSubmitted,
  ).length;
  let waitingRuns = 0;
  for (const run of workLiveRuns) {
    if (entryNeedsAttention(run)) waitingRuns += 1;
  }
  const openNotesCount = notes.filter(waitsToSend).length;
  return {
    liveCount: workLiveRuns.length + extraRunningPipelines,
    attentionCount: awaitingGate + pendingPrs + waitingRuns,
    openNotesCount,
  };
}
