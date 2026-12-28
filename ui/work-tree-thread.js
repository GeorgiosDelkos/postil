// A thread in the work tree: notes sent, or a question asked, with the turns after it.

import { countText } from "./dom.js";
import { isLive } from "./run.js";
import { pullRequestOf, treeNode } from "./work-tree-node.js";
import { peerReviewNode, peerReviewOf } from "./work-tree-review.js";
import { followUpsOf, runMark, runWord } from "./work-tree-runs.js";

// What a thread that ended says, by its state.
const ENDED_AS = { applied: "Applied", discarded: "Discarded" };

// The root node of the thread that starts with run `root`: a leaf, or with its turns and its
// peer review under it once there is more than the one run. `runs` are the runs of the tree
// (work-tree.js, `buildWorkTree`).
export function threadNode(root, runs) {
  const key = `thread:${root.id}`;
  if (root.problem && !root.agent) {
    return treeNode({
      key,
      kind: "thread",
      depth: 0,
      label: root.id,
      sub: "Could not be read",
      tone: "failed",
      icon: "stopped",
      mark: "R",
      meta: { threadId: root.id, review: null, needsYou: false, working: false },
    });
  }

  const turns = [root, ...followUpsOf(root.id, runs.followUps)];
  const review = peerReviewOf(root.id, runs);
  const label = titleOf(root);
  const { says, mark, needsYou, working, isOpenPr } = howItStands(turns, review, runs);
  const children = [];
  if (turns.length > 1) children.push(turnsNode(key, turns));
  else if (review) children.push(onlyTurnLeaf(key, root));
  if (review) children.push(peerReviewNode(key, root.id, review, "Review"));

  return treeNode({
    key,
    kind: "thread",
    depth: 0,
    label,
    sub: `${root.agent} · ${says}`,
    ...mark,
    mark: initialOf(label),
    // A letter of its title, not the name of an icon: "R" is both.
    markIsLetter: true,
    children,
    defaultExpanded: needsYou || working,
    meta: { threadId: root.id, turns, review, needsYou, working, isOpenPr },
  });
}

function titleOf(run) {
  return run.title?.trim() || run.notes.join(" · ") || run.id;
}

// The first letter or digit of `title`, which may begin with the mark of inline code. One glyph:
// a letter that is two in capitals (ß) gives its first.
function initialOf(title) {
  return [...(title.match(/[\p{L}\p{N}]/u)?.[0].toUpperCase() ?? "R")][0];
}

// What a thread says (`says`), its tone and icon (`mark`), and whether it needs the engineer,
// works, or is an open pull request; none of the three when it is done.
function howItStands(turns, review, runs) {
  const [root] = turns;
  const latest = turns.at(-1);
  // Not asked for a run that only reads: it never holds a worktree or a pull request.
  const thread = root.readOnly ? null : (runs.threadOf?.(root.id) ?? null);
  const pr = pullRequestOf(thread);
  const toApply =
    !pr.state &&
    (thread?.state === "open" || thread?.state === "evicted") &&
    thread.mode !== "read" &&
    Boolean(thread.tip) &&
    thread.tip !== thread.fork;

  const turnLive = turns.some(isLive);
  const live = turnLive || Boolean(review?.live);
  const urgent = turns.some((turn) => turn.needsAttention) || Boolean(review?.needsAttention);
  const needsYou = urgent || (!live && (pr.ahead || toApply));
  const working = !needsYou && live;
  const failed = latest.status === "failed" || Boolean(latest.problem);

  let tone = needsYou ? "attention" : "done";
  if (urgent) tone = "attention";
  else if (working) tone = "live";
  else if (failed) tone = "failed";

  let { icon } = runMark(latest);
  if (needsYou) icon = "needs";
  else if (working) icon = "working";

  let says;
  if (review?.live) says = review.outcome.label;
  else if (pr.ahead) says = "Review & push";
  else if (toApply) says = "Ready to apply";
  else if (pr.state === "open") says = pr.word;
  else if (turnLive) says = runWord(latest);
  else if (review?.findingsCount > 0) says = countText(review.findingsCount, "finding");
  // What became of a finished thread's changes says more than how its last run ended, unless
  // that failed. The pull request first: merging one ends its thread as discarded.
  else if (failed) says = runWord(latest);
  else if (pr.state === "merged") says = "PR merged";
  else if (pr.state === "closed") says = "PR closed";
  else says = ENDED_AS[thread?.state] ?? runWord(latest);

  return {
    says,
    mark: { tone, icon },
    needsYou,
    working,
    isOpenPr: !needsYou && !working && pr.state === "open",
  };
}

function turnLeaf(rootKey, turn, fields) {
  return treeNode({
    key: `${rootKey}:turn:${turn.id}`,
    kind: "turn",
    ...runMark(turn),
    ...fields,
  });
}

// The only turn of a thread that has a peer review.
function onlyTurnLeaf(key, root) {
  return turnLeaf(key, root, {
    parentKey: key,
    depth: 1,
    label: `Run · ${root.agent || root.id}`,
    badge: root.id,
    meta: { threadId: root.id, runId: root.id },
  });
}

// The turns of a thread under one node, which stands as the turn that waits, else one that
// works, else the last.
function turnsNode(rootKey, turns) {
  const [root] = turns;
  const latest = turns.at(-1);
  const waits = turns.some((turn) => turn.needsAttention);
  const live = turns.some(isLive);
  let mark = runMark(latest);
  if (waits) mark = { tone: "attention", icon: "needs" };
  else if (live) mark = { tone: "live", icon: "working" };

  const key = `${rootKey}:run`;
  const children = turns.map((turn, index) =>
    turnLeaf(rootKey, turn, {
      parentKey: key,
      depth: 2,
      label: `${index === 0 ? "Turn 1" : `Follow-up ${index}`} · ${turn.id}`,
      sub: turn.agent,
      badge: runWord(turn),
      meta: { threadId: root.id, runId: turn.id },
    }),
  );

  return treeNode({
    key,
    parentKey: rootKey,
    kind: "thread-run",
    depth: 1,
    label: "Run",
    badge: `${turns.length} turns`,
    ...mark,
    children,
    defaultExpanded: waits || live,
    meta: { threadId: root.id, runId: latest.id },
  });
}
