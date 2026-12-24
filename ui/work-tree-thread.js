// A thread in the work tree: notes sent, or a question asked, with the turns after it.

import { buildPeerReviewSubNode, summarizePeerReview } from "./work-tree-review.js";
import {
  collectFollowUps,
  entryIconKind,
  entryStatusTone,
  entryStatusWord,
  isLiveStatus,
  summaryTitle,
} from "./work-tree-runs.js";

const ENDED_AS = { applied: "Applied", discarded: "Discarded" };

// Builds a root tree node for a standalone Note/Ask thread, attaching Run (with follow-ups)
// and Peer Review (with reviewer stages) as sub-work whenever present.
export function buildThreadNode(root, reviewsByTarget, childrenByParent, knownViews, threadOf) {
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
      tone: "failed",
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

  // Skip eager `api/thread` fetches for read-only asks (they never hold worktrees or PRs).
  const thread = !root.readOnly && threadOf ? threadOf(root.id) : null;
  const pr = thread?.pullRequest ?? null;
  const prOpen = pr?.state === "open";
  const prDraft = pr ? pr.isDraft !== false : false;
  const ahead = Boolean(prOpen && pr?.lastPushed && thread?.tip && pr.lastPushed !== thread.tip);
  const unappliedLocalEdits = Boolean(
    !pr &&
    thread &&
    (thread.state === "open" || thread.state === "evicted") &&
    thread.mode !== "read" &&
    thread.tip &&
    thread.tip !== thread.fork,
  );

  const turnAttention = turns.some((t) => t.needsAttention);
  const turnLive = turns.some((t) => isLiveStatus(t.status));
  const liveWork = turnLive || Boolean(review?.live);
  const urgentAttention = turnAttention || Boolean(review?.needsAttention);
  const needsYou = urgentAttention || (!liveWork && (ahead || unappliedLocalEdits));
  const working = !needsYou && liveWork;
  const isOpenPr = !needsYou && !working && prOpen;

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
      children.push(buildPeerReviewSubNode(rootKey, root.id, review, "Review"));
    }
  }

  // What became of a finished thread's changes says more than how its last run ended, unless
  // that failed. The pull request first: merging one ends its thread as discarded.
  const lastFailed = latest.status === "failed" || Boolean(latest.problem);
  const became =
    turnLive || lastFailed
      ? null
      : pr?.state === "merged"
        ? "PR merged"
        : pr?.state === "closed"
          ? "PR closed"
          : ENDED_AS[thread?.state];
  const statusText = review?.live
    ? "Reviewing…"
    : ahead
      ? "Review & push"
      : unappliedLocalEdits
        ? "Ready to apply"
        : prOpen
          ? prDraft
            ? "Draft PR"
            : "Open PR"
          : review && !turnLive && review.findingsCount > 0
            ? `${review.findingsCount === 1 ? "1 finding" : `${review.findingsCount} findings`}`
            : (became ?? entryStatusWord(latest));
  const sub = `${root.agent} · ${statusText}`;

  // The first letter or digit: a title may begin with the mark of inline code.
  // One glyph: a letter that is two in capitals (ß) gives its first.
  const initial = [...(title.match(/[\p{L}\p{N}]/u)?.[0].toUpperCase() ?? "R")][0];

  const isFailed = latest.status === "failed" || Boolean(latest.problem);

  return {
    key: rootKey,
    parentKey: null,
    kind: "thread",
    depth: 0,
    label: title,
    sub,
    badge: "",
    tone: urgentAttention
      ? "attention"
      : working
        ? "live"
        : isFailed
          ? "failed"
          : needsYou
            ? "attention"
            : "done",
    icon: needsYou ? "needs" : working ? "working" : entryIconKind(latest),
    mark: initial,
    // A letter of its title, not the name of an icon: "R" is both.
    markIsLetter: true,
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
      isOpenPr,
      hasReview: Boolean(review),
    },
  };
}
