// The part of a diagram near a file: the nodes that show the file and those they are joined to.
// Beside the code the whole of a large diagram is too small to read, so the map draws this part
// of it, in rows of two cards (diagram-view.js, `partOf`).

import { NODE_HEIGHT, NODE_WIDTH, placeDiagram } from "./diagram-layout.js";
import { boundaries } from "./diagram.js";

// The smallest zoom the cards are read at without effort, found by eye: a part is opened at no
// less.
export const READABLE = 0.7;
// The zoom from which the whole of a diagram is shown instead: a part of one only a little smaller
// than `READABLE` would hide cards and gain nothing.
export const WHOLE_FROM = 0.6;

// Between two cards side by side, room for the edges that pass from a row further away, and
// between two rows, room for an edge's label.
const COLUMN_GAP = 24;
const ROW_GAP = 52;
const MARGIN = 14;

// The part of `diagram` near the file at `path`: `{ key, diagram, own }`, `diagram` with only the
// nodes shown and the edges between them, `own` the ids of the nodes of the file, and `key` told
// from every other part's. Null when no card shows the file, or one that is joined to nothing, and
// for a flow, whose steps are read in order.
export function nearPart(diagram, path) {
  if (diagram.kind === "flow") return null;

  const own = nodesOf(diagram, path);
  if (own.size === 0) return null;

  const shown = new Set(own);
  for (const { from, to } of diagram.edges) {
    if (own.has(from)) shown.add(to);
    if (own.has(to)) shown.add(from);
  }

  if (shown.size === 1) return null;

  const nodes = diagram.nodes.filter((node) => shown.has(node.id));
  const edges = diagram.edges.filter(({ from, to }) => shown.has(from) && shown.has(to));
  const key = JSON.stringify([diagram.id, [...own], [...shown]]);

  return { key, own, diagram: { ...diagram, nodes, edges } };
}

// The ids of the cards of `diagram` that show the file at `path`, else of the one whose folder
// holds it most closely. A boundary's folder is no answer: it holds the cards of other files.
function nodesOf(diagram, path) {
  const parents = boundaries(diagram);
  const own = new Set();
  let nearest = null;
  for (const node of diagram.nodes) {
    if (parents.has(node.id)) continue;

    for (const { path: at, state, target } of node.anchors) {
      if (state === "unverified") continue;

      if (target !== "folder") {
        if (at === path) own.add(node.id);
      } else if (path.startsWith(`${at}/`) && at.length > (nearest?.at.length ?? 0)) {
        nearest = { id: node.id, at };
      }
    }
  }

  return own.size > 0 || !nearest ? own : new Set([nearest.id]);
}

// `part` (`nearPart`) laid out for a narrow pane, as `layoutDiagram` lays out a diagram: over the
// file's own nodes what leads to them, and under them what they lead to. Its boundaries are not
// drawn, and one that an edge leads to is a card.
export function layoutPart({ diagram, own }) {
  const intoOwn = new Set(diagram.edges.filter(({ to }) => own.has(to)).map(({ from }) => from));
  const ids = diagram.nodes.map((node) => node.id);
  const above = ids.filter((id) => !own.has(id) && intoOwn.has(id));
  const below = ids.filter((id) => !own.has(id) && !intoOwn.has(id));
  // A row of one stands furthest away: its edge passes between the cards of the nearer rows.
  const rows = [
    ...inPairs(above),
    ...inPairs(ids.filter((id) => own.has(id))),
    ...inPairs(below.toReversed()).toReversed(),
  ];

  const step = NODE_WIDTH + COLUMN_GAP;
  const breadth = Math.max(...rows.map((row) => row.length)) * step - COLUMN_GAP;
  const boxes = new Map();
  for (const [index, row] of rows.entries()) {
    const left = MARGIN + (breadth - (row.length * step - COLUMN_GAP)) / 2;
    const y = MARGIN + index * (NODE_HEIGHT + ROW_GAP);
    for (const [at, id] of row.entries()) {
      boxes.set(id, { x: left + at * step, y, width: NODE_WIDTH, height: NODE_HEIGHT });
    }
  }

  const geometry = {
    width: breadth + MARGIN * 2,
    height: rows.length * (NODE_HEIGHT + ROW_GAP) - ROW_GAP + MARGIN * 2,
    arrangement: "near",
    boxes,
    points: diagram.edges.map(() => null),
    labelPos: diagram.edges.map(() => null),
  };

  return placeDiagram(diagram, geometry, new Set());
}

// `ids` two by two, an odd one first and by itself.
function inPairs(ids) {
  const odd = ids.length % 2;
  const rows = odd ? [[ids[0]]] : [];
  for (let at = odd; at < ids.length; at += 2) rows.push([ids[at], ids[at + 1]]);

  return rows;
}
