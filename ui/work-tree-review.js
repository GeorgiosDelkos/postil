// The peer review of a thread or a pipeline in the work tree.

import { countText } from "./dom.js";
import { isLive } from "./run.js";
import { reviewOf, reviewOutcome, WAITS_FOR_YOU } from "./run-review.js";
import { treeNode } from "./work-tree-node.js";
import { runMark, waitsForYou } from "./work-tree-runs.js";

// The latest peer review of `id`, a thread or a pipeline, or null: its `stages`, how many
// `reviewers` it has, its findings, and how it stands. `runs` are the runs of the tree
// (work-tree.js, `buildWorkTree`).
export function peerReviewOf(id, runs) {
  const reviews = runs.reviews.get(id) ?? [];
  const start = reviews.findLastIndex((run) => run.review.reviewer === 1);
  if (start < 0) return null;

  const stages = reviews.slice(start);
  // The views read say it all, once every stage's is.
  const read = reviewOf(id, runs.knownViews);
  const whole = read !== null && read.stages.length >= stages.length;
  const { reviewers } = whole ? read : stages[0].review;
  const findingsCount = whole
    ? read.findings.length
    : stages.reduce((sum, stage) => sum + stage.findingsCount, 0);

  return {
    stages,
    reviewers,
    findingsCount,
    live: (whole ? read.stages : stages).some(isLive),
    needsAttention: whole
      ? read.stages.some(waitsForYou)
      : stages.some((stage) => stage.needsAttention),
    outcome: whole ? reviewOutcome(read) : outcomeOf(stages, findingsCount),
  };
}

// How a review stands by the summaries of its stages alone; run-review.js, `reviewOutcome`,
// says it from their logs.
function outcomeOf(stages, findingsCount) {
  const found = (word) =>
    findingsCount > 0 ? `${countText(findingsCount, "finding")} · ${word}` : word;
  if (stages.some(waitsForYou)) return WAITS_FOR_YOU;
  if (stages.some(isLive)) return { icon: "working", tone: "live", label: "Reviewing…" };

  if (stages.some((stage) => stage.status === "failed")) {
    return { icon: "failed", tone: "failed", label: found("Failed") };
  }

  const stopped = stages.some(
    (stage) =>
      stage.reviewStopped ||
      stage.status !== "ended" ||
      (stage.endReason && stage.endReason !== "end_turn"),
  );
  if (stopped) return { icon: "stopped", tone: "attention", label: found("Stopped") };

  if (findingsCount > 0) {
    return { icon: "needs", tone: "attention", label: countText(findingsCount, "finding") };
  }

  if (stages.some((stage) => stage.hasProblems)) {
    return { icon: "needs", tone: "attention", label: "Unreadable" };
  }

  return { icon: "resolved", tone: "done", label: "Clean" };
}

// The node of `review` (`peerReviewOf`) under node `parentKey`, with a leaf for each reviewer.
// Its keys name thread or pipeline `threadId`, as runs-view.js reads them.
export function peerReviewNode(parentKey, threadId, review, label) {
  const key = `thread:${threadId}:review`;
  const { outcome } = review;
  let { tone } = outcome;
  if (review.needsAttention) tone = "attention";
  else if (review.live || tone === "busy") tone = "live";

  return treeNode({
    key,
    parentKey,
    kind: "thread-review",
    depth: 1,
    label,
    badge: outcome.label,
    tone,
    icon: review.needsAttention ? "needs" : outcome.icon,
    children: review.stages.map((stage) => reviewerLeaf(key, threadId, stage, review.reviewers)),
    defaultExpanded: review.needsAttention || review.live,
    meta: { threadId, review },
  });
}

function reviewerLeaf(parentKey, threadId, stage, reviewers) {
  const { reviewer } = stage.review;
  const role = reviewers > 1 && reviewer === reviewers ? "judges" : "proposes";

  return treeNode({
    key: `thread:${threadId}:review-stage:${stage.id}`,
    parentKey,
    kind: "review-stage",
    depth: 2,
    label: `${reviewer ?? ""}. ${stage.agent || "Reviewer"} · ${role}`,
    sub: stage.id,
    badge: stage.id,
    ...runMark(stage),
    meta: { threadId, runId: stage.id },
  });
}
