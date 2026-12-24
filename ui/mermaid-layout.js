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

export function layoutFlowchart(parsed, dagre) {
  const boxes = new Map();
  const routes = [];
  const sizes = new Map();
  for (const node of parsed.nodes.values()) {
    sizes.set(node.id, measureNode(node));
  }

  const small = parsed.nodes.size <= DAGRE_MAX_NODES && parsed.edges.length <= DAGRE_MAX_EDGES;
  if (small && dagre?.graphlib?.Graph && dagre?.layout) {
    try {
      const g = new dagre.graphlib.Graph({ compound: false, multigraph: true });
      g.setGraph({
        rankdir: parsed.direction,
        nodesep: 32,
        ranksep: 44,
        edgesep: 18,
        marginx: 20,
        marginy: 20,
      });
      g.setDefaultEdgeLabel(() => ({}));

      // Map every raw node id to an opaque index key (`n0`, `n1`, ...) before passing it to
      // dagre's graphlib: vendored graphlib stores node/edge maps on plain `{}` objects, so raw
      // ids like `__proto__`, `constructor`, or `toString` can pollute `Object.prototype`.
      const dagreIds = new Map();
      const dagreId = (raw) => {
        let key = dagreIds.get(raw);
        if (key === undefined) {
          key = `n${dagreIds.size}`;
          dagreIds.set(raw, key);
        }
        return key;
      };
      for (const node of parsed.nodes.values()) {
        const size = sizes.get(node.id);
        g.setNode(dagreId(node.id), { width: size.width, height: size.height });
      }

      parsed.edges.forEach((edge, i) => {
        const labelLines = edge.label ? edge.label.split("\n") : [];
        const lw = edge.label ? longest(labelLines) * 6.6 + 16 : 0;
        const lh = edge.label ? labelLines.length * 14 + 8 : 0;
        g.setEdge(
          dagreId(edge.from),
          dagreId(edge.to),
          { width: lw, height: lh, labelpos: "c" },
          `e${i}`,
        );
      });
      dagre.layout(g);
      for (const node of parsed.nodes.values()) {
        const pos = g.node(dagreId(node.id));
        boxes.set(node.id, {
          x: pos.x - pos.width / 2,
          y: pos.y - pos.height / 2,
          width: pos.width,
          height: pos.height,
          cx: pos.x,
          cy: pos.y,
        });
      }

      parsed.edges.forEach((edge, i) => {
        const data = g.edge({ v: dagreId(edge.from), w: dagreId(edge.to), name: `e${i}` });
        routes.push({
          edge,
          points: data?.points ?? [],
          labelX: data?.x,
          labelY: data?.y,
        });
      });

      return { boxes, routes };
    } catch {
      // Fall through to simple grid layout if dagre rejects an unusual graph shape.
    }
  }

  // Fallback layout when dagre is not available, or the graph is past its limit.
  const horizontal = parsed.direction === "LR" || parsed.direction === "RL";
  let cursor = 20;
  for (const node of parsed.nodes.values()) {
    const size = sizes.get(node.id);
    const x = horizontal ? cursor : 20;
    const y = horizontal ? 20 : cursor;
    boxes.set(node.id, {
      x,
      y,
      width: size.width,
      height: size.height,
      cx: x + size.width / 2,
      cy: y + size.height / 2,
    });
    cursor += (horizontal ? size.width : size.height) + 44;
  }

  for (const edge of parsed.edges) {
    const a = boxes.get(edge.from);
    const b = boxes.get(edge.to);
    if (!a || !b) continue;

    routes.push({
      edge,
      points: [
        { x: a.cx, y: a.cy },
        { x: b.cx, y: b.cy },
      ],
      labelX: (a.cx + b.cx) / 2,
      labelY: (a.cy + b.cy) / 2,
    });
  }

  return { boxes, routes };
}
