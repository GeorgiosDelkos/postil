// The card a click opens over the map when the map has the window to itself: what the node is, what
// it is joined to, and the way to its code. Beside the code there is none, as a click shows the
// code itself there.

import { anchorPlace, childDiagram, firstFound, nodeState } from "./diagram.js";
import { closeButton, el, plainButton } from "./dom.js";

// The most connections listed: the node's dialog has them all.
const MAX_LINKS = 6;

// `view` is the map's state (diagram-view.js) and `body` holds the drawn diagram, over which the
// card stands. The callbacks:
// - `showCode(box)` shows the code of a laid out node, or a touched one's changes;
// - `openNode(node)` opens its dialog, and `openDiagram(id)` the diagram inside it;
// - `select(id)` selects another node, whose card this becomes;
// - `shownAnalysis()` gives the analysis drawn, and `checkoutNode(node)` the checkout's copy of a
//   node, whose code references are the ones to show;
// - `onClosed()` follows its ×, which had the focus.
export function diagramPeek({
  view,
  body,
  showCode,
  openNode,
  openDiagram,
  select,
  shownAnalysis,
  checkoutNode,
  onClosed,
}) {
  const card = el("section", "map-peek");
  card.setAttribute("aria-label", "Selected node");
  let shownId = null;

  // Shows the card of node `id` of the drawn diagram.
  function show(id) {
    const box = view.drawn.positioned.byId.get(id);
    shownId = id;
    card.className = `map-peek kind-${box.node.kind}`;
    card.replaceChildren(head(box.node), ...about(box.node), actions(box));

    // WebKit's Tab passes a button that does not ask for it.
    for (const button of card.querySelectorAll("button")) button.tabIndex = 0;
    // The next stop after the diagram.
    if (!card.isConnected) view.drawn.svg.after(card);
  }

  function close() {
    shownId = null;
    card.remove();
  }

  // After the diagram was drawn again: the card is the selected node's still, or goes.
  function redraw() {
    if (shownId === null) return;
    if (shownId === view.selected) show(shownId);
    else close();
  }

  function head(node) {
    const states = { outdated: " · outdated", unverified: " · not found in code" };
    const title = el("div", "map-peek-title");
    title.append(
      el("b", "", node.label),
      el("span", "map-peek-kind", `${node.kind}${states[nodeState(node)] ?? ""}`),
    );
    const header = el("header", "map-peek-head");
    header.append(
      el("span", "map-peek-orb"),
      title,
      closeButton(() => {
        close();
        onClosed();
      }),
    );

    return header;
  }

  function about(node) {
    const parts = [];
    if (node.summary) parts.push(el("p", "map-peek-summary", node.summary));

    const { byId } = view.drawn.positioned;
    const joined = view.drawn.diagram.edges.filter(({ from, to }) => [from, to].includes(node.id));
    if (joined.length === 0) return parts;

    const links = el("div", "map-peek-links");
    for (const edge of joined.slice(0, MAX_LINKS)) {
      const out = edge.from === node.id;
      const other = byId.get(out ? edge.to : edge.from).node;
      const link = plainButton(`map-peek-link kind-${other.kind}`);
      link.append(
        el("span", "map-peek-way", out ? "→" : "←"),
        el("span", "map-peek-other", other.label),
        el("span", "map-peek-how", edge.label),
      );
      link.addEventListener("click", () => select(other.id));
      links.append(link);
    }

    const more = joined.length - MAX_LINKS;
    if (more > 0) links.append(el("span", "map-peek-more", `and ${more} more in Details`));
    parts.push(links);

    return parts;
  }

  function actions(box) {
    const { node } = box;
    const row = el("div", "map-peek-actions");
    const action = (text, className, act) => {
      const button = plainButton(`button ${className}`, text);
      button.addEventListener("click", act);
      row.append(button);

      return button;
    };

    const touched = view.change?.touched.nodes.has(node.id);
    const found = firstFound(checkoutNode(node));
    if (touched || found) {
      const code = action(touched ? "Show changes" : "Show code", "map-peek-code", () =>
        showCode(box),
      );
      if (!touched) code.title = anchorPlace(found);
    }

    const child = childDiagram(shownAnalysis(), node.id);
    if (child) action("Open inside", "map-peek-inside", () => openDiagram(child.id));

    action("Details", "map-peek-details", () => openNode(node));

    return row;
  }

  // Closes the card of a node that is no longer the selected one.
  function sync() {
    if (shownId !== view.selected) close();
  }

  return {
    show,
    close,
    redraw,
    sync,
    isOpen: () => shownId !== null,
    // The width the card takes from the diagram, with the gap beside it, in CSS px.
    room: () => (card.isConnected ? card.offsetWidth + 16 : 0),
  };
}
