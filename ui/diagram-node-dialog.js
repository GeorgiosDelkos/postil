// The dialog a node of the map opens: its text, its code, its connections and its notes.

import { anchorPlace, childDiagram, firstFound, nodeState, notesOn } from "./diagram.js";
import { dialogHeader, dialogSection as section } from "./dialog-parts.js";
import { el, plainButton } from "./dom.js";
import { fillMarkdown } from "./markdown-view.js";

// `view` is the map's state (diagram-view.js) and `dialogEl` the `<dialog>`. Returns `openNode`,
// which shows a node of the drawn diagram.
export function nodeDialog({
  view,
  dialogEl,
  notes,
  noteCard,
  showAnchor,
  writeNote,
  current,
  shownAnalysis,
  checkoutNode,
  checkoutDiagram,
  liveRun,
  openDiagram,
  analyzeDeeper,
  traceFrom,
}) {
  function openNode(shownNode) {
    const node = checkoutNode(shownNode);
    const where = { found: node.kind, outdated: `${node.kind} · outdated` };
    const head = dialogHeader({
      title: node.label,
      titleId: "node-dialog-title",
      where: where[nodeState(node)] ?? `${node.kind} · not found in code`,
      onClose: () => dialogEl.close(),
    });
    dialogEl.replaceChildren(head, nodeBody(node), nodeFooter(node));
    if (!dialogEl.open) dialogEl.showModal();
  }

  // A click on `button` closes the dialog, then does `act`.
  function closeOnClick(button, act) {
    button.addEventListener("click", () => {
      dialogEl.close();
      act();
    });
  }

  function nodeBody(node) {
    const main = el("div", "note-dialog-body");
    if (node.summary) main.append(el("div", "note-dialog-note", node.summary));
    const found = firstFound(node);
    const show = plainButton("button node-show", "Show in code");
    show.disabled = !found;
    show.title = found ? anchorPlace(found) : notFound(node);
    closeOnClick(show, () => showAnchor(found));
    main.append(show);
    if (node.detail.trim()) {
      const detail = el("div", "run-message node-detail");
      fillMarkdown(detail, node.detail);
      main.append(section("Detail", detail));
    }

    main.append(section("Code", anchorList(node.anchors)));
    const links = edgeList(node);
    if (links) main.append(links);
    const noted = notesOn(notes(), node.anchors);
    if (noted.length) {
      const cards = el("div", "node-notes");
      for (const note of noted) cards.append(noteCard(note));
      main.append(section(noted.length === 1 ? "Note" : `Notes · ${noted.length}`, cards));
    }

    const analysis = shownAnalysis();
    const child = analysis && childDiagram(analysis, node.id);
    if (child) {
      const deeper = plainButton("button node-deeper", `Open ${child.title}`);
      closeOnClick(deeper, () => openDiagram(child.id));
      main.append(deeper);
    }

    main.append(nodeActions(node));

    return main;
  }

  // What makes more of the map from `node`: a diagram of its inside, which replaces the one it
  // has, and a flow that starts there.
  function nodeActions(node) {
    const actions = el("div", "node-actions");
    const action = (text, className, act) => {
      const button = plainButton(`button ${className}`, text);
      closeOnClick(button, act);
      actions.append(button);

      return button;
    };
    const deeper = action("Analyze deeper", "node-analyze-deeper", () => analyzeDeeper(node.id));
    deeper.disabled = Boolean(liveRun());
    if (view.analysis.data && childDiagram(view.analysis.data, node.id)) {
      deeper.title = "Draws its inside again, in place of the diagram it has";
    }

    action("Trace from here", "node-trace", () => traceFrom({ of: node.id, label: node.label }));

    return actions;
  }

  // Each reference, a button to its code; an unverified one says so, and why when known.
  function anchorList(anchors) {
    const list = el("div", "node-anchors");
    if (!anchors.length) list.append(el("div", "note-dialog-why", "The agent cited no code."));
    for (const anchor of anchors) {
      const row = plainButton(`node-anchor ${anchor.state}`);
      row.append(el("span", "node-anchor-place", anchorPlace(anchor)));
      if (anchor.state !== "found") {
        const why = anchor.state === "outdated" ? "outdated" : "not found in code";
        row.append(
          el("span", "node-anchor-state", anchor.reason ? `${why}: ${anchor.reason}` : why),
        );
      }

      row.disabled = anchor.state === "unverified";
      closeOnClick(row, () => showAnchor(anchor));
      list.append(row);
    }

    return list;
  }

  // The edges into and out of `node`, each to the node at its other end, with the code that
  // justifies it when the agent cited one.
  function edgeList(node) {
    // None is drawn while a change map is read, which a menu opened before may outlast.
    const shown = view.drawn?.diagram ?? current();
    if (!shown) return null;

    // Each edge's code is shown in the files as they are now.
    const diagram = checkoutDiagram(shown);

    const byId = new Map(diagram.nodes.map((each) => [each.id, each]));
    const touching = diagram.edges.filter((edge) => edge.from === node.id || edge.to === node.id);
    if (!touching.length) return null;

    const list = el("div", "node-edges");
    for (const edge of touching) {
      const out = edge.from === node.id;
      const other = byId.get(out ? edge.to : edge.from);
      if (!other) continue;

      const row = el("div", "node-edge");
      const go = plainButton("node-edge-node", `${out ? "→" : "←"} ${other.label}`);
      go.addEventListener("click", () => openNode(other));
      row.append(go, el("span", "node-edge-label", edge.label));
      if (edge.anchor && edge.anchor.state !== "unverified") {
        const code = plainButton("node-edge-code", anchorPlace(edge.anchor));
        closeOnClick(code, () => showAnchor(edge.anchor));
        row.append(code);
      }

      list.append(row);
    }

    return section("Connections", list);
  }

  // Why a node offers no code to show or note: its code moved or went since the analysis, or
  // it was never found.
  function notFound(node) {
    return nodeState(node) === "outdated"
      ? "Its code changed since the analysis: Update looks for it again."
      : "None of its code was found.";
  }

  function nodeFooter(node) {
    const foot = el("footer", "note-dialog-footer");
    const found = firstFound(node);
    const why = el("span", "note-dialog-why", found ? anchorPlace(found) : notFound(node));
    const button = (text, intent) => {
      const act = plainButton(`button node-${intent}`, text);
      act.disabled = !found;
      closeOnClick(act, () => writeNote(found, intent));

      return act;
    };
    foot.append(why, el("span", "spacer"), button("Ask", "ask"), button("Add note", "change"));

    return foot;
  }

  // A click on the backdrop lands on the dialog element itself, outside its panel. Not the
  // second click of a double click: the first opened the dialog, and the second, on a card
  // outside its panel, would close it at once.
  dialogEl.addEventListener("click", (event) => {
    if (event.target === dialogEl && event.detail <= 1) dialogEl.close();
  });

  return openNode;
}
