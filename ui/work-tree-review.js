// The peer review of a thread or a pipeline in the work tree.

import { isLive } from "./run.js";
import { reviewOf, reviewOutcome } from "./run-review.js";
import {
  entryIconKind,
  entryNeedsAttention,
  entryStatusTone,
  isLiveStatus,
  runNumber,
} from "./work-tree-runs.js";

// Summarizes the latest peer-review chain targeting `rootId` from pre-indexed review stages and
// full `knownViews` when loaded.
export function summarizePeerReview(rootId, reviewsByTarget, knownViews) {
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

// Builds the expandable Peer Review sub-node shared by standalone threads and post-fix
// pipeline reviews, using `thread:<threadId>:review` keys that `runs-view.js` renders directly.
export function buildPeerReviewSubNode(parentKey, threadId, review, label) {
  const revKey = `thread:${threadId}:review`;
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
      key: `thread:${threadId}:review-stage:${stage.id}`,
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
      meta: { threadId, runId: stage.id },
    };
  });

  return {
    key: revKey,
    parentKey,
    kind: "thread-review",
    depth: 1,
    label,
    sub: "",
    badge: review.outcome.label,
    tone: revTone,
    icon: review.needsAttention ? "needs" : review.outcome.icon,
    children: stageLeaves,
    defaultExpanded: review.needsAttention || review.live,
    meta: { threadId, review },
  };
}
