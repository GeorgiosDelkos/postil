// Finding a node in the work tree, and moving through it with the arrow keys.

// The node of `tree` (its open notes among them) with key `key`, or null.
export function findTreeNode(tree, key) {
  return ancestorsOf(tree, key).at(-1) ?? null;
}

// The path `[root, ..., node]` from the top-level item down to the node with key `key`; empty when
// there is none.
export function ancestorsOf(tree, key) {
  if (!key || !tree) return [];

  const pathIn = (nodes) => {
    for (const node of nodes) {
      if (node.key === key) return [node];

      const below = pathIn(node.children);
      if (below.length > 0) return [node, ...below];
    }

    return [];
  };

  return pathIn([...(tree.openNotes ? [tree.openNotes] : []), ...tree.allRoots]);
}

// Whether `node` is open: `expandedMap` holds what the engineer opened or closed (`Map<key,
// boolean>`), and `forcedOpen` the keys above the selected node, which stay open.
export function isNodeExpanded(node, expandedMap, forcedOpen) {
  if (node.children.length === 0) return false;
  if (forcedOpen.has(node.key)) return true;

  return expandedMap.get(node.key) ?? node.defaultExpanded;
}

// The nodes on screen, from top to bottom: `{ node, expanded, hasChildren }` each.
export function flattenVisibleTree(tree, expandedMap = new Map(), selectedKey = null) {
  const forcedOpen = new Set(
    ancestorsOf(tree, selectedKey)
      .slice(0, -1)
      .map((node) => node.key),
  );
  const visible = [];
  const visit = (node) => {
    const expanded = isNodeExpanded(node, expandedMap, forcedOpen);
    visible.push({ node, expanded, hasChildren: node.children.length > 0 });
    if (expanded) node.children.forEach(visit);
  };
  if (tree.openNotes) visit(tree.openNotes);
  for (const group of [tree.needsYou, tree.working, tree.openPrs, tree.done]) group.forEach(visit);

  return visible;
}

// What arrow key `key` does from the node with key `currentKey`, as the Finder's lists do:
// `{ selectKey }`, `{ toggleKey, expand }`, or null. `visible` is `flattenVisibleTree`'s.
export function stepTreeKey(visible, currentKey, key) {
  const at = visible.findIndex(({ node }) => node.key === currentKey);
  const select = (entry) => (entry ? { selectKey: entry.node.key } : null);
  const enabled = ({ node }) => !node.disabled;
  if (key === "ArrowDown") return select(visible.slice(at + 1).find(enabled));
  if (key === "ArrowUp") {
    return select((at < 0 ? visible : visible.slice(0, at)).findLast(enabled));
  }

  if (at < 0) return null;

  const { node, expanded } = visible[at];
  if (key === "ArrowRight") {
    if (node.children.length === 0) return null;
    if (!expanded) return { toggleKey: node.key, expand: true };

    const after = visible.slice(at + 1);
    const end = after.findIndex((entry) => entry.node.depth <= node.depth);

    return select((end < 0 ? after : after.slice(0, end)).find(enabled));
  }

  if (key === "ArrowLeft") {
    if (expanded) return { toggleKey: node.key, expand: false };
    if (node.parentKey) return { selectKey: node.parentKey };
  }

  return null;
}
