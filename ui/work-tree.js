// Pure hierarchical Work Tree model for the left rail and unified Work view.
// Organizes every main work item (Issue pipelines, PR pipelines, Note/Ask threads, and optional
// Open Notes) with nested sub-work nodes (Plan & Gate, Run / Turns / Audit, Peer Review +
// reviewer stages, and PR Review & Submit). Kept free of DOM globals for direct Node testing.

import { waitsToSend } from "./run.js";
import { buildPipelineNode, pipelineTailId } from "./work-tree-pipeline.js";
import { entryNeedsAttention, normalizeRuns, runNumber } from "./work-tree-runs.js";
import { buildThreadNode } from "./work-tree-thread.js";

// How many finished items Done lists when the sidebar is shown outside the Work view.
const DONE_SHOWN = 6;

function matchesFilterAndQuery(node, filter, needle) {
  if (filter === "pipelines" && node.kind !== "pipeline") return false;
  if (filter === "live" && !node.meta.working) return false;
  if (filter === "attention" && !node.meta.needsYou) return false;
  if (filter === "reviews" && !node.meta.hasReview) return false;
  if (filter === "failed" && node.tone !== "failed") return false;
  if (filter === "openPrs" && !node.meta.isOpenPr) return false;

  if (
    filter === "completed" &&
    (node.meta.working || node.meta.needsYou || node.tone === "failed")
  ) {
    return false;
  }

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
  threadOf = null,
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
    const node = buildPipelineNode(
      p,
      runMap,
      childrenByParent,
      reviewsByTarget,
      knownViews,
      threadOf,
    );

    return node;
  });

  // A pull request reviewed again has a review pipeline for each time: only the newest
  // stands as the open pull request, the earlier ones are behind it, among what is done.
  const newestReview = new Map();
  const readOnlyReview = (p) => p.kind === "pullRequest" && !p.writablePr;
  for (const p of pipelines.filter(readOnlyReview)) {
    const newest = newestReview.get(p.number);
    if (!newest || (p.createdAt ?? 0) > (newest.createdAt ?? 0)) newestReview.set(p.number, p);
  }

  for (const node of pipelineNodes) {
    const p = node.meta.pipeline;
    if (!readOnlyReview(p) || newestReview.get(p.number) === p) continue;
    if (!node.meta.isOpenPr) continue;

    node.meta.isOpenPr = false;
    node.sub = `PR #${p.number} · Earlier review`;
  }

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
    buildThreadNode(root, reviewsByTarget, childrenByParent, knownViews, threadOf),
  );

  const allRoots = [...pipelineNodes, ...threadNodes];

  const counts = {
    all: allRoots.length,
    live: allRoots.filter((n) => n.meta.working).length,
    attention: allRoots.filter((n) => n.meta.needsYou).length,
    pipelines: pipelineNodes.length,
    openPrs: allRoots.filter((n) => n.meta.isOpenPr).length,
    reviews: allRoots.filter((n) => n.meta.hasReview).length,
    failed: allRoots.filter((n) => n.tone === "failed").length,
    completed: allRoots.filter((n) => !n.meta.working && !n.meta.needsYou && n.tone !== "failed")
      .length,
  };

  const needle = query.trim().toLowerCase();
  const filteredRoots = allRoots.filter((n) => matchesFilterAndQuery(n, filter, needle));

  const needsYou = [];
  const working = [];
  const openPrs = [];
  const done = [];
  for (const node of filteredRoots) {
    if (node.meta.needsYou) needsYou.push(node);
    else if (node.meta.working) working.push(node);
    else if (node.meta.isOpenPr) openPrs.push(node);
    else done.push(node);
  }

  const byNewest = (a, b) =>
    runNumber(b.meta.pipelineId ?? b.meta.threadId) -
    runNumber(a.meta.pipelineId ?? a.meta.threadId);
  needsYou.sort(byNewest);
  working.sort(byNewest);
  openPrs.sort(byNewest);
  done.sort(byNewest);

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
    openPrs,
    openPrsCount: openPrs.length,
    done: shownDone,
    doneCount: done.length,
    counts,
    allRoots,
  };
}

// Unified rail badge state for the Hub activity dot (`⌘1`).
export function workBadgeState({
  pipelines = [],
  liveRuns = [],
  notes = [],
  liveThread = () => null,
}) {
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
            liveThread(r.id) === p.id ||
            r.thread === p.id ||
            r.id === p.id ||
            r.followUp?.of === p.id ||
            r.followUp?.of === pipelineTailId(p) ||
            (p.historyRunIds ?? []).includes(r.followUp?.of) ||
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
