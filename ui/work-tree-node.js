// What the nodes of the work tree share: their fields, how a node stands by what is under it, and
// what the pull request of a thread says.

// A node of the tree: `fields` over what most nodes have.
export function treeNode(fields) {
  return { parentKey: null, sub: "", badge: "", children: [], defaultExpanded: false, ...fields };
}

// The tone and the icon of a node by the first of these that is true.
export function standing({ attention, live, failed, done }) {
  if (attention) return { tone: "attention", icon: "needs" };
  if (live) return { tone: "live", icon: "working" };
  if (failed) return { tone: "failed", icon: "failed" };
  if (done) return { tone: "done", icon: "resolved" };

  return { tone: "idle", icon: "pending" };
}

// Whether one of `nodes` has tone `tone`.
export const someAre = (nodes, tone) => nodes.some((node) => node.tone === tone);

// The pull request of `thread` (either may be null): its `state`, the `word` for an open one, and
// whether the thread is `ahead` of what was pushed to it.
export function pullRequestOf(thread) {
  const pr = thread?.pullRequest;
  if (!pr) return { state: null, word: "", ahead: false };

  const pushed = pr.lastPushed && thread.tip;

  return {
    state: pr.state,
    word: pr.isDraft === false ? "Open PR" : "Draft PR",
    ahead: pr.state === "open" && Boolean(pushed) && pr.lastPushed !== thread.tip,
  };
}
