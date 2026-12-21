// The left rail's Work Tree: this project's main work items (pipelines and threads) in three
// urgency groups (You, Agents, Done), each with nested sub-work (Plan & Gate, Run /
// Turns / Audit, Peer Review + reviewer stages, PR Review & Submit), plus a compact Open Notes
// entry at the top when unsent margin notes exist. Clicking any root or sub-node opens it
// inline in the unified Work view.

import { actOnSecondClick, el, keepFocus, statusIcon, uiIcon } from "./dom.js";
import { confirmOf } from "./confirm-keys.js";
import { plainTitle } from "./line-model.js";
import { statusLine } from "./run.js";
import { isPipelineActive, pipelineStatusLabel } from "./runs-overview.js";
import {
  DONE_SHOWN,
  ancestorsOf,
  flattenVisibleTree,
  isNodeExpanded,
  stepTreeKey,
} from "./work-tree.js";

export { DONE_SHOWN };

// The marks that have an icon, the one the timeline shows; an agent is its initial.
const MARK_ICON = { PR: "pr", "#": "issue", "¶": "note", R: "alertCircle" };

/**
 * Legacy flat grouping helper kept for unit tests and compatibility.
 */
export function groupInbox({ pipelines = [], threads = [], everything = false }) {
  const needsYou = [];
  const working = [];
  const done = [];
  for (const pipeline of pipelines) {
    const item = {
      kind: "pipeline",
      id: pipeline.id,
      title: pipeline.title,
      sub: `${pipeline.kind === "pullRequest" ? "PR" : "Issue"} #${pipeline.number}`,
    };
    if (pipeline.status === "awaitingGate") {
      needsYou.push({ ...item, tone: "attention", sub: `${item.sub} · Plan Gate` });
    } else if (pipeline.status === "needsDecision") {
      needsYou.push({ ...item, tone: "attention", sub: `${item.sub} · Needs Decision` });
    } else if (isPipelineActive(pipeline)) {
      working.push({ ...item, tone: "live", sub: `${item.sub} · Working` });
    } else {
      const sub = `${item.sub} · ${pipelineStatusLabel(pipeline.status)}`;
      done.push({ ...item, tone: "done", sub });
    }
  }

  for (const thread of threads) {
    if (!thread.root) {
      if (thread.problem) {
        done.push({
          kind: "run",
          id: thread.id,
          title: thread.id,
          sub: "Could not be read",
          tone: "done",
        });
      }
      continue;
    }
    const item = {
      kind: "run",
      id: thread.id,
      title: runTitle(thread.root),
      sub: `${thread.root.agent} · ${statusLine(thread.latest ?? thread.root).text}`,
    };
    if (thread.needsAttention) needsYou.push({ ...item, tone: "attention" });
    else if (thread.live) working.push({ ...item, tone: "live" });
    else done.push({ ...item, tone: "done" });
  }

  done.sort((a, b) => runNumber(b.id) - runNumber(a.id));
  const shown = everything ? done : done.slice(0, DONE_SHOWN);

  return { needsYou, working, done: shown, doneCount: done.length };
}

function runNumber(id) {
  const number = Number(/^R(\d+)$/.exec(id)?.[1]);
  return Number.isFinite(number) ? number : 0;
}

export function runTitle(root) {
  if (root.title?.trim()) return root.title.trim();
  if (root.notes?.length) return root.notes.join(" · ");
  return root.id;
}

export function inboxSummary({ needsYou, working }) {
  const parts = [];
  if (needsYou.length) parts.push(`${needsYou.length} need${needsYou.length === 1 ? "s" : ""} you`);
  if (working.length) parts.push(`${working.length} working`);

  return parts.join(" · ");
}

function digestNode(node, expandedMap, forcedOpen) {
  const expanded = isNodeExpanded(node, expandedMap, forcedOpen);
  return [
    node.key,
    node.label,
    node.sub,
    node.badge,
    node.tone,
    node.icon,
    Boolean(node.disabled),
    expanded,
    expanded
      ? node.children.map((c) => digestNode(c, expandedMap, forcedOpen))
      : node.children.length,
  ];
}

/**
 * Renders the hierarchical Work Tree in `listEl`.
 * `data()` returns `{ tree, selectedKey, everything }`. `open(node)` opens the clicked node
 * in the unified Work view.
 */
export function inboxView({ listEl, data, open, onDeleteItem = null, onClearDone = null }) {
  let lastDigest = null;
  let lastTree = null;
  let lastSelectedKey = null;

  // User expand/collapse overrides keyed by `node.key` (`Map<string, boolean>`).
  const expandedMap = new Map();
  let treeBody = null;

  function ensureStructure() {
    if (treeBody) return;
    treeBody = el("div", "inbox-tree-body");
    listEl.replaceChildren(treeBody);
  }

  // Standard macOS outline keyboard navigation across visible tree rows.
  listEl.addEventListener("keydown", (event) => {
    if (!lastTree) return;
    if (!treeBody?.contains(event.target)) return;
    if (!["ArrowDown", "ArrowUp", "ArrowRight", "ArrowLeft"].includes(event.key)) return;

    const active = document.activeElement?.closest?.("[data-tree-key]");
    const currentKey = active?.dataset.treeKey ?? lastSelectedKey;
    const visible = flattenVisibleTree(lastTree, expandedMap, lastSelectedKey);
    const step = stepTreeKey(visible, currentKey, event.key);
    if (!step) return;

    event.preventDefault();
    if (step.toggleKey) {
      const toggleNode = visible.find((v) => v.node.key === step.toggleKey)?.node;
      if (toggleNode) {
        toggleExpand(toggleNode, !step.expand);
      } else {
        expandedMap.set(step.toggleKey, step.expand);
        render();
      }

      const target = listEl.querySelector(`[data-tree-key="${CSS.escape(step.toggleKey)}"]`);
      target?.focus();
    } else if (step.selectKey) {
      const targetNode = visible.find((v) => v.node.key === step.selectKey)?.node;
      if (targetNode && !targetNode.disabled) open(targetNode);
      const target = listEl.querySelector(`[data-tree-key="${CSS.escape(step.selectKey)}"]`);
      target?.focus();
    }
  });

  function toggleExpand(node, expanded) {
    const next = !expanded;
    expandedMap.set(node.key, next);

    // If collapsing an ancestor of the currently selected child, select the ancestor so the
    // user's collapse takes effect immediately instead of being overridden by forcedOpen.
    if (!next && lastTree && lastSelectedKey && lastSelectedKey !== node.key) {
      const trail = ancestorsOf(lastTree, lastSelectedKey);
      if (trail.some((a) => a.key === node.key)) {
        open(node);
      }
    }

    render();
  }

  function buildDisclosure(node, expanded) {
    if (!node.children?.length) {
      return el("span", "inbox-disclosure-spacer");
    }

    const btn = el("button", `inbox-disclosure${expanded ? " expanded" : ""}`, "▸");
    btn.type = "button";
    btn.tabIndex = -1;
    btn.setAttribute("aria-label", expanded ? `Collapse ${node.label}` : `Expand ${node.label}`);
    btn.setAttribute("aria-expanded", String(expanded));
    btn.addEventListener("click", (event) => {
      event.stopPropagation();
      toggleExpand(node, expanded);
    });

    return btn;
  }

  function buildRootRow(node, selectedKey, expanded, { deletable = false } = {}) {
    const isSelected = selectedKey === node.key;
    const wrap = el("div", `inbox-item-row tone-${node.tone}${isSelected ? " selected" : ""}`);
    const disclosure = buildDisclosure(node, expanded);

    const btn = el("button", `inbox-row tone-${node.tone}${isSelected ? " selected" : ""}`);
    if (isSelected) btn.setAttribute("aria-current", "true");
    btn.type = "button";
    btn.dataset.treeKey = node.key;
    btn.dataset.kind = node.kind;
    const itemId = node.meta?.pipelineId ?? node.meta?.threadId ?? node.key;
    btn.dataset.id = itemId;
    btn.dataset.focusKey = `inbox:${node.key}`;
    btn.title = plainTitle(node.label);

    const mark = el("span", "inbox-mark");
    if (MARK_ICON[node.mark] && !node.markIsLetter) mark.append(uiIcon(MARK_ICON[node.mark]));
    else mark.textContent = node.mark || "·";

    const text = el("span", "inbox-text");

    // The marks of inline code are not drawn here, so they are left out.
    const title = el("span", "inbox-title", plainTitle(node.label));
    text.append(title, el("span", "inbox-sub", node.sub));
    btn.append(mark, text);
    if (node.badge) {
      btn.append(el("span", `inbox-sub-badge tone-${node.tone}`, node.badge));
    }

    btn.addEventListener("click", () => {
      if (node.children?.length && !expanded) {
        expandedMap.set(node.key, true);
      }
      open(node);
    });

    wrap.append(disclosure, btn);
    if (
      deletable &&
      onDeleteItem &&
      (node.kind === "pipeline" || node.kind === "thread") &&
      itemId
    ) {
      const del = el("button", "inbox-row-delete");
      del.type = "button";
      del.title = `Delete ${node.label}`;
      del.setAttribute("aria-label", `Delete ${node.label}`);
      del.dataset.deleteId = itemId;
      del.dataset.focusKey = `inbox-del:${itemId}`;
      del.append(uiIcon("trash"));
      const resetDel = () => {
        del.classList.remove("armed");
        del.replaceChildren(uiIcon("trash"));
        del.setAttribute("aria-label", `Delete ${node.label}`);
      };
      actOnSecondClick(del, {
        ...confirmOf.inboxDelete(itemId),
        area: wrap,
        arm: () => {
          del.classList.add("armed");
          del.textContent = "Delete?";
          del.setAttribute("aria-label", `Confirm delete ${node.label}`);
        },
        disarm: resetDel,
        act: () => {
          resetDel();
          void onDeleteItem(itemId, node.label);
        },
      });
      wrap.append(del);
    }

    return wrap;
  }

  function buildSubRow(node, selectedKey, expanded) {
    const isSelected = selectedKey === node.key;
    const wrap = el(
      "div",
      `inbox-sub-wrap depth-${node.depth}${isSelected ? " selected" : ""}${node.disabled ? " disabled" : ""}`,
    );
    const disclosure = buildDisclosure(node, expanded);

    const btn = el("button", `inbox-sub-row tone-${node.tone}${isSelected ? " selected" : ""}`);
    if (isSelected) btn.setAttribute("aria-current", "true");
    btn.type = "button";
    btn.disabled = Boolean(node.disabled);
    btn.dataset.treeKey = node.key;
    btn.dataset.kind = node.kind;
    btn.dataset.focusKey = `inbox:${node.key}`;
    btn.title = node.sub ? `${node.label} · ${node.sub}` : node.label;

    btn.append(statusIcon(node.icon), el("span", "inbox-sub-label", node.label));
    if (node.badge) {
      btn.append(el("span", `inbox-sub-badge tone-${node.tone}`, node.badge));
    }

    btn.addEventListener("click", () => {
      if (node.disabled) return;
      open(node);
    });

    wrap.append(disclosure, btn);

    return wrap;
  }

  function buildNodeSubtree(node, selectedKey, forcedOpen, opts = {}) {
    const expanded = isNodeExpanded(node, expandedMap, forcedOpen);
    const branch = el("div", `inbox-node depth-${node.depth}`);
    branch.append(
      node.depth === 0
        ? buildRootRow(node, selectedKey, expanded, opts)
        : buildSubRow(node, selectedKey, expanded),
    );
    if (expanded && node.children?.length) {
      const childWrap = el("div", `inbox-children depth-${node.depth + 1}`);
      for (const child of node.children) {
        childWrap.append(buildNodeSubtree(child, selectedKey, forcedOpen));
      }
      branch.append(childWrap);
    }

    return branch;
  }

  function group(
    name,
    nodes,
    selectedKey,
    forcedOpen,
    tone,
    count = nodes.length,
    { clearDone = false, deletable = false } = {},
  ) {
    const head = el("div", `inbox-group${tone ? ` tone-${tone}` : ""}`);
    const rail = el("span", "inbox-group-rail");
    if (clearDone && onClearDone && count > 0) {
      const clearBtn = el("button", "inbox-group-clear", "Clear");
      clearBtn.type = "button";
      // An ask stays until it is deleted: Clear leaves it, and says so (issue #364).
      clearBtn.title = "Clear finished work and reclaim disk space; asks stay until deleted";
      clearBtn.setAttribute("aria-label", "Clear finished work");
      clearBtn.dataset.focusKey = "inbox-clear-done";
      const resetClear = () => {
        clearBtn.classList.remove("armed");
        clearBtn.textContent = "Clear";
        clearBtn.setAttribute("aria-label", "Clear finished work");
      };
      actOnSecondClick(clearBtn, {
        ...confirmOf.inboxClearDone(
          count,
          nodes.map((node) => node.meta?.pipelineId ?? node.meta?.threadId ?? node.key),
        ),
        area: head,
        arm: () => {
          clearBtn.classList.add("armed");
          clearBtn.textContent = "Confirm?";
          // Its name is what is read out: the armed one says what the next click does.
          clearBtn.setAttribute("aria-label", "Click again to clear finished local notes and asks");
        },
        disarm: resetClear,
        act: () => {
          resetClear();
          void onClearDone();
        },
      });
      rail.append(clearBtn);
    }

    rail.append(el("span", "inbox-group-count", String(count)));
    head.append(el("span", "", name), rail);

    return [
      head,
      ...nodes.map((node) => buildNodeSubtree(node, selectedKey, forcedOpen, { deletable })),
    ];
  }

  function render() {
    const given = data();
    const { tree, selectedKey = null, everything = false } = given;
    if (!tree) return;

    ensureStructure();
    lastTree = tree;
    lastSelectedKey = selectedKey;

    // Ancestors of the selected node stay visible when the selection changes to a nested node.
    const forcedOpen = new Set();
    if (selectedKey) {
      const trail = ancestorsOf(tree, selectedKey);
      for (let i = 0; i < trail.length - 1; i += 1) {
        forcedOpen.add(trail[i].key);
      }
    }

    const openPrs = tree.openPrs ?? [];
    const digest = JSON.stringify([
      selectedKey,
      everything,
      tree.openPrsCount ?? openPrs.length,
      tree.doneCount,
      tree.openNotes ? digestNode(tree.openNotes, expandedMap, forcedOpen) : null,
      tree.needsYou.map((n) => digestNode(n, expandedMap, forcedOpen)),
      tree.working.map((n) => digestNode(n, expandedMap, forcedOpen)),
      openPrs.map((n) => digestNode(n, expandedMap, forcedOpen)),
      tree.done.map((n) => digestNode(n, expandedMap, forcedOpen)),
    ]);
    if (digest === lastDigest) return;

    lastDigest = digest;

    const nodes = [];
    if (tree.openNotes) {
      nodes.push(buildNodeSubtree(tree.openNotes, selectedKey, forcedOpen));
    }

    if (tree.needsYou.length) {
      nodes.push(...group("You", tree.needsYou, selectedKey, forcedOpen, "attention"));
    }

    if (tree.working.length) {
      nodes.push(...group("Agents", tree.working, selectedKey, forcedOpen));
    }

    if (openPrs.length) {
      nodes.push(
        ...group("Open PRs", openPrs, selectedKey, forcedOpen, null, openPrs.length, {
          deletable: true,
        }),
      );
    }

    if (tree.done.length) {
      nodes.push(
        ...group("Done", tree.done, selectedKey, forcedOpen, null, tree.doneCount, {
          clearDone: true,
          deletable: true,
        }),
      );
    }

    if (!nodes.length) {
      const text = everything
        ? "Nothing matches this filter."
        : "No work yet. Write a note in Code or start a lane from the Hub.";
      nodes.push(el("div", "inbox-empty", text));
    }

    keepFocus(treeBody, () => treeBody.replaceChildren(...nodes));
  }

  render();

  return { render };
}
