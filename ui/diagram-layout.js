// The layout of the map's diagrams, by dagre (ui/vendor/): where each card, boundary, edge and
// edge label is, in CSS px at zoom 1.

import { LABEL_HEIGHT, addTo, boundaries, edgeLabel } from "./diagram.js";

// A node's card in CSS px, at zoom 1: a header row (kind icon or step badge + label) and up to
// two wrapped summary lines. Fixed, so a change of the code font never lays the diagram out again.
export const NODE_WIDTH = 204;
export const NODE_HEIGHT = 68;

// dagre's spacing, in CSS px: compact horizontally so multi-node ranks stay legible in the map
// pane, with generous vertical rank separation for pill edge labels and curved arrows.
const SPACING = { nodesep: 28, ranksep: 64, edgesep: 18, marginx: 24, marginy: 28 };
// Padding inside a boundary box around its laid-out children, with room at the top for its header
// pill.
const GROUP_PAD = 18;
const GROUP_HEADER = 36;
// The room kept between two edges' labels.
const LABEL_GAP = 4;

// The layout of `diagram` by `dagre` (the vendored window.dagre, ui/vendor/). The coordinates
// are kept in `cache` by the diagram's id and the run that made it, while its shape (its
// nodes, their groups, and its edges in order) stays as it was laid out: an Update keeps the
// diagram's run (src/analysis/merge.rs, `update_one`) and may add, delete or regroup nodes and
// edges, and a node's box has a fixed size. The nodes and edges themselves are this call's:
// every read of `api/analysis` places their code references again, so a reference that moved
// has new lines in the same shape.
// Returns `{ width, height, nodes, groups, edges, byId }`: `nodes` the cards and `groups` the
// boundaries with children, each `{ id, node, x, y, width, height }` with (x, y) its top left;
// `edges` each `{ edge, points, labelPos }`, `labelPos` where dagre put the edge's label or null;
// `byId` every node and group by id.
export function layoutDiagram(diagram, dagre, cache) {
  const key = diagram.id;
  const shape = JSON.stringify([
    diagram.nodes.map((node) => [node.id, node.group ?? null]),
    diagram.edges.map((edge) => [edge.from, edge.to, edge.label ?? ""]),
  ]);
  let geometry = cache.get(key);
  if (geometry?.run !== diagram.run || geometry?.shape !== shape) {
    geometry = { ...layoutWith(diagram, dagre), run: diagram.run, shape };
    cache.set(key, geometry);
  }

  const parents = boundaries(diagram);
  const byId = new Map();
  const nodes = [];
  const groups = [];
  for (const node of diagram.nodes) {
    const placed = { id: node.id, node, ...geometry.boxes.get(node.id) };
    byId.set(node.id, placed);
    (parents.has(node.id) ? groups : nodes).push(placed);
  }

  const lines = diagram.edges.map(
    (edge, index) => geometry.points[index] ?? straight(byId.get(edge.from), byId.get(edge.to)),
  );
  // Kept with the geometry, as it is as dear.
  geometry.spots ??= labelSpots(diagram.edges, lines, geometry, nodes);
  const edges = diagram.edges.map((edge, index) => ({
    edge,
    points: lines[index],
    labelPos: geometry.labelPos[index] ?? geometry.spots.get(index) ?? null,
  }));

  return { width: geometry.width, height: geometry.height, nodes, groups, edges, byId };
}

// `diagram`'s coordinates by dagre: `{ width, height, boxes, points, labelPos }`, `boxes` each
// node's `{ x, y, width, height }` by id, `points` each edge's route by its index in
// `diagram.edges`, or null for one crossing boundaries, which is drawn straight, and
// `labelPos` its label's centre by the same index, or null.
//
// Laid out bottom-up with plain (non-compound) dagre graphs, one per boundary and one at the
// top level:
// 1. dagre 3.1.3 throws "Not possible to find intersection inside of the rectangle" on compound
//    graphs with cross-boundary edges. Non-compound graphs never hit that bug.
// 2. Lifting cross-boundary edges to their boundary ancestors lets dagre rank boundaries and
//    external nodes/stores properly top-to-bottom instead of piling unranked nodes to one side.
// 3. Each boundary gets dedicated header padding so its label never collides with its cards.
function layoutWith(diagram, dagre) {
  const parents = boundaries(diagram);
  const group = new Map(diagram.nodes.map((node) => [node.id, node.group ?? null]));
  const childrenOf = new Map();
  for (const node of diagram.nodes) addTo(childrenOf, node.group ?? null, node);

  const card = (id) => !parents.has(id);

  // Precompute each node's ancestor path from the root (`null`) down so edges and flow steps
  // can be bucketed directly into their lowest common ancestor container in O(E) instead of
  // scanning every edge at every boundary (O(B * E)).
  const chainOf = new Map();
  const getChain = (id) => {
    let chain = chainOf.get(id);
    if (chain) return chain;

    chain = [];
    for (let at = id; at != null; at = group.get(at) ?? null) chain.push(at);
    chain.reverse();
    chainOf.set(id, chain);

    return chain;
  };
  const lcaStep = (fromId, toId) => {
    const a = getChain(fromId);
    const b = getChain(toId);
    const len = Math.min(a.length, b.length);
    let k = 0;
    while (k < len && a[k] === b[k]) k += 1;
    if (k >= a.length || k >= b.length) return null;

    return { container: k === 0 ? null : a[k - 1], from: a[k], to: b[k] };
  };

  const edgesByContainer = new Map();
  diagram.edges.forEach((edge, index) => {
    const hit = lcaStep(edge.from, edge.to);
    if (hit) addTo(edgesByContainer, hit.container, { edge, index, from: hit.from, to: hit.to });
  });

  const stepsByContainer = new Map();
  if (diagram.kind === "flow") {
    const allCards = diagram.nodes.filter((node) => card(node.id));
    for (let index = 1; index < allCards.length; index += 1) {
      const hit = lcaStep(allCards[index - 1].id, allCards[index].id);
      if (hit) addTo(stepsByContainer, hit.container, hit);
    }
  }

  // Recursively lays out `container` (null for the diagram root) and returns
  // `{ width, height, boxes, routed, labelPositions }`, where `boxes` maps every descendant
  // node id to its box relative to `container`'s top-left, and `routed` and `labelPositions`
  // map edge indices laid out inside `container` to their point arrays and label centres.
  function layoutLevel(container) {
    const members = childrenOf.get(container) ?? [];
    if (members.length === 0) {
      return {
        width: 0,
        height: 0,
        boxes: new Map(),
        routed: new Map(),
        labelPositions: new Map(),
      };
    }

    // First lay out any child boundaries so we know their exact dimensions.
    const subLayouts = new Map();
    const graph = new dagre.graphlib.Graph({ compound: false, multigraph: true });
    const margins = container === null ? SPACING : { ...SPACING, marginx: 0, marginy: 0 };
    graph.setGraph({ rankdir: "TB", ...margins });

    // Map raw node ids to opaque index keys (`n0`, `n1`, ...) so vendored dagre's plain `{}`
    // graphlib tables can never be polluted by `__proto__`, `constructor`, or `toString` ids.
    const dagreIds = new Map();
    const dagreId = (raw) => {
      let key = dagreIds.get(raw);
      if (key === undefined) {
        key = `n${dagreIds.size}`;
        dagreIds.set(raw, key);
      }
      return key;
    };

    for (const node of members) {
      if (parents.has(node.id)) {
        const sub = layoutLevel(node.id);
        subLayouts.set(node.id, sub);
        graph.setNode(dagreId(node.id), {
          width: Math.max(NODE_WIDTH, sub.width + GROUP_PAD * 2),
          height: Math.max(NODE_HEIGHT, sub.height + GROUP_HEADER + GROUP_PAD),
        });
      } else {
        graph.setNode(dagreId(node.id), { width: NODE_WIDTH, height: NODE_HEIGHT });
      }
    }

    const laid = new Map();
    const lifted = new Set();
    for (const { edge, index, from, to } of edgesByContainer.get(container) ?? []) {
      const v = dagreId(from);
      const w = dagreId(to);
      if (from === edge.from && to === edge.to && card(from) && card(to)) {
        const edgeName = `e${index}`;
        laid.set(index, edgeName);
        const label = edge.label ? edge.label.trim() : "";
        const edgeAttr = label
          ? {
              width: edgeLabel(label).width + 6,
              height: 22,
              labelpos: "c",
            }
          : {};
        graph.setEdge(v, w, edgeAttr, edgeName);
      } else {
        // Cross-boundary edge (or edge touching a boundary): add one proxy edge per ordered pair
        // so dagre ranks the boundaries and external nodes cleanly relative to each other.
        const key = `${v}\0${w}`;
        if (!lifted.has(key)) {
          lifted.add(key);
          graph.setEdge(v, w, {}, `lift${lifted.size}`);
        }
      }
    }

    const flowSteps = stepsByContainer.get(container);
    if (flowSteps) {
      // A trace's steps are in step order: each step sits below the one before, by an edge only
      // the layout sees, so steps the agent did not join still read top to bottom — including
      // when consecutive steps sit in different boundaries.
      const stepped = new Set();
      for (const { from, to } of flowSteps) {
        const v = dagreId(from);
        const w = dagreId(to);
        const key = `${v}\0${w}`;
        if (!stepped.has(key)) {
          stepped.add(key);
          graph.setEdge(v, w, {}, `step${stepped.size}`);
        }
      }
    }

    dagre.layout(graph);

    const boxes = new Map();
    const routed = new Map();
    const labelPositions = new Map();
    for (const node of members) {
      const box = graph.node(dagreId(node.id));
      const x = box.x - box.width / 2;
      const y = box.y - box.height / 2;
      boxes.set(node.id, { x, y, width: box.width, height: box.height });
      const sub = subLayouts.get(node.id);
      if (sub) {
        const moved = (at) => ({ ...at, x: at.x + x + GROUP_PAD, y: at.y + y + GROUP_HEADER });
        for (const [childId, childBox] of sub.boxes) boxes.set(childId, moved(childBox));
        for (const [index, points] of sub.routed) routed.set(index, points.map(moved));
        for (const [index, at] of sub.labelPositions) labelPositions.set(index, moved(at));
      }
    }

    for (const [edgeIndex, name] of laid) {
      const edge = diagram.edges[edgeIndex];
      const data = graph.edge({ v: dagreId(edge.from), w: dagreId(edge.to), name });
      routed.set(edgeIndex, data.points);
      if (Number.isFinite(data.x) && Number.isFinite(data.y)) {
        labelPositions.set(edgeIndex, { x: data.x, y: data.y });
      }
    }

    const { width, height } = graph.graph();

    return { width, height, boxes, routed, labelPositions };
  }

  const root = layoutLevel(null);
  const points = diagram.edges.map((_, index) => root.routed.get(index) ?? null);
  const labelPos = diagram.edges.map((_, index) => root.labelPositions.get(index) ?? null);

  return { width: root.width, height: root.height, boxes: root.boxes, points, labelPos };
}

// The line between the centres of boxes `from` and `to`, cut where it leaves each box.
function straight(from, to) {
  const centre = (box) => ({ x: box.x + box.width / 2, y: box.y + box.height / 2 });
  const a = centre(from);
  const b = centre(to);

  return [border(from, a, b), border(to, b, a)];
}

// Where the labels dagre did not place go, by their edge's index. An edge dagre did not route is
// drawn straight, under the cards between its ends: its label goes where none of them is over
// the line, and no other label either, or, with no such place, where no card is.
function labelSpots(edges, lines, { points, labelPos }, cards) {
  const pill = (label, { x, y }) => {
    const width = edgeLabel(label).width + LABEL_GAP * 2;
    const height = LABEL_HEIGHT + LABEL_GAP * 2;

    return { x: x - width / 2, y: y - height / 2, width, height };
  };
  const taken = edges.flatMap((edge, index) =>
    edge.label && labelPos[index] ? [pill(edge.label, labelPos[index])] : [],
  );
  const spots = new Map();
  for (const [index, edge] of edges.entries()) {
    if (!edge.label || labelPos[index] || points[index]) continue;

    const line = lines[index];
    const half = { x: edgeLabel(edge.label).width / 2, y: LABEL_HEIGHT / 2 };
    const spot = clearSpot(line, [...cards, ...taken], half) ?? clearSpot(line, cards, half);
    spots.set(index, spot);
    const [a, b] = line;
    taken.push(pill(edge.label, spot ?? { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 }));
  }

  return spots;
}

// The middle of the longest stretch of the line from `a` to `b` where a label of half the size
// `half` is over none of `boxes`, or null when one is everywhere: the line's own middle then.
export function clearSpot([a, b], boxes, half) {
  const STEPS = 48;
  const at = (step) => ({
    x: a.x + ((b.x - a.x) * step) / STEPS,
    y: a.y + ((b.y - a.y) * step) / STEPS,
  });
  const covered = ({ x, y }) =>
    boxes.some(
      (box) =>
        x > box.x - half.x &&
        x < box.x + box.width + half.x &&
        y > box.y - half.y &&
        y < box.y + box.height + half.y,
    );
  let best = null;
  let from = null;
  for (let step = 0; step <= STEPS + 1; step += 1) {
    const free = step <= STEPS && !covered(at(step));
    if (free && from === null) from = step;
    if (!free && from !== null) {
      if (!best || step - from > best.length) best = { from, length: step - from };
      from = null;
    }
  }

  return best ? at(best.from + (best.length - 1) / 2) : null;
}

// Where the ray from `inside`, the centre of `box`, towards `toward` crosses the box's border.
function border(box, inside, toward) {
  const dx = toward.x - inside.x;
  const dy = toward.y - inside.y;
  if (dx === 0 && dy === 0) return inside;

  const sx = dx === 0 ? Infinity : box.width / 2 / Math.abs(dx);
  const sy = dy === 0 ? Infinity : box.height / 2 / Math.abs(dy);
  const s = Math.min(sx, sy, 1);

  return { x: inside.x + dx * s, y: inside.y + dy * s };
}
