// Where the nodes and edges of a flowchart or state diagram go.

import { longest } from "./mermaid-text.js";

function measureNode(node) {
  if (node.shape === "dot") return { width: 18, height: 18 };
  if (node.shape === "endDot") return { width: 22, height: 22 };

  const lines = node.label.split("\n");
  const maxChars = Math.max(4, longest(lines));
  let width = Math.max(76, Math.min(240, Math.ceil(maxChars * 7.4 + 28)));
  let height = Math.max(34, lines.length * 16 + 18);
  if (node.shape === "diamond") {
    width = Math.ceil(width * 1.25);
    height = Math.ceil(height * 1.35);
  } else if (node.shape === "circle") {
    const d = Math.max(width, height, 48);
    width = d;
    height = d;
  } else if (node.shape === "cylinder") {
    height += 12;
  }

  return { width, height };
}

// The largest flowchart laid out by dagre, on the page's one thread: its time grows much faster
// than the graph (1.3 s for 310 nodes, 36 s for 1,200, measured 2026-12-08). Past it, a block
// of Markdown anyone wrote (an issue, a memory) is drawn with the simple layout below.
const DAGRE_MAX_NODES = 150;
const DAGRE_MAX_EDGES = 400;

// The room the label of `edge` takes on its line.
function measureEdge(edge) {
  if (!edge.label) return { width: 0, height: 0 };

  const lines = edge.label.split("\n");

  return { width: longest(lines) * 6.6 + 16, height: lines.length * 14 + 8 };
}

// A box of `size` with its middle at `cx`, `cy`.
function boxAt(cx, cy, { width, height }) {
  return { x: cx - width / 2, y: cy - height / 2, width, height, cx, cy };
}

// Where the parts of `parsed` go: `boxes`, a box per node id, and `routes`, the points of each
// edge and the middle of its label.
export function layoutFlowchart(parsed, dagre) {
  const small = parsed.nodes.size <= DAGRE_MAX_NODES && parsed.edges.length <= DAGRE_MAX_EDGES;
  if (small && dagre?.graphlib?.Graph && dagre?.layout) {
    try {
      return dagreLayout(parsed, dagre);
    } catch {
      // dagre rejects some unusual graphs: the simple layout takes any.
    }
  }

  return simpleLayout(parsed);
}

function dagreLayout(parsed, dagre) {
  const graph = new dagre.graphlib.Graph({ compound: false, multigraph: true });
  graph.setGraph({
    rankdir: parsed.direction,
    nodesep: 32,
    ranksep: 44,
    edgesep: 18,
    marginx: 20,
    marginy: 20,
  });
  graph.setDefaultEdgeLabel(() => ({}));

  // dagre knows each node by a key (`n0`, `n1`, ...), not by its id: the vendored graphlib keeps
  // its nodes and edges in plain `{}` objects, where an id like `__proto__`, `constructor` or
  // `toString` can pollute `Object.prototype`.
  const keys = new Map();
  for (const node of parsed.nodes.values()) {
    const key = `n${keys.size}`;
    keys.set(node.id, key);
    graph.setNode(key, measureNode(node));
  }

  parsed.edges.forEach((edge, i) => {
    const label = { ...measureEdge(edge), labelpos: "c" };
    graph.setEdge(keys.get(edge.from), keys.get(edge.to), label, `e${i}`);
  });
  dagre.layout(graph);

  const boxes = new Map();
  for (const [id, key] of keys) {
    const placed = graph.node(key);
    boxes.set(id, boxAt(placed.x, placed.y, placed));
  }

  const routes = parsed.edges.map((edge, i) => {
    const placed = graph.edge({ v: keys.get(edge.from), w: keys.get(edge.to), name: `e${i}` });

    return { edge, points: placed.points ?? [], labelX: placed.x, labelY: placed.y };
  });

  return { boxes, routes };
}

// The layout without dagre: the nodes in one row or column, and straight edges between them.
function simpleLayout(parsed) {
  const horizontal = parsed.direction === "LR" || parsed.direction === "RL";
  const boxes = new Map();
  let next = 20;
  for (const node of parsed.nodes.values()) {
    const size = measureNode(node);
    const x = horizontal ? next : 20;
    const y = horizontal ? 20 : next;
    boxes.set(node.id, boxAt(x + size.width / 2, y + size.height / 2, size));
    next += (horizontal ? size.width : size.height) + 44;
  }

  const routes = parsed.edges.map((edge) => {
    const from = boxes.get(edge.from);
    const to = boxes.get(edge.to);

    return {
      edge,
      points: [
        { x: from.cx, y: from.cy },
        { x: to.cx, y: to.cy },
      ],
      labelX: (from.cx + to.cx) / 2,
      labelY: (from.cy + to.cy) / 2,
    };
  });

  return { boxes, routes };
}
