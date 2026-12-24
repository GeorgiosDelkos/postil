// What is lit on the drawn diagram: the nodes a run under way changed, those the search matches,
// the code pane's node, and what is joined to the node or edge under the pointer.

import { searchNodes } from "./diagram.js";
import { changedPaths } from "./status.js";

// `view` is the map's state (diagram-view.js), `body` holds the drawn diagram, `runs` is the run
// panel (run-panel.js), and `current()` gives the diagram to draw.
export function diagramHighlight({ view, body, runs, current, isPanning }) {
  let hoveredNode = null;
  let hoveredEdge = null;

  // The nodes whose files a run under way has changed: lit on the map.
  function liveNodes() {
    const paths = new Set(runs.liveRuns().flatMap((run) => changedPaths(run)));
    const lit = new Set();
    if (paths.size === 0 || view.change) return lit;

    for (const node of view.drawn?.diagram.nodes ?? current()?.nodes ?? []) {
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
    const lit = liveNodes();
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

  function setEdgeMarker(edge, marker) {
    if (edge.marker === marker) return;
    edge.marker = marker;
    edge.path.setAttribute("marker-end", marker);
  }

  // Softly highlights the edges and neighbors connected to the hovered or selected node,
  // or the hovered edge, so dense diagrams stay easy to trace.
  function syncFocus() {
    if (!view.drawn) return;

    const { edgeEls, cards } = view.drawn;
    if (hoveredEdge) {
      for (const edge of edgeEls) {
        const hit = edge.el === hoveredEdge;
        edge.el.classList.toggle("connected", hit);
        edge.el.classList.toggle("connected-selected", false);
        edge.el.classList.toggle("dimmed", !hit);
        setEdgeMarker(edge, hit ? "url(#map-arrow-accent)" : "url(#map-arrow)");
      }

      const from = hoveredEdge.dataset.from;
      const to = hoveredEdge.dataset.to;
      for (const [id, card] of cards) {
        const peer = id === from || id === to;
        card.classList.toggle("neighbor", peer);
        card.classList.toggle("dimmed", !peer);
      }

      return;
    }

    const active = hoveredNode ?? view.selected;
    const fromHover = Boolean(hoveredNode);
    if (!active) {
      for (const edge of edgeEls) {
        edge.el.classList.remove("connected", "connected-selected", "dimmed");
        setEdgeMarker(edge, "url(#map-arrow)");
      }
      for (const card of cards.values()) {
        card.classList.remove("neighbor", "dimmed");
      }

      return;
    }

    const neighbors = new Set([active]);
    for (const edge of edgeEls) {
      const connected = edge.from === active || edge.to === active;
      if (connected) {
        neighbors.add(edge.from);
        neighbors.add(edge.to);
      }

      edge.el.classList.toggle("connected", connected);
      edge.el.classList.toggle("connected-selected", connected && !fromHover);
      edge.el.classList.toggle("dimmed", !connected);
      setEdgeMarker(
        edge,
        connected
          ? fromHover
            ? "url(#map-arrow-accent)"
            : "url(#map-arrow-map)"
          : "url(#map-arrow)",
      );
    }

    for (const [id, card] of cards) {
      const related = neighbors.has(id);
      card.classList.toggle("neighbor", related && id !== active);
      card.classList.toggle("dimmed", fromHover && !related);
    }
  }

  // One card is Tab's stop, the selected one else the first: a map of hundreds of nodes is one
  // stop on the way through the page, and the arrow keys move among its cards.
  function syncTabStop() {
    if (!view.drawn) return;
    const stop = view.drawn.cards.has(view.selected)
      ? view.selected
      : view.drawn.cards.keys().next().value;
    for (const [each, card] of view.drawn.cards) {
      card.setAttribute("tabindex", each === stop ? "0" : "-1");
    }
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

  return { liveNodes, syncLive, syncRings, syncFocus, syncTabStop, dropHover };
}
