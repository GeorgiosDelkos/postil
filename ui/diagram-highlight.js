// What is lit on the drawn diagram: the nodes a run under way changed, those the search matches,
// the code pane's node, and what is joined to the node or edge under the pointer.

import { svgEl } from "./diagram-svg.js";
import { searchNodes } from "./diagram.js";
import { changedPaths } from "./status.js";

// `view` is the map's state (diagram-view.js), `body` holds the drawn diagram, `runs` is the run
// panel (run-panel.js), and `isPanning()` says whether a drag moves it.
export function diagramHighlight({ view, body, runs, isPanning }) {
  let hoveredNode = null;
  let hoveredEdge = null;

  // The nodes of `diagram` whose files a run under way has changed: lit on the map.
  function liveNodes(diagram) {
    const paths = new Set(runs.liveRuns().flatMap((run) => changedPaths(run)));
    const lit = new Set();
    if (paths.size === 0 || view.change) return lit;

    for (const node of diagram.nodes) {
      const here = node.anchors.some(
        ({ path, state, target }) =>
          state !== "unverified" && target !== "folder" && paths.has(path),
      );
      if (here) lit.add(node.id);
    }

    return lit;
  }

  function syncLive() {
    if (!view.shown || !view.drawn) return;
    const lit = liveNodes(view.drawn.diagram);
    for (const [id, card] of view.drawn.cards) card.classList.toggle("is-live", lit.has(id));
  }

  // Rings the nodes the search matches and the node of the code pane's line.
  function syncRings() {
    if (!view.drawn) return;

    const matches = new Set(view.search ? searchNodes(view.drawn.diagram, view.search) : []);
    view.drawn.svg.classList.toggle("map-searching", matches.size > 0);
    for (const [id, card] of view.drawn.cards) {
      const matched = matches.has(id);
      card.classList.toggle("matched", matched);
      card.classList.toggle("ringed", matched || id === view.codeNode);
    }
  }

  // A light that runs along a lit edge, the way it points, and is gone after a few runs, so a
  // diagram left alone draws no frames (map.css, `map-run-along`).
  function setSpark(edge, lit) {
    if (lit === Boolean(edge.spark)) return;

    edge.spark?.remove();
    edge.spark = lit ? svgEl("path", "map-edge-spark", { d: edge.d, pathLength: 100 }) : null;
    if (lit) edge.el.insertBefore(edge.spark, edge.el.querySelector(".map-edge-label"));
  }

  // Softly highlights the edges and neighbors connected to the hovered or selected node,
  // or the hovered edge, so dense diagrams stay easy to trace.
  function syncFocus() {
    if (!view.drawn) return;

    const { edgeEls, cards } = view.drawn;
    const hovering = Boolean(hoveredEdge || hoveredNode);
    const active = hoveredEdge ? null : (hoveredNode ?? view.selected);
    const joins = ({ el, from, to }) =>
      hoveredEdge ? el === hoveredEdge : Boolean(active) && (from === active || to === active);
    const peers = new Set([active]);
    for (const edge of edgeEls) {
      const joined = joins(edge);
      if (joined) peers.add(edge.from).add(edge.to);
      edge.el.classList.toggle("connected", joined);
      edge.el.classList.toggle("dimmed", !joined && (hovering || Boolean(active)));
      setSpark(edge, joined);
    }

    for (const [id, card] of cards) {
      card.classList.toggle("neighbor", peers.has(id) && id !== active);
      card.classList.toggle("dimmed", hovering && !peers.has(id));
    }
  }

  // The card Tab stops at, the selected one else the first: a map of hundreds of nodes is one
  // stop on the way through the page, and the arrow keys move among its cards.
  function tabStop() {
    const { cards } = view.drawn;

    return cards.has(view.selected) ? view.selected : cards.keys().next().value;
  }

  // Shows on the cards which one is selected, and what is joined to it.
  function syncSelected() {
    const stop = tabStop();
    for (const [id, card] of view.drawn.cards) {
      card.classList.toggle("selected", id === view.selected);
      card.setAttribute("tabindex", id === stop ? "0" : "-1");
    }

    syncFocus();
  }

  // Hovering a node or edge softly highlights its connected flow so dense diagrams stay easy to
  // read.
  body.addEventListener("pointerover", (event) => {
    if (!view.drawn || isPanning()) return;

    const card = event.target.closest("[data-node-id]");
    const nextNode = card ? card.dataset.nodeId : null;
    const nextEdge = nextNode ? null : event.target.closest(".map-edge");
    if (nextNode === hoveredNode && nextEdge === hoveredEdge) return;

    hoveredNode = nextNode;
    hoveredEdge = nextEdge;
    syncFocus();
  });
  body.addEventListener("pointerleave", () => {
    if (!hoveredNode && !hoveredEdge) return;

    hoveredNode = null;
    hoveredEdge = null;
    syncFocus();
  });

  // Forgets what the pointer was on: another diagram is drawn.
  function dropHover() {
    hoveredNode = null;
    hoveredEdge = null;
  }

  return { liveNodes, syncLive, syncRings, syncSelected, tabStop, dropHover };
}
