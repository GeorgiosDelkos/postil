// Finding a node in the work tree, and moving through it with the arrow keys.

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
    tree.allRoots ?? [
      ...(tree.needsYou ?? []),
      ...(tree.working ?? []),
      ...(tree.openPrs ?? []),
      ...(tree.done ?? []),
    ],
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
  for (const node of tree.openPrs ?? []) visit(node);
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
