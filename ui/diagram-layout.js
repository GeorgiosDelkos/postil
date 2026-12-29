// The layout of the map's diagrams, by dagre (ui/vendor/): where each card, boundary, edge and
// edge label is, in CSS px at zoom 1.

import { LABEL_HEIGHT, addTo, boundaries, curveAt, curveOf, edgeLabel } from "./diagram.js";

// A node's card in CSS px, at zoom 1: its orb (kind icon or step number), and beside it the label
// over up to two wrapped summary lines. Fixed, so a change of the code font never lays the diagram
// out again.
export const NODE_WIDTH = 232;
export const NODE_HEIGHT = 72;

// dagre's spacing, in CSS px: as close as pill edge labels and curved arrows allow, since every
// px between cards makes the whole diagram, fitted to its pane, smaller to read.
const SPACING = { nodesep: 24, ranksep: 48, edgesep: 18, marginx: 24, marginy: 24 };
// Between the ranks outside every boundary, where the edges across boundaries run: room for two
// of their labels, one over the other, where they cross.
const OUTER_RANKSEP = 72;
// Kept free under a diagram shown whole, for the legend and the zoom over the pane's foot.
const FOOT = 40;
// The width of the pane from which a diagram is laid out for a wide one, in CSS px: the map alone
// has more in every window, and beside the code it has less until its divider is dragged there.
export const WIDE_PANE = 640;
// The panes a diagram is laid out for: the map alone in a window of 1440 by 900, and beside the
// code.
const WIDE = { width: 1420, height: 700 };
const NARROW = { width: 400, height: 700 };
// The most nodes laid out in both directions: more would take the layout past its budget
// (ui/bench.js).
const MAX_TWICE = 80;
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
// `isWide` says that the pane is: what is shown larger differs, and a flow winds in rows there
// (`layoutRows`).
// Returns `{ width, height, arrangement, nodes, groups, edges, byId }`: `arrangement` the way
// chosen, "down", "across" or "rows"; `nodes` the cards and `groups` the boundaries with
// children, each `{ id, node, x, y, width, height }` with (x, y) its top left;
// `edges` each `{ edge, points, axis, labelPos }`, `axis` how an edge dagre did not route bends
// (diagram.js, `curveOf`) or null, and `labelPos` where the edge's label goes, or null for its
// middle; `byId` every node and group by id.
export function layoutDiagram(diagram, dagre, cache, isWide = false) {
  const key = diagram.id;
  const shape = JSON.stringify([
    diagram.nodes.map((node) => [node.id, node.group ?? null]),
    diagram.edges.map((edge) => [edge.from, edge.to, edge.label ?? ""]),
  ]);
  let geometry = cache.get(key);
  if (geometry?.run !== diagram.run || geometry?.shape !== shape || geometry?.isWide !== isWide) {
    geometry = { ...layoutWith(diagram, dagre, isWide), run: diagram.run, shape, isWide };
    cache.set(key, geometry);
  }

  return placeDiagram(diagram, geometry, boundaries(diagram));
}

// The nodes and edges of `diagram` at the coordinates of `geometry` (`layoutWith`), as
// `layoutDiagram` returns them, those of `parents` drawn as boundaries.
export function placeDiagram(diagram, geometry, parents) {
  const byId = new Map();
  const nodes = [];
  const groups = [];
  for (const node of diagram.nodes) {
    const placed = { id: node.id, node, ...geometry.boxes.get(node.id) };
    byId.set(node.id, placed);
    (parents.has(node.id) ? groups : nodes).push(placed);
  }

  const lines = joinedLines(diagram.edges, geometry.points, byId);
  // Kept with the geometry, as it is as dear.
  geometry.spots ??= labelSpots(diagram.edges, lines, geometry, nodes);
  const edges = diagram.edges.map((edge, index) => ({
    edge,
    ...lines[index],
    labelPos: geometry.labelPos[index] ?? geometry.spots.get(index) ?? null,
  }));

  return {
    width: geometry.width,
    height: geometry.height + FOOT,
    arrangement: geometry.arrangement,
    nodes,
    groups,
    edges,
    byId,
  };
}

// `diagram`'s coordinates, the cards in a boundary one under another or side by side, whichever
// shows the whole diagram larger: a boundary of a few cards in a row leaves the sides of a wide
// window empty, and one of a long chain side by side is wider than any. A flow's steps always
// read downwards, or in rows in a wide pane.
function layoutWith(diagram, dagre, isWide) {
  const rows = isWide && diagram.kind === "flow" ? layoutRows(diagram) : null;
  if (rows) return { ...rows, arrangement: "rows" };

  const down = { ...layoutInside(diagram, dagre, "TB"), arrangement: "down" };
  const nodes = diagram.nodes.length;
  if (diagram.kind === "flow" || nodes > MAX_TWICE || !boundaries(diagram).size) return down;

  const across = { ...layoutInside(diagram, dagre, "LR"), arrangement: "across" };
  const pane = isWide ? WIDE : NARROW;

  return fits(across, pane) > fits(down, pane) ? across : down;
}

// How large the laid out `positioned` is drawn when the whole of it is shown beside the code, in a
// pane that is `isWide` for a diagram there or not. By the least width of each, so that a pane
// being resized does not go back and forth.
export const shownBeside = (positioned, isWide) =>
  fits(positioned, isWide ? { ...NARROW, width: WIDE_PANE } : NARROW);

// How large a layout is drawn when the whole of it is shown in `pane`.
const fits = ({ width, height }, pane) => Math.min(pane.width / width, pane.height / height, 1);

// The coordinates of a flow's steps wound in rows, each row going on under the end of the one
// before, back the other way: a column of steps leaves a wide window empty and is too small to
// read. Of the numbers of columns, the one drawn largest, then the one that fills its rows best,
// and of those the squarest.
// Null for a flow of few steps, with boundaries, or with an edge that is not from a step to the
// next, which would run behind the cards between.
function layoutRows({ nodes, edges }) {
  const order = new Map(nodes.map((node, index) => [node.id, index]));
  const isStep = ({ from, to }) => order.get(to) === order.get(from) + 1;
  if (nodes.length < 4 || nodes.some((node) => node.group) || !edges.every(isStep)) return null;

  const labels = edges.filter((edge) => edge.label).map((edge) => edgeLabel(edge.label).width);
  const stepX = NODE_WIDTH + Math.max(56, ...labels.map((width) => width + 36));
  const stepY = NODE_HEIGHT + 64;
  const sizeOf = (columns) => ({
    width: (columns - 1) * stepX + NODE_WIDTH + SPACING.marginx * 2,
    height: (Math.ceil(nodes.length / columns) - 1) * stepY + NODE_HEIGHT + SPACING.marginy * 2,
  });
  const left = (columns) => (columns - (nodes.length % columns)) % columns;
  let columns = 2;
  for (let more = 3; more <= Math.min(nodes.length, 5); more += 1) {
    const larger = fits(sizeOf(more), WIDE) - fits(sizeOf(columns), WIDE);
    const isLong = Math.ceil(nodes.length / columns) > columns;
    const isFuller = left(more) < left(columns) || (left(more) === left(columns) && isLong);
    if (larger > 0 || (larger === 0 && isFuller)) columns = more;
  }

  const boxes = new Map();
  for (const [index, node] of nodes.entries()) {
    const row = Math.floor(index / columns);
    const along = index % columns;
    boxes.set(node.id, {
      x: SPACING.marginx + (row % 2 ? columns - 1 - along : along) * stepX,
      y: SPACING.marginy + row * stepY,
      width: NODE_WIDTH,
      height: NODE_HEIGHT,
    });
  }

  const none = edges.map(() => null);

  return { ...sizeOf(columns), boxes, points: none, labelPos: none };
}

// `diagram`'s coordinates by dagre, the cards in its boundaries ranked along `rankdir` and what
// is outside them downwards: `{ width, height, boxes, points, labelPos }`, `boxes` each
// node's `{ x, y, width, height }` by id, `points` each edge's route by its index in
// `diagram.edges`, or null for one drawn as a line between two sides (`joinedLines`), and
// `labelPos` its label's centre by the same index, or null.
//
// Laid out bottom-up with plain (non-compound) dagre graphs, one per boundary and one at the
// top level:
// 1. dagre 3.1.3 throws "Not possible to find intersection inside of the rectangle" on compound
//    graphs with cross-boundary edges. Non-compound graphs never hit that bug.
// 2. Lifting cross-boundary edges to their boundary ancestors lets dagre rank boundaries and
//    external nodes/stores properly top-to-bottom instead of piling unranked nodes to one side.
// 3. Each boundary gets dedicated header padding so its label never collides with its cards.
function layoutInside(diagram, dagre, rankdir) {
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
    const margins =
      container === null
        ? { ...SPACING, ranksep: parents.size ? OUTER_RANKSEP : SPACING.ranksep }
        : { ...SPACING, marginx: 0, marginy: 0 };

    // Cards no edge joins are all of one rank, which goes across the ranks' direction: side by
    // side only when that is downwards.
    const isJoined = container !== null && edgesByContainer.has(container);
    graph.setGraph({ rankdir: isJoined ? rankdir : "TB", ...margins });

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
      if (isAhead(boxes.get(edge.from), boxes.get(edge.to), data.points)) continue;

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

// Whether `points`, dagre's route, goes from a card to one straight ahead with nothing between
// them: dagre bows such a route by a few px, where a line between the two sides is straight.
function isAhead(from, to, points) {
  const NEAR = 24;
  const [a, b] = [centre(from), centre(to)];

  return ["x", "y"].some(
    (key) =>
      Math.abs(a[key] - b[key]) < 1 && points.every((at) => Math.abs(at[key] - a[key]) < NEAR),
  );
}

// The lines of `edges`, each `{ points, axis }`: dagre's route in `routes`, by the edge's index,
// or, for one without, a line between the sides of its two boxes that face each other. The ends of
// several such lines on one side of a box are spread along it, in the order of the boxes they
// lead to, so that they do not meet in a point.
function joinedLines(edges, routes, byId) {
  const ends = new Map();
  const lines = edges.map((edge, index) => {
    if (routes[index]) return { points: routes[index], axis: null };

    const [from, to] = [byId.get(edge.from), byId.get(edge.to)];
    const line = facing(from, to);
    if (line.isInside) return line;

    const { axis, points } = line;
    const across = axis === "y" ? "x" : "y";
    for (const [box, point, other] of [
      [from, points[0], to],
      [to, points[1], from],
    ]) {
      const toward = centre(other)[across];
      addTo(ends, `${box.id}\0${axis}\0${point[axis]}`, { box, point, across, toward });
    }

    return line;
  });

  for (const side of ends.values()) {
    side.sort((a, b) => a.toward - b.toward);
    for (const [index, { box, point, across, toward }] of side.entries()) {
      const breadth = across === "x" ? box.width : box.height;
      const lean = Math.max(-0.08, Math.min(0.08, (toward - point[across]) / breadth));
      const place = side.length === 1 ? lean : ((index + 0.5) / side.length - 0.5) * 0.7;
      point[across] += place * breadth;
    }
  }

  return lines;
}

const centre = (box) => ({ x: box.x + box.width / 2, y: box.y + box.height / 2 });

// The line between the middles of the sides of `from` and `to` that face each other, and the
// `axis` it leaves and enters them along. Boxes one in the other, an edge to a card's own
// boundary, have no such sides (`isInside`): their centres' line then, cut where it leaves each.
function facing(from, to) {
  const a = centre(from);
  const b = centre(to);
  const gap = (at, size) =>
    Math.max(to[at] - (from[at] + from[size]), from[at] - (to[at] + to[size]));
  const above = gap("y", "height");
  const beside = gap("x", "width");
  if (above < 0 && beside < 0) {
    const axis = Math.abs(b.y - a.y) >= Math.abs(b.x - a.x) ? "y" : "x";

    return { points: [border(from, a, b), border(to, b, a)], axis, isInside: true };
  }

  // Beside each other when hardly any room lies between them the other way.
  const axis = above >= Math.min(beside, SPACING.nodesep) ? "y" : "x";
  const size = axis === "y" ? "height" : "width";
  const side = Math.sign(b[axis] - a[axis]) / 2;

  return {
    points: [
      { ...a, [axis]: a[axis] + side * from[size] },
      { ...b, [axis]: b[axis] - side * to[size] },
    ],
    axis,
  };
}

// Where the labels dagre did not place go, by their edge's index. An edge dagre did not route
// passes under the cards between its ends: its label goes where none of them is over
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

    const curve = curveOf(lines[index].points, lines[index].axis);
    const half = { x: edgeLabel(edge.label).width / 2, y: LABEL_HEIGHT / 2 };
    const spot = clearSpot(curve, [...cards, ...taken], half) ?? clearSpot(curve, cards, half);
    spots.set(index, spot);
    taken.push(pill(edge.label, spot ?? curveAt(curve, 0.5)));
  }

  return spots;
}

// The middle of the longest stretch of `curve` (diagram.js, `curveOf`) where a label of half the
// size `half` is over none of `boxes`, or null when one is everywhere: its own middle then.
export function clearSpot(curve, boxes, half) {
  const STEPS = 48;
  const at = (step) => curveAt(curve, step / STEPS);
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
