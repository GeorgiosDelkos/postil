import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";

import { diagramHighlight } from "./diagram-highlight.js";
import {
  NODE_HEIGHT,
  NODE_WIDTH,
  clearSpot,
  layoutDiagram,
  shownBeside,
} from "./diagram-layout.js";
import { fileMarks, innermost, nodeAtLine } from "./diagram-marks.js";
import { layoutPart, nearPart } from "./diagram-near.js";
import { nodeTouchesHunk, touched } from "./diagram-touched.js";
import {
  anchorPlace,
  arrowTarget,
  ZOOM_MAX,
  ZOOM_MIN,
  breadcrumb,
  curveOf,
  checkFlowQuestion,
  LABEL_HEIGHT,
  clampTransform,
  diagramCounts,
  droppedText,
  edgeLabel,
  fitLabel,
  fitTransform,
  nearestNode,
  resizedTransform,
  nodeState,
  notesOn,
  runProblem,
  searchNodes,
  wrapLines,
  zoomAt,
} from "./diagram.js";

// The vendored dagre, as the page's script element runs it: it defines `dagre`.
const dagre = runInNewContext(
  `${readFileSync(new URL("vendor/dagre.min.js", import.meta.url), "utf8")};dagre`,
  { structuredClone },
);

const found = { path: "src/a.rs", target: "file", state: "found" };
const node = (id, extra = {}) => ({
  id,
  kind: "component",
  label: id,
  summary: "",
  detail: "",
  anchors: [found],
  ...extra,
});
const diagram = (nodes, edges = [], extra = {}) => ({
  id: "D1",
  kind: "architecture",
  title: "System",
  run: "R1",
  nodes,
  edges,
  ...extra,
});
const edge = (from, to) => ({ from, to, label: "", anchor: null });
const finite = (box) => [box.x, box.y, box.width, box.height].every(Number.isFinite);
const inside = (inner, outer) =>
  inner.x >= outer.x &&
  inner.y >= outer.y &&
  inner.x + inner.width <= outer.x + outer.width &&
  inner.y + inner.height <= outer.y + outer.height;

test("one node with no edges is a card of the fixed size", () => {
  const laid = layoutDiagram(diagram([node("D1.1")]), dagre, new Map());
  assert.equal(laid.nodes.length, 1);
  assert.equal(laid.nodes[0].width, NODE_WIDTH);
  assert.equal(laid.nodes[0].height, NODE_HEIGHT);
  assert.ok(finite(laid.nodes[0]));
  assert.ok(laid.width >= NODE_WIDTH && laid.height >= NODE_HEIGHT);
});

test("a boundary with children is drawn around them, and one without is a card", () => {
  const boundary = (id) => node(id, { kind: "boundary" });
  const nodes = [
    boundary("D1.1"),
    node("D1.2", { group: "D1.1" }),
    node("D1.3", { group: "D1.1" }),
    boundary("D1.4"),
    node("D1.5"),
  ];
  const laid = layoutDiagram(
    diagram(nodes, [edge("D1.2", "D1.5"), edge("D1.5", "D1.1")]),
    dagre,
    new Map(),
  );
  assert.deepEqual(
    laid.groups.map((group) => group.id),
    ["D1.1"],
  );
  const group = laid.byId.get("D1.1");
  assert.ok(inside(laid.byId.get("D1.2"), group) && inside(laid.byId.get("D1.3"), group));

  // dagre gives a childless compound node no size: it must be a card here.
  const lone = laid.byId.get("D1.4");
  assert.ok(laid.nodes.includes(lone));
  assert.equal(lone.width, NODE_WIDTH);
  assert.ok(finite(lone));

  // The edge to the boundary is drawn too, from the card's border to the boundary's.
  const toGroup = laid.edges.find(({ edge }) => edge.to === "D1.1");
  assert.equal(toGroup.points.length, 2);
  assert.ok(toGroup.points.every((point) => Number.isFinite(point.x) && Number.isFinite(point.y)));
});

test("a straight edge's label goes where no card is over the line", () => {
  const line = curveOf(
    [
      { x: 0, y: 0 },
      { x: 0, y: 480 },
    ],
    "y",
  );
  const half = { x: 40, y: 10 };

  // A card over the middle of the line: the longer free stretch is under it.
  const card = { x: -50, y: 100, width: 100, height: 100 };
  const spot = clearSpot(line, [card], half);
  assert.equal(spot.x, 0);
  assert.ok(spot.y > 210 + half.y && spot.y < 480, `${spot.y}`);
  // A card beside the line, further than half a label: the middle.
  assert.deepEqual(clearSpot(line, [{ ...card, x: 41 }], half), { x: 0, y: 240 });
  assert.equal(clearSpot(line, [{ x: -50, y: -50, width: 100, height: 600 }], half), null);

  // The label of an edge into a boundary keeps clear of the card the edge passes under.
  const nodes = [
    node("D1.1"),
    node("D1.2"),
    node("D1.3", { group: "D1.2" }),
    node("D1.4", { group: "D1.2" }),
  ];
  const edges = [
    { from: "D1.3", to: "D1.4" },
    { from: "D1.1", to: "D1.4", label: "asserts" },
  ];
  const laid = layoutDiagram(
    { id: "D1", run: "R1", kind: "process", nodes, edges },
    dagre,
    new Map(),
  );
  const { labelPos } = laid.edges[1];
  const over = laid.nodes.filter(
    (box) =>
      labelPos.x > box.x &&
      labelPos.x < box.x + box.width &&
      labelPos.y > box.y &&
      labelPos.y < box.y + box.height,
  );
  assert.deepEqual(over, []);
});

test("labels of edges that cross keep clear of each other", () => {
  // Two cards of a boundary, each with edges to the cards below it: drawn straight, they cross.
  const nodes = [
    node("D1.1", { kind: "boundary" }),
    node("D1.2", { group: "D1.1" }),
    node("D1.3", { group: "D1.1" }),
    ...["D1.4", "D1.5", "D1.6", "D1.7"].map((id) => node(id)),
  ];
  const label = "asks for the fees of a member";
  const edges = [
    { from: "D1.2", to: "D1.7", label },
    { from: "D1.3", to: "D1.4", label },
    { from: "D1.2", to: "D1.6", label: "reads" },
    { from: "D1.3", to: "D1.5", label: "reads" },
  ];
  const laid = layoutDiagram(
    { id: "D1", run: "R1", kind: "process", nodes, edges },
    dagre,
    new Map(),
  );
  const pills = laid.edges.map(({ edge, labelPos }) => ({
    ...labelPos,
    width: edgeLabel(edge.label).width,
  }));
  for (const [index, one] of pills.entries()) {
    for (const other of pills.slice(index + 1)) {
      const beside = Math.abs(one.x - other.x) >= (one.width + other.width) / 2;
      const above = Math.abs(one.y - other.y) >= LABEL_HEIGHT;
      assert.ok(beside || above, JSON.stringify([one, other]));
    }
  }
});

test("200 nodes and 260 edges lay out, with edges across boundaries drawn straight", () => {
  const nodes = Array.from({ length: 200 }, (_, index) => node(`D1.${index + 1}`));
  // Groups of ten, each in a boundary of its own, as a large repository's processes. Most
  // edges cross boundaries: given to dagre 3.1.3, they make it throw (diagram-layout.js).
  for (let index = 0; index < 200; index += 1) {
    if (index % 10 !== 0) nodes[index].group = `D1.${index - (index % 10) + 1}`;
    else nodes[index].kind = "boundary";
  }

  const leaves = nodes.filter((each) => each.kind !== "boundary").map((each) => each.id);
  const edges = Array.from({ length: 260 }, (_, index) =>
    edge(leaves[index % leaves.length], leaves[(index * 7 + 3) % leaves.length]),
  ).filter(({ from, to }) => from !== to);
  const cache = new Map();
  const big = diagram(nodes, edges);

  const laid = layoutDiagram(big, dagre, cache);
  assert.equal(laid.nodes.length + laid.groups.length, 200);
  assert.ok([...laid.nodes, ...laid.groups].every(finite));
  assert.equal(laid.edges.length, edges.length);
  assert.ok(laid.edges.every(({ points }) => points.length >= 2));

  // An edge across boundaries is drawn straight; one inside a boundary follows dagre's route,
  // which starts and ends on the cards' borders with points between.
  const group = new Map(nodes.map((each) => [each.id, each.group]));
  const across = laid.edges.filter(({ edge }) => group.get(edge.from) !== group.get(edge.to));
  const inside = laid.edges.filter(({ edge }) => group.get(edge.from) === group.get(edge.to));
  assert.ok(across.length > 100 && inside.length > 0, `${across.length} and ${inside.length}`);
  assert.ok(across.every(({ points }) => points.length === 2));
  assert.ok(inside.every(({ points, axis }) => points.length > 2 || axis));
});

test("a flow's steps read top to bottom even where no edge joins them", () => {
  const steps = ["D1.1", "D1.2", "D1.3"].map((id) => node(id));
  const laid = layoutDiagram(diagram(steps, [], { kind: "flow" }), dagre, new Map());
  const ys = steps.map(({ id }) => laid.byId.get(id).y);
  assert.ok(ys[0] < ys[1] && ys[1] < ys[2], `${ys}`);
  assert.equal(laid.edges.length, 0, "the layout's own edges are not drawn");
});

test("in a wide pane a flow's steps wind in rows, and one that is no chain reads down", () => {
  const steps = Array.from({ length: 6 }, (_, index) => node(`D1.${index + 1}`));
  const chain = steps.slice(1).map(({ id }, index) => edge(steps[index].id, id));
  const few = (count) => {
    const some = diagram(steps.slice(0, count), chain.slice(0, count - 1), { kind: "flow" });

    return layoutDiagram(some, dagre, new Map(), true);
  };
  const cache = new Map();
  const wide = layoutDiagram(diagram(steps, chain, { kind: "flow" }), dagre, cache, true);
  const at = (laid, index) => laid.byId.get(`D1.${index}`);
  const rows = new Set(wide.nodes.map(({ y }) => y));
  assert.ok(rows.size > 1 && rows.size < 6, `${rows.size} rows`);
  assert.ok(at(wide, 1).x < at(wide, 2).x, "the first row goes right");
  assert.ok(at(wide, 5).x > at(wide, 6).x, "and the next one back");
  assert.ok(wide.width > wide.height);
  assert.equal(rows.size, 2, "two full rows of three");
  assert.deepEqual([wide.arrangement, few(4).arrangement], ["rows", "rows"]);
  assert.equal(new Set(few(4).nodes.map(({ y }) => y)).size, 2, "four steps, two by two");

  // The same diagram in a narrow pane is not the wide one's from the cache.
  const narrow = layoutDiagram(diagram(steps, chain, { kind: "flow" }), dagre, cache);
  assert.ok(at(narrow, 1).y < at(narrow, 2).y && at(narrow, 5).y < at(narrow, 6).y);

  // An edge over a step would run behind the cards of a row.
  const skips = [...chain, edge("D1.1", "D1.6")];
  const branched = layoutDiagram(diagram(steps, skips, { kind: "flow" }), dagre, new Map(), true);
  assert.ok(at(branched, 1).y < at(branched, 2).y && at(branched, 5).y < at(branched, 6).y);
});

test("a boundary's cards stand in the row or the column that shows the diagram larger", () => {
  // Boundaries one under another, each of a chain of `count` cards.
  const laidOut = (boundaries, count, isWide = true) => {
    const nodes = [];
    const edges = [];
    for (let at = 0; at < boundaries; at += 1) {
      const id = (index) => `D1.${at * 100 + index}`;
      nodes.push(node(id(1), { kind: "boundary" }));
      for (let index = 2; index < count + 2; index += 1) {
        nodes.push(node(id(index), { group: id(1) }));
        if (index > 2) edges.push(edge(id(index - 1), id(index)));
      }

      if (at > 0) edges.push(edge(`D1.${(at - 1) * 100 + 2}`, id(2)));
    }

    return layoutDiagram(diagram(nodes, edges), dagre, new Map(), isWide);
  };
  const beside = laidOut(3, 3, false);
  assert.equal(beside.byId.get("D1.2").x, beside.byId.get("D1.4").x, "columns in a narrow pane");
  assert.equal(beside.arrangement, "down");
  assert.equal(laidOut(3, 3).arrangement, "across");
  const few = laidOut(3, 3);
  assert.equal(few.byId.get("D1.2").y, few.byId.get("D1.4").y, "three side by side, thrice");
  const many = laidOut(1, 12);
  assert.ok(many.byId.get("D1.2").y !== many.byId.get("D1.13").y, "twelve would be too wide");
});

test("the ends of several lines on one side of a card are apart, in the order they lead", () => {
  const nodes = [
    node("D1.1", { kind: "boundary" }),
    node("D1.2", { group: "D1.1" }),
    ...["D1.3", "D1.4", "D1.5"].map((id) => node(id)),
  ];
  const edges = ["D1.3", "D1.4", "D1.5"].map((id) => edge("D1.2", id));
  const laid = layoutDiagram(diagram(nodes, edges), dagre, new Map());
  const ends = laid.edges
    .map(({ edge: { to }, points }) => ({ from: points[0].x, to: laid.byId.get(to).x }))
    .sort((a, b) => a.to - b.to);
  assert.ok(ends[1].from - ends[0].from > 30 && ends[2].from - ends[1].from > 30);
  const { x, width } = laid.byId.get("D1.2");
  assert.ok(
    ends.every(({ from }) => from > x && from < x + width),
    "all on the card",
  );
});

test("cross-boundary edges rank external nodes below their source boundary", () => {
  const nodes = [
    node("D1.1", { kind: "boundary" }),
    node("D1.2", { group: "D1.1" }),
    node("D1.3", { kind: "external" }),
  ];
  const laid = layoutDiagram(diagram(nodes, [edge("D1.2", "D1.3")]), dagre, new Map());
  const group = laid.byId.get("D1.1");
  const inner = laid.byId.get("D1.2");
  const ext = laid.byId.get("D1.3");
  assert.ok(inside(inner, group), "inner card stays inside its boundary");
  assert.ok(inner.y >= group.y + 24, "boundary reserves header space above its cards");
  assert.ok(group.y + group.height < ext.y, "external target is ranked below the boundary");
});

test("cross-boundary trace steps, deeply nested boundaries, lifted cycles, and empty diagrams lay out", () => {
  // Trace steps across different boundaries without explicit edges still read top to bottom.
  const traceNodes = [
    node("D1.1", { kind: "boundary" }),
    node("D1.2", { group: "D1.1" }),
    node("D1.3", { kind: "boundary" }),
    node("D1.4", { group: "D1.3" }),
    node("D1.5"),
  ];
  const trace = layoutDiagram(diagram(traceNodes, [], { kind: "flow" }), dagre, new Map());
  assert.ok(trace.byId.get("D1.2").y < trace.byId.get("D1.4").y);
  assert.ok(trace.byId.get("D1.4").y < trace.byId.get("D1.5").y);

  // 3-level nesting with cross-level lifted edges forming a cycle.
  const nestedNodes = [
    node("D1.1", { kind: "boundary" }),
    node("D1.2", { kind: "boundary", group: "D1.1" }),
    node("D1.3", { group: "D1.2" }),
    node("D1.4", { kind: "boundary" }),
    node("D1.5", { group: "D1.4" }),
  ];
  const nested = layoutDiagram(
    diagram(nestedNodes, [edge("D1.3", "D1.5"), edge("D1.5", "D1.3")]),
    dagre,
    new Map(),
  );
  assert.ok([...nested.nodes, ...nested.groups].every(finite));
  assert.ok(inside(nested.byId.get("D1.3"), nested.byId.get("D1.2")));
  assert.ok(inside(nested.byId.get("D1.2"), nested.byId.get("D1.1")));

  // Empty diagram lays out cleanly without NaN.
  const empty = layoutDiagram(diagram([], []), dagre, new Map());
  assert.equal(empty.nodes.length, 0);
  assert.equal(empty.groups.length, 0);
  assert.equal(empty.edges.length, 0);
});

test("search ranks a label that starts with the words, then one that holds them, then a summary", () => {
  const nodes = [
    node("D1.1", { label: "Store", summary: "keeps the run log" }),
    node("D1.2", { label: "Runner", summary: "starts agents" }),
    node("D1.3", { label: "Run log", summary: "" }),
    node("D1.4", { label: "Page", summary: "draws the run" }),
  ];
  assert.deepEqual(searchNodes(diagram(nodes), "RUN"), ["D1.2", "D1.3", "D1.1", "D1.4"]);
  assert.deepEqual(searchNodes(diagram(nodes), "log"), ["D1.3", "D1.1"]);
  assert.deepEqual(searchNodes(diagram(nodes), "  "), []);
});

test("a node no reference of which was found is unverified, and one gone is outdated", () => {
  const unverified = { path: "x.rs", state: "unverified" };
  const outdated = { ...found, state: "outdated" };
  assert.equal(nodeState(node("D1.1", { anchors: [] })), "unverified");
  assert.equal(nodeState(node("D1.1", { anchors: [unverified] })), "unverified");
  assert.equal(nodeState(node("D1.1", { anchors: [unverified, found] })), "found");
  assert.equal(nodeState(node("D1.1", { anchors: [found, outdated] })), "outdated");

  const nodes = [
    node("D1.1", { anchors: [unverified] }),
    node("D1.2", { anchors: [outdated] }),
    node("D1.3"),
  ];
  const dropped = { nodes: 2, edges: 1, groups: 0, shortened: 3, anchors: 0, replyCut: true };
  assert.deepEqual(diagramCounts(diagram(nodes, [], { dropped })), {
    total: 3,
    unverified: 1,
    outdated: 1,
    dropped: "Left out 2 nodes and 1 edge; 3 texts shortened; the reply was cut to its last 2 MiB",
  });
  assert.equal(diagramCounts(diagram(nodes)).dropped, null, "nothing was left out");
  assert.equal(
    droppedText({ nodes: 1, edges: 0, groups: 0, shortened: 0, anchors: 4, replyCut: false }),
    "Left out 1 node and 4 citations",
  );
  assert.equal(
    droppedText({ nodes: 0, edges: 0, groups: 0, shortened: 0, anchors: 1, replyCut: false }),
    "Left out 1 citation",
  );
});

test("the breadcrumb follows parent nodes up to the top level", () => {
  const top = diagram([node("D1.1")]);
  const middle = { ...diagram([node("D2.1")]), id: "D2", title: "Inside", parent: "D1.1" };
  const deep = { ...diagram([]), id: "D3", title: "Deeper", parent: "D2.1" };
  const analysis = { diagrams: [top, middle, deep] };
  assert.deepEqual(breadcrumb(analysis, deep), [
    { id: "D1", title: "System" },
    { id: "D2", title: "Inside" },
    { id: "D3", title: "Deeper" },
  ]);
  const orphan = { ...deep, parent: "D9.1" };
  assert.deepEqual(breadcrumb(analysis, orphan), [{ id: "D3", title: "Deeper" }]);
});

test("zoom stays within 25% and 200%, and no pan loses every node", () => {
  const laid = layoutDiagram(
    diagram([node("D1.1"), node("D1.2")], [edge("D1.1", "D1.2")]),
    dagre,
    new Map(),
  );
  const viewport = { width: 400, height: 300 };
  assert.equal(clampTransform(laid, viewport, { x: 0, y: 0, scale: 0.1 }).scale, ZOOM_MIN);
  assert.equal(clampTransform(laid, viewport, { x: 0, y: 0, scale: 9 }).scale, ZOOM_MAX);
  assert.equal(zoomAt({ x: 0, y: 0, scale: 1.5 }, 4, { x: 0, y: 0 }).scale, ZOOM_MAX);

  for (const scale of [ZOOM_MIN, 1, ZOOM_MAX]) {
    for (const [x, y] of [
      [-1e5, 0],
      [1e5, 1e5],
      [0, -1e5],
      [-1e5, -1e5],
    ]) {
      const kept = clampTransform(laid, viewport, { x, y, scale });
      const shown = laid.nodes.some((box) => {
        const cx = kept.x + (box.x + box.width / 2) * kept.scale;
        const cy = kept.y + (box.y + box.height / 2) * kept.scale;
        return cx >= 0 && cx <= viewport.width && cy >= 0 && cy <= viewport.height;
      });
      assert.ok(shown, `${scale} at ${x}, ${y}`);
    }
  }

  // A pan that keeps a node in view is left alone.
  const fitted = fitTransform(laid, viewport);
  assert.deepEqual(clampTransform(laid, viewport, fitted), fitted);
  assert.ok(fitted.scale <= 1, "a small diagram is not blown up");
});

test("a resized pane keeps its middle there, and a diagram shown whole stays whole", () => {
  const positioned = { width: 800, height: 400 };
  const from = { width: 1000, height: 600 };
  const to = { width: 500, height: 700 };
  const moved = resizedTransform(positioned, from, to, { x: -40, y: 30, scale: 0.75 });
  assert.deepEqual(moved, { x: -290, y: 80, scale: 0.75 });

  // Shown whole at full size in the wide pane: half the size, and still centred, in the narrow.
  const whole = resizedTransform(positioned, from, to, { x: 100, y: 100, scale: 1 });
  assert.deepEqual(whole, { x: 0, y: 225, scale: 0.625 });
});

test("zooming about a point keeps that point still", () => {
  const before = { x: 10, y: 20, scale: 1 };
  const after = zoomAt(before, 2, { x: 110, y: 70 });
  // The diagram point under (110, 70) was (100, 50); at zoom 2 it is drawn at the same place.
  assert.deepEqual(after, { x: -90, y: -30, scale: 2 });
});

test("the arrows move to the nearest node that way, and nowhere past the last", () => {
  const box = (id, x, y) => ({ id, x, y, width: 10, height: 10 });
  // B right of A, C below A, D far right and a little down.
  const boxes = [box("A", 0, 0), box("B", 100, 0), box("C", 0, 100), box("D", 300, 40)];
  assert.equal(nearestNode(boxes, "A", "ArrowRight"), "B");
  assert.equal(nearestNode(boxes, "A", "ArrowDown"), "C");
  assert.equal(nearestNode(boxes, "B", "ArrowRight"), "D");
  assert.equal(nearestNode(boxes, "B", "ArrowLeft"), "A");
  assert.equal(nearestNode(boxes, "A", "ArrowLeft"), null);
  assert.equal(nearestNode(boxes, "A", "ArrowUp"), null);
  assert.equal(nearestNode(boxes, null, "ArrowRight"), "A", "from no node, the first");
});

test("a node's notes are those on the code its found references point at", () => {
  const lines = (start, end) => ({ path: "src/a.rs", target: "lines", lines: { start, end } });
  const notes = [
    { id: "N1", ...lines(1, 2) },
    { id: "N2", ...lines(5, 6) },
    { id: "N3", path: "src/a.rs", target: "file" },
    { id: "N4", path: "src", target: "folder" },
    { id: "N5", path: "src/ab.rs", target: "file" },
    // On the whole repository, which would put it on every node.
    { id: "N6", path: "", target: "folder" },
  ];
  const ids = (anchors) => notesOn(notes, anchors).map((note) => note.id);
  assert.deepEqual(ids([{ ...lines(2, 4), state: "found" }]), ["N1", "N3", "N4"]);
  assert.deepEqual(ids([{ path: "src/a.rs", target: "file", state: "outdated" }]), [
    "N1",
    "N2",
    "N3",
    "N4",
  ]);
  assert.deepEqual(ids([{ path: "src", target: "folder", state: "found" }]), [
    "N1",
    "N2",
    "N3",
    "N4",
    "N5",
  ]);
  assert.deepEqual(
    ids([{ path: "src/a.rs", state: "unverified" }]),
    [],
    "an unverified one points at nothing",
  );
  assert.equal(anchorPlace(lines(3, 3)), "src/a.rs:3");
  assert.equal(anchorPlace({ path: "src", target: "folder" }), "src/");
});

test("a layout is kept per diagram and run, and each call gives that call's nodes", () => {
  // A dagre that counts its layouts, so the test sees whether one ran again.
  let layouts = 0;
  const counting = { ...dagre, layout: (graph) => (layouts += 1) && dagre.layout(graph) };
  const at = (line) => ({ path: "src/a.rs", target: "lines", lines: { start: line, end: line } });
  const before = diagram([node("D1.1", { anchors: [{ ...at(2), state: "found" }] })]);
  const cache = new Map();
  const first = layoutDiagram(before, counting, cache);

  // The next read placed the reference where its code moved: same run, new lines.
  const after = diagram([node("D1.1", { anchors: [{ ...at(9), state: "found" }] })]);
  const second = layoutDiagram(after, counting, cache);
  assert.equal(layouts, 1, "not laid out again");
  assert.equal(second.byId.get("D1.1").node.anchors[0].lines.start, 9, "the new node");
  assert.equal(second.byId.get("D1.1").x, first.byId.get("D1.1").x, "where it was");

  layoutDiagram({ ...after, run: "R2" }, counting, cache);
  assert.equal(layouts, 2, "a new run is laid out");
  assert.equal(cache.size, 1, "a new run replaces the prior run's cached layout");
});

test("an update under the same run lays the diagram out again when its shape changed", () => {
  let layouts = 0;
  const counting = { ...dagre, layout: (graph) => (layouts += 1) && dagre.layout(graph) };
  const cache = new Map();
  const three = [node("D1.1"), node("D1.2"), node("D1.3")];
  layoutDiagram(diagram(three, [edge("D1.1", "D1.2")]), counting, cache);

  // An update keeps the run: it adds a node, and swaps one edge for another, so the count of
  // edges stays and a cached route would be drawn for the wrong edge.
  const updated = diagram([...three, node("D1.4")], [edge("D1.1", "D1.3")]);
  const laid = layoutDiagram(updated, counting, cache);
  assert.equal(layouts, 2, "laid out again");
  assert.ok(laid.byId.get("D1.4").width > 0, "the added node has a box");
  const same = diagram([...three, node("D1.4")], [edge("D1.1", "D1.3")]);
  layoutDiagram(same, counting, cache);
  assert.equal(layouts, 2, "the same shape is not laid out again");

  // The same nodes and as many edges, one of them another: its route is not the old one's.
  const swapped = diagram([...three, node("D1.4")], [edge("D1.2", "D1.4")]);
  layoutDiagram(swapped, counting, cache);
  assert.equal(layouts, 3, "an edge changed");
});

test("a flow with nested boundaries and an edge beside a step lays out", () => {
  // The case where a weightless step edge beside the real one made dagre 3.1.3 throw.
  const boundary = (id, group) => node(id, { kind: "boundary", group });
  const nodes = [
    node("D1.1"),
    boundary("D1.2"),
    node("D1.3", { group: "D1.2" }),
    node("D1.4", { group: "D1.2" }),
    boundary("D1.5"),
    boundary("D1.6", "D1.5"),
    node("D1.7", { group: "D1.6" }),
  ];
  const edges = [edge("D1.7", "D1.4"), edge("D1.3", "D1.4")];
  const laid = layoutDiagram(diagram(nodes, edges, { kind: "flow" }), dagre, new Map());
  assert.ok([...laid.nodes, ...laid.groups].every(finite));
  assert.ok(laid.byId.get("D1.3").y < laid.byId.get("D1.4").y, "the steps in order");
});

test("an arrow from a boundary goes to what lies that way of it, not to the first card", () => {
  const box = (id, x) => ({ id, x, y: 0, width: 100, height: 50 });
  // Card A far left, boundary G holding card C, card B right of G.
  const positioned = {
    nodes: [box("A", -400), box("C", 20), box("B", 400)],
    groups: [{ ...box("G", 0), width: 300, height: 120 }],
  };
  assert.equal(arrowTarget(positioned, "G", "ArrowRight"), "B");
  assert.equal(arrowTarget(positioned, "G", "ArrowLeft"), "C", "its own card, nearer than A");
  assert.equal(arrowTarget(positioned, "B", "ArrowLeft"), "G", "a boundary is reached too");
});

test("a failed analysis run says why, and one that stored its diagrams says nothing", () => {
  const run = (status, entries, problem = null) => ({ status, entries, problem });
  assert.equal(runProblem(run("ended", [], "the analysis was empty")), "the analysis was empty");
  const failed = [{ kind: "started" }, { kind: "failed", error: "the agent exited: no key" }];
  assert.equal(runProblem(run("failed", failed)), "the agent exited: no key");
  assert.equal(runProblem(run("failed", [])), "The analysis run failed.");
  assert.equal(runProblem(run("ended", [{ kind: "ended" }])), null);
  assert.equal(runProblem(run("running", [])), null);
});

// A reference to lines `start` to `end` of `path`, found unless `state` says otherwise.
const cite = (start, end, state = "found", path = "src/a.rs") => ({
  path,
  target: "lines",
  lines: { start, end },
  state,
});

test("innermost picks the smallest range on the line, then the deepest, then the first", () => {
  const at = (depth, start, end, name) => ({ ...cite(start, end), depth, name });
  const name = (anchors, line) => innermost(anchors, line)?.name ?? null;
  const wide = at(2, 1, 10, "wide and deep");
  const narrow = at(0, 3, 4, "narrow at the top");
  assert.equal(name([wide, narrow], 3), "narrow at the top", "depth never beats a smaller range");
  assert.equal(name([wide, narrow], 5), "wide and deep");
  assert.equal(name([wide, narrow], 11), null, "past every range");

  const equal = [at(0, 3, 4, "top"), at(2, 3, 4, "deepest"), at(1, 3, 4, "deeper")];
  assert.equal(name(equal, 3), "deepest", "equal ranges: the diagram deepest under the top");
  assert.equal(name([at(1, 3, 4, "first"), at(1, 3, 4, "second")], 4), "first");

  const disjoint = [at(0, 1, 2, "one"), at(0, 4, 5, "two")];
  assert.equal(name(disjoint, 2), "one");
  assert.equal(name(disjoint, 4), "two");
  assert.equal(name(disjoint, 3), null, "between two ranges");

  const unverified = { ...at(0, 3, 3, "unverified"), state: "unverified" };
  const file = { path: "src/a.rs", target: "file", state: "found", depth: 3, name: "file" };
  assert.equal(name([wide, unverified, file], 3), "wide and deep", "only placed line references");
  const outdated = { ...at(0, 3, 3, "outdated"), state: "outdated" };
  assert.equal(name([wide, outdated], 3), "outdated", "an outdated range is at its last lines");
});

// An analysis of src/a.rs: an Architecture diagram with a boundary around a component, a Data
// diagram whose one node cites line 2 twice, and a flow of two steps.
function markedAnalysis() {
  const arch = diagram([
    node("D1.1", { label: "Server", anchors: [cite(1, 8)] }),
    node("D1.2", { label: "Parser", group: "D1.1", anchors: [cite(2, 4)] }),
    node("D1.3", { label: "Gone", anchors: [cite(6, 6, "unverified")] }),
    node("D1.4", { label: "Old", anchors: [cite(9, 12, "outdated")] }),
    node("D1.5", { label: "Elsewhere", anchors: [cite(1, 20, "found", "src/b.rs")] }),
  ]);
  const userFlow = {
    ...diagram([node("D2.1", { label: "Token", anchors: [cite(2, 3), cite(2, 2)] })]),
    id: "D2",
    kind: "user_flow",
    title: "User Flow",
  };
  const flow = {
    ...diagram([
      node("D3.1", { label: "Read", anchors: [cite(5, 5)] }),
      node("D3.2", { label: "Parse", anchors: [cite(2, 2), cite(7, 7)] }),
    ]),
    id: "D3",
    kind: "flow",
    title: "Load",
  };

  return { diagrams: [arch, userFlow, flow] };
}

test("a file's marks: the innermost Architecture node per line, its chip on its first line", () => {
  const marks = fileMarks(markedAnalysis(), "src/a.rs", 10);
  const shown = (index) => {
    const mark = marks.get(index);
    const chip = mark.chip && [mark.chip.label, ...mark.chip.others.map((other) => other.label)];
    return [mark.nodeId, mark.outdated, chip];
  };
  assert.deepEqual(shown(0), ["D1.1", false, ["Server"]]);
  // The Data node is smaller on lines 2 and 3, but the Architecture node wins them. The chip
  // names each other diagram once, the Data one though it cites line 2 twice.
  assert.deepEqual(shown(1), ["D1.2", false, ["Parser", "Token", "Parse"]]);
  assert.deepEqual(shown(2), ["D1.2", false, null], "no chip after the first line");
  assert.deepEqual(shown(4), ["D1.1", false, null], "back in the boundary: no second chip");
  assert.deepEqual(shown(5), ["D1.1", false, null], "an unverified reference draws nothing");
  assert.deepEqual(shown(8), ["D1.4", true, ["Old"]], "outdated, at its last lines");
  assert.equal(marks.has(10), false, "nothing past the end of a shortened file");
  assert.equal(marks.size, 10);
  assert.equal(marks.get(1).step, null, "no step numbers while no flow is open");

  assert.deepEqual([...fileMarks(markedAnalysis(), "src/a.rs", 1).keys()], [0]);
  assert.equal(fileMarks(markedAnalysis(), "src/a.rs", 0).size, 0, "an empty file");
  assert.equal(fileMarks(null, "src/a.rs", 10).size, 0, "no analysis");
  assert.equal(fileMarks(markedAnalysis(), "src/c.rs", 10).size, 0, "a file no node cites");
});

test("an outer node whose first line an inner one wins has its chip where it first shows", () => {
  const analysis = {
    diagrams: [
      diagram([
        node("D1.1", { label: "Server", anchors: [cite(2, 10)] }),
        node("D1.2", { label: "Header", anchors: [cite(2, 3)] }),
      ]),
    ],
  };
  const marks = fileMarks(analysis, "src/a.rs", 12);
  assert.equal(marks.get(1).chip.label, "Header");
  assert.equal(marks.get(3).nodeId, "D1.1");
  assert.equal(marks.get(3).chip?.label, "Server", "on line 4, the first it shows");
  assert.equal(marks.get(4).chip, null);

  // Without the inner node, line 4 is the same node's with no chip: the row's key must tell
  // the two apart, or the row keeps what it drew and the chip never shows (code-view.js,
  // `decorateRow`).
  const server = node("D1.1", { label: "Server", anchors: [cite(2, 10)] });
  const before = fileMarks({ diagrams: [diagram([server])] }, "src/a.rs", 12);
  assert.equal(before.get(3).chip, null);
  assert.notEqual(before.get(3).key, marks.get(3).key, "a chip changes the row's key");
  assert.equal(before.get(4).key, marks.get(4).key, "a row drawn the same keeps its key");
});

test("of equal ranges, the node of the diagram deeper under the top shows", () => {
  const analysis = markedAnalysis();

  // A diagram under Server, whose one node cites exactly Server's lines.
  const child = {
    ...diagram([node("D4.1", { label: "Inside", anchors: [cite(1, 8)] })]),
    id: "D4",
    title: "Server, deeper",
    parent: "D1.1",
  };
  analysis.diagrams.push(child);
  const marks = fileMarks(analysis, "src/a.rs", 10);
  assert.equal(marks.get(0).nodeId, "D4.1");
  assert.deepEqual(
    marks.get(0).chip.others.map((other) => other.nodeId),
    ["D1.1"],
    "the top diagram's node is behind +1",
  );
  assert.equal(marks.get(1).nodeId, "D1.2", "the smaller range still wins");
});

test("a line only another kind covers shows that node, and an open flow numbers its steps", () => {
  const analysis = markedAnalysis();
  analysis.diagrams[0].nodes = [];
  const marks = fileMarks(analysis, "src/a.rs", 10);
  // Line 2: the Data node's and the flow's one-line references tie, and the first in the file
  // wins; the flow is the other diagram.
  assert.equal(marks.get(1).nodeId, "D2.1");
  assert.deepEqual(
    marks.get(1).chip.others.map((other) => other.diagramId),
    ["D3"],
  );
  assert.equal(marks.get(4).nodeId, "D3.1", "line 5: only the flow covers it");
  assert.equal(marks.get(4).chip.label, "Read");

  const open = fileMarks(analysis, "src/a.rs", 10, { openDiagramId: "D3" });
  const steps = [...open].filter(([, mark]) => mark.step !== null);
  assert.deepEqual(
    steps.map(([index, mark]) => [index, mark.step]),
    [
      [1, 2],
      [4, 1],
    ],
    "each step on its first reference's first line; Parse's second reference has none",
  );
  assert.notEqual(open.get(1).key, marks.get(1).key, "a step changes the row's key");
  const other = fileMarks(analysis, "src/a.rs", 10, { openDiagramId: "D2" });
  assert.equal(other.get(1).step, null, "no step numbers while another diagram is open");
});

test("a step whose first reference is past the end of a shortened file is numbered at its next", () => {
  const flow = {
    ...diagram([node("D3.1", { label: "Read", anchors: [cite(30, 31), cite(4, 4)] })]),
    id: "D3",
    kind: "flow",
  };
  const marks = fileMarks({ diagrams: [flow] }, "src/a.rs", 10, { openDiagramId: "D3" });
  assert.equal(marks.get(3).step, 1);
});

test("the node at a code line is in the diagram given, by its lines, else by its whole file", () => {
  const [arch, data] = markedAnalysis().diagrams;
  assert.equal(nodeAtLine(arch, "src/a.rs", 3), "D1.2");
  assert.equal(nodeAtLine(arch, "src/a.rs", 6), "D1.1");
  assert.equal(nodeAtLine(data, "src/a.rs", 6), null, "never a node of another diagram");
  assert.equal(nodeAtLine(arch, "src/a.rs", 30), null);

  const folder = { path: "src", target: "folder", state: "found" };
  const whole = diagram([
    node("D1.1", { kind: "boundary", anchors: [folder] }),
    node("D1.2", { group: "D1.1", anchors: [{ ...folder, path: "src/a.rs", target: "file" }] }),
    node("D1.3", { anchors: [cite(2, 2)] }),
  ]);
  assert.equal(nodeAtLine(whole, "src/a.rs", 2), "D1.3");
  assert.equal(nodeAtLine(whole, "src/a.rs", 5), "D1.2", "the node of the whole file");
  assert.equal(nodeAtLine(whole, "src/b.rs", 1), null, "a folder rings nothing");
});

test("a flow's question is 1 to 300 characters once trimmed, each emoji one", () => {
  for (const text of ["", "   \n"]) assert.match(checkFlowQuestion(text), /Ask a question/);
  assert.equal(checkFlowQuestion("  How is a note sent?  "), null);
  // 600 UTF-16 code units: 300 characters, as the route counts them.
  assert.equal(checkFlowQuestion("😀".repeat(300)), null);
  assert.match(checkFlowQuestion(`${"😀".repeat(300)}a`), /at most 300 characters, not 301/);
});

// ---- The change map (touched) -------------------------------------------------------------

// A changed file as ui/patch.js reads it, with hunks of the given old-side ranges.
const changed = (path, status, ranges = []) => ({
  path,
  status,
  binary: false,
  added: 0,
  removed: 0,
  hunks: ranges.map(([oldStart, oldCount]) => ({
    header: `@@ -${oldStart},${oldCount} @@`,
    oldStart,
    oldCount,
    newStart: oldStart,
    newCount: oldCount,
    lines: [],
  })),
});
const lines = (path, start, end, state = "found") => ({
  path,
  target: "lines",
  lines: { start, end },
  snippet: "",
  state,
});
const whole = (path, target = "file", state = "found") => ({ path, target, state });
const analysisOf = (...diagrams) => ({ diagrams });

test("a node is touched when a hunk's old side overlaps its lines, not one line further", () => {
  // Lines 10 to 12; a hunk's old side runs from oldStart to oldStart + oldCount - 1.
  const cited = node("D1.1", { anchors: [lines("src/a.rs", 10, 12)] });
  const at = (oldStart, oldCount) => {
    const file = changed("src/a.rs", "modified", [[oldStart, oldCount]]);
    return touched(analysisOf(diagram([cited])), [file]).nodes.has("D1.1");
  };
  assert.equal(at(8, 3), true, "the hunk's last line is the anchor's first");
  assert.equal(at(12, 4), true, "the hunk's first line is the anchor's last");
  assert.equal(at(7, 3), false, "ends the line before");
  assert.equal(at(13, 2), false, "starts the line after");
  assert.equal(at(11, 0), false, "an old side of no lines overlaps nothing");

  // The anchor was placed against the old side: a hunk whose new side alone lands on the
  // anchor's lines touches nothing.
  const shifted = changed("src/a.rs", "modified", [[30, 2]]);
  shifted.hunks[0].newStart = 10;
  assert.equal(touched(analysisOf(diagram([cited])), [shifted]).nodes.has("D1.1"), false);
  const hunk = { oldStart: 12, oldCount: 1 };
  assert.equal(nodeTouchesHunk(cited, changed("src/a.rs", "modified"), hunk), true);
  assert.equal(nodeTouchesHunk(cited, changed("src/b.rs", "modified"), hunk), false);
});

test("a whole file is touched by any hunk; a folder, an outdated or unverified anchor never", () => {
  const nodes = [
    node("D1.1", { anchors: [whole("src/a.rs")] }),
    node("D1.2", { anchors: [whole("src", "folder")] }),
    node("D1.3", { anchors: [lines("src/a.rs", 1, 40, "outdated")] }),
    node("D1.4", { anchors: [{ path: "src/a.rs", state: "unverified" }] }),
  ];
  const result = touched(analysisOf(diagram(nodes)), [changed("src/a.rs", "modified", [[5, 2]])]);
  assert.deepEqual([...result.nodes], ["D1.1"]);
  assert.deepEqual(result.unmapped, []);
});

test("only Architecture diagrams are touched, at the top level and below", () => {
  const cites = (id) => node(id, { anchors: [whole("src/a.rs")] });
  const bare = (id) => node(id, { anchors: [] });
  const analysis = analysisOf(
    diagram([cites("D1.1")]),
    diagram([cites("D2.1"), bare("D2.2")], [edge("D2.1", "D2.2")], { id: "D2", parent: "D1.1" }),
    diagram([cites("D3.1"), bare("D3.2")], [edge("D3.1", "D3.2")], { id: "D3", kind: "flow" }),
    diagram([cites("D4.1")], [], { id: "D4", kind: "user_flow" }),
  );
  const result = touched(analysis, [changed("src/a.rs", "modified", [[1, 1]])]);
  assert.deepEqual([...result.nodes], ["D1.1", "D2.1"]);
  assert.deepEqual([...result.near], ["D2.2"]);
});

test("a changed file only a Trace or User Flow node covers is not on the map", () => {
  const analysis = analysisOf(
    diagram([node("D1.1", { anchors: [] })]),
    diagram([node("D2.1", { anchors: [whole("src/a.rs")] })], [], { id: "D2", kind: "flow" }),
    diagram([node("D3.1", { anchors: [whole("src/b.rs")] })], [], { id: "D3", kind: "user_flow" }),
  );
  const result = touched(analysis, [
    changed("src/a.rs", "modified", [[1, 1]]),
    changed("src/b.rs", "modified", [[1, 1]]),
  ]);
  assert.deepEqual(result.unmapped, ["src/a.rs", "src/b.rs"]);
});

test("an added file is not on the map, even inside a folder a node covers", () => {
  const analysis = analysisOf(
    diagram([
      node("D1.1", { anchors: [whole("src", "folder")] }),
      node("D1.2", { anchors: [whole("src/new.rs")] }),
    ]),
  );
  const files = [
    changed("src/new.rs", "added", [[0, 0]]),
    changed("src/old.rs", "modified", [[1, 1]]),
    changed("docs/a.md", "modified", [[1, 1]]),
    changed("srcx/a.rs", "modified", [[1, 1]]),
  ];
  const result = touched(analysis, files);
  assert.deepEqual(result.unmapped, ["src/new.rs", "docs/a.md", "srcx/a.rs"]);
  assert.deepEqual([...result.nodes], [], "an added file touches no node, and a folder none");
});

test("a deleted file touches every node citing it, with hunks or none", () => {
  const analysis = analysisOf(
    diagram([
      node("D1.1", { anchors: [lines("src/a.rs", 90, 95)] }),
      node("D1.2", { anchors: [lines("src/b.bin", 1, 1, "outdated")] }),
      node("D1.3", { anchors: [{ path: "src/a.rs", state: "unverified" }] }),
    ]),
  );

  // A hunk deleting lines 1 to 3 of a file whose cited lines were further down.
  const deleted = changed("src/a.rs", "deleted", [[1, 3]]);
  deleted.hunks[0].newCount = 0;
  const binary = { ...changed("src/b.bin", "deleted"), binary: true };
  const result = touched(analysis, [deleted, binary]);
  assert.deepEqual([...result.nodes], ["D1.1", "D1.2"]);
  assert.deepEqual(result.unmapped, []);
  assert.equal(nodeTouchesHunk(analysis.diagrams[0].nodes[0], deleted, null), true);
});

test("near is one edge away either way, never two, and never a touched node", () => {
  const ids = ["D1.1", "D1.2", "D1.3", "D1.4", "D1.5"];
  const nodes = ids.map((id) => node(id, { anchors: [] }));
  nodes[0].anchors = [whole("src/a.rs")];
  nodes[1].anchors = [whole("src/a.rs")];
  const edges = [
    edge("D1.1", "D1.2"),
    edge("D1.3", "D1.1"),
    edge("D1.2", "D1.4"),
    edge("D1.4", "D1.5"),
  ];
  const result = touched(analysisOf(diagram(nodes, edges)), [
    changed("src/a.rs", "modified", [[1, 1]]),
  ]);
  assert.deepEqual([...result.nodes].sort(), ["D1.1", "D1.2"]);
  assert.deepEqual([...result.near].sort(), ["D1.3", "D1.4"]);
});

test("no analysis touches nothing, and every changed file is not on the map", () => {
  const result = touched(null, [changed("src/a.rs", "modified", [[1, 1]])]);
  assert.deepEqual([result.nodes.size, result.near.size, result.unmapped], [0, 0, ["src/a.rs"]]);
});

test("touched matches a line-by-line model, and near never holds a touched node", () => {
  for (let seed = 1; seed <= 300; seed += 1) {
    const next = random(seed);
    const paths = ["a", "b", "c"];
    const nodes = Array.from({ length: 2 + next(6) }, (_, index) => {
      const anchors = Array.from({ length: next(3) }, () => {
        const path = paths[next(paths.length)];
        const state = ["found", "found", "outdated", "unverified"][next(4)];
        if (next(4) === 0) return whole(path, "file", state);

        const start = 1 + next(20);

        return lines(path, start, start + next(4), state);
      });
      return node(`D1.${index + 1}`, { anchors });
    });
    const edges = Array.from({ length: next(8) }, () => {
      const from = next(nodes.length);
      const to = (from + 1 + next(nodes.length - 1)) % nodes.length;
      return edge(nodes[from].id, nodes[to].id);
    });
    const files = paths
      .filter(() => next(2) === 0)
      .map((path) => {
        const status = ["modified", "modified", "added", "deleted"][next(4)];
        const ranges = Array.from({ length: next(3) }, () => [1 + next(24), next(4)]);
        return changed(path, status, ranges);
      });
    const result = touched(analysisOf(diagram(nodes, edges)), files);

    // The model: a found anchor on lines touches a modified file's hunk when some line is on
    // both, a found whole file any change of its file, and any placed anchor a deleted file.
    const covers = (anchor, file, hunk) => {
      if (anchor.state === "unverified" || anchor.path !== file.path) return false;
      if (file.status === "deleted") return true;
      if (file.status === "added" || anchor.state !== "found") return false;
      if (anchor.target === "file") return true;
      if (!hunk) return false;

      for (let line = hunk.oldStart; line < hunk.oldStart + hunk.oldCount; line += 1) {
        if (anchor.lines.start <= line && line <= anchor.lines.end) return true;
      }

      return false;
    };
    const hits = (each) =>
      files.some((file) =>
        each.anchors.some((anchor) =>
          file.hunks.length
            ? file.hunks.some((hunk) => covers(anchor, file, hunk))
            : covers(anchor, file, null),
        ),
      );
    const expected = nodes.filter(hits).map((each) => each.id);
    assert.deepEqual([...result.nodes].sort(), expected.sort(), `seed ${seed}`);
    for (const id of result.near) {
      assert.equal(result.nodes.has(id), false, `seed ${seed}: ${id} is touched and near`);
      const linked = edges.some(
        (each) =>
          (each.from === id && result.nodes.has(each.to)) ||
          (each.to === id && result.nodes.has(each.from)),
      );
      assert.ok(linked, `seed ${seed}: ${id} is near no touched node`);
    }

    for (const each of edges) {
      for (const [one, other] of [
        [each.from, each.to],
        [each.to, each.from],
      ]) {
        if (result.nodes.has(one) && !result.nodes.has(other)) {
          assert.ok(result.near.has(other), `seed ${seed}: ${other} is one edge from ${one}`);
        }
      }
    }
  }
});

test("wrapLines breaks on word boundaries and ellipsises overflow on the final line", () => {
  assert.deepEqual(wrapLines("", 20, 2), []);
  assert.deepEqual(wrapLines("Short summary", 20, 2), ["Short summary"]);
  assert.deepEqual(wrapLines("Streams tool calls from the agent", 20, 2), [
    "Streams tool calls",
    "from the agent",
  ]);
  const long = wrapLines(
    "Handles incoming HTTP requests and routes them to the worker pool",
    22,
    2,
  );
  assert.equal(long.length, 2);
  assert.ok(long[0].length <= 22 && long[1].length <= 22);
  assert.ok(long[1].endsWith("…"));
  // A word longer than a line is cut with "…", on whichever line it falls.
  assert.deepEqual(wrapLines("Reads tokio::runtime::Handle::current_thread_scheduler", 29, 2), [
    "Reads",
    "tokio::runtime::Handle::curr…",
  ]);
  // Wide letters fill a line sooner.
  assert.deepEqual(wrapLines("WWWW WWWW WWWW", 10, 2), ["WWWW", "WWWW…"]);
  assert.deepEqual(wrapLines("設定を読む 保存する", 10, 2), ["設定を読む", "保存する"]);
  assert.deepEqual(wrapLines("Reads tokio::runtime::Handle::current now", 12, 3), [
    "Reads",
    "tokio::runt…",
    "now",
  ]);
});

test("labelled intra-level edges receive finite labelPos from dagre", () => {
  const nodes = [node("D1.1"), node("D1.2")];
  const laid = layoutDiagram(
    diagram(nodes, [{ from: "D1.1", to: "D1.2", label: "dispatches run", anchor: null }]),
    dagre,
    new Map(),
  );
  const pos = laid.edges[0].labelPos;
  assert.ok(pos && Number.isFinite(pos.x) && Number.isFinite(pos.y), "labelPos is finite");
});

// A small seeded generator (mulberry32), so a failing case is the same on every run.
function random(seed) {
  let state = seed;
  return (below) => {
    state = (state + 0x6d2b79f5) | 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;

    return ((t ^ (t >>> 14)) >>> 0) % below;
  };
}

test("a line cut at an emoji draws no U+FFFD", () => {
  const [line] = wrapLines("😀😀😀😀😀😀", 4, 1);
  assert.ok(line.isWellFormed(), line);
  assert.ok(line.endsWith("…"), line);
});

test("reserved Object.prototype node ids lay out without polluting Object.prototype", () => {
  const nodes = [node("pollutedProp"), node("__proto__"), node("constructor"), node("toString")];
  const laid = layoutDiagram(
    diagram(nodes, [
      { from: "pollutedProp", to: "__proto__", label: "a", anchor: null },
      { from: "pollutedProp", to: "__proto__", label: "b", anchor: null },
      { from: "constructor", to: "toString", label: "c", anchor: null },
    ]),
    dagre,
    new Map(),
  );
  assert.equal({}.pollutedProp, undefined);
  assert.deepEqual(Object.keys(Object.prototype), []);
  for (const n of nodes) {
    const box = laid.nodes.find((entry) => entry.node.id === n.id);
    assert.ok(box && Number.isFinite(box.x) && Number.isFinite(box.y), `box for ${n.id}`);
  }
});

test("the nodes a run changes are looked for in the diagram given, not the one drawn", () => {
  const nodeOf = (id, path) => ({ id, anchors: [{ path, state: "found", target: "file" }] });
  const output = [{ type: "diff", path: "src/new.rs" }];
  const run = { entries: [{ kind: "tool", id: "t1", title: "Edit", output }] };
  const { liveNodes } = diagramHighlight({
    view: { change: null, drawn: { diagram: { nodes: [nodeOf("old", "src/new.rs")] } } },
    body: { addEventListener() {} },
    runs: { liveRuns: () => [run] },
    isPanning: () => false,
  });
  const next = { nodes: [nodeOf("a", "src/new.rs"), nodeOf("b", "src/other.rs")] };
  assert.deepEqual([...liveNodes(next)], ["a"]);
});

test("a map label is cut by the room its letters take, not by their number", () => {
  assert.equal(fitLabel("settings persistence", 20), "settings persistence");
  assert.equal(fitLabel("settings persistence", 19), "settings persisten…");
  assert.equal(fitLabel("User Settings Store", 19), "User Settings Store");
  assert.equal(fitLabel("SETTINGS PERSISTENCE", 19), "SETTINGS PERSIST…");
  assert.equal(fitLabel("W".repeat(18), 19), `${"W".repeat(9)}…`);
  assert.equal(fitLabel("設定".repeat(8), 19), `${"設定".repeat(4)}設…`);
  assert.equal(fitLabel("𠀀".repeat(18), 19), `${"𠀀".repeat(9)}…`);
});

test("an edge's pill is as wide as its label's letters", () => {
  assert.deepEqual(edgeLabel(" calls "), { text: "calls", width: 46 });
  assert.equal(edgeLabel("設定を読む").width, 76);
  assert.ok(edgeLabel("ЧИТАЕТ И ПИШЕТ НАСТРОЙКИ").width > edgeLabel("читает и пишет").width);
});

test("the part of a diagram near a file holds its nodes and what they are joined to", () => {
  const at = (id, path, more = {}) => ({
    ...node(id),
    anchors: [{ path, state: "found", target: "file" }],
    ...more,
  });
  const edge = (from, to) => ({ from, to, label: "", anchor: null });
  const some = diagram(
    [
      { ...node("core"), anchors: [{ path: "src", state: "found", target: "folder" }] },
      at("page", "ui/page.js"),
      at("shell", "src/shell.rs"),
      at("site", "src/site.rs", { group: "core" }),
      at("hub", "src/hub.rs", { group: "core" }),
      at("alone", "src/alone.rs"),
      at("docs", "docs", { anchors: [{ path: "docs", state: "found", target: "folder" }] }),
      at("lost", "src/lost.rs", {
        anchors: [{ path: "src/lost.rs", state: "unverified", target: "file" }],
      }),
    ],
    [edge("page", "site"), edge("shell", "site"), edge("site", "hub"), edge("shell", "docs")],
  );
  const idsOf = (part) => part.diagram.nodes.map(({ id }) => id);

  const part = nearPart(some, "src/site.rs");
  assert.deepEqual([...part.own], ["site"]);
  assert.deepEqual(idsOf(part), ["page", "shell", "site", "hub"]);
  assert.equal(part.diagram.edges.length, 3);
  assert.notEqual(part.key, nearPart(some, "src/hub.rs").key);

  // By the folder of a card, but not by a boundary's, nor by a reference not found.
  assert.deepEqual(idsOf(nearPart(some, "docs/design.md")), ["shell", "docs"]);
  assert.equal(nearPart(some, "src/other.rs"), null);
  assert.equal(nearPart(some, "src/lost.rs"), null);
  assert.equal(nearPart(some, "src/alone.rs"), null);
  assert.equal(nearPart({ ...some, kind: "flow" }, "src/site.rs"), null);

  // What leads to the file's node is over it, side by side, and what it leads to under it.
  const laid = layoutPart(part);
  const box = (id) => laid.byId.get(id);
  assert.equal(box("page").y, box("shell").y);
  assert.ok(box("page").x + NODE_WIDTH < box("shell").x);
  assert.ok(box("page").y + NODE_HEIGHT < box("site").y);
  assert.ok(box("site").y + NODE_HEIGHT < box("hub").y);
  assert.deepEqual(laid.groups, []);
  assert.ok(laid.nodes.every(({ x, width }) => x >= 0 && x + width <= laid.width));
});

test("a diagram read whole beside the code still is in a wider pane, laid out for that", () => {
  const nodes = ["a", "b", "c", "d", "e", "f"].map((id, index) =>
    node(id, { group: index < 3 ? "left" : "right" }),
  );
  const joined = [
    ["a", "b"],
    ["b", "c"],
    ["c", "d"],
    ["d", "e"],
    ["e", "f"],
  ];
  const some = diagram(
    [node("left"), node("right"), ...nodes],
    joined.map(([from, to]) => ({ from, to, label: "", anchor: null })),
  );
  const shown = [false, true].map((isWide) =>
    shownBeside(layoutDiagram(some, dagre, new Map(), isWide), isWide),
  );
  assert.ok(shown[0] > 0.7 && shown[1] > 0.7, JSON.stringify(shown));
});
