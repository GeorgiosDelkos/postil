// Draws a flowchart or state diagram as SVG.

import { layoutFlowchart } from "./mermaid-layout.js";
import { appendCenteredText, arrowhead, drawing, svgEl } from "./mermaid-svg.js";
import { longest } from "./mermaid-text.js";

// The free room around the diagram.
const PAD = 16;

export function renderFlowchartSvg(parsed, dagre) {
  const { boxes, routes } = layoutFlowchart(parsed, dagre);
  const frames = new Map(
    parsed.subgraphs
      .filter((subgraph) => subgraph.nodes.size > 0)
      .map((subgraph) => [subgraph, groupBox(subgraph, boxes)]),
  );
  const groups = [...frames.values()];
  for (const route of routes) route.points = betweenFrames(route, frames);

  const points = routes.flatMap((route) => route.points);
  const area = boundsOf([...boxes.values(), ...groups], points);
  if (!Number.isFinite(area.x)) return null;

  const svg = drawing("Mermaid flowchart diagram", {
    x: Math.floor(area.x - PAD),
    y: Math.floor(area.y - PAD),
    width: Math.max(120, Math.ceil(area.width + PAD * 2)),
    height: Math.max(80, Math.ceil(area.height + PAD * 2)),
  });
  const end = arrowhead();
  const start = arrowhead(true);
  const defs = svgEl("defs");
  defs.append(end.marker, start.marker);
  svg.append(defs);

  for (const group of groups) svg.append(groupNode(group));
  for (const route of routes) {
    if (route.points.length < 2) continue;

    svg.append(edgeLine(route, start.url, end.url));
    if (route.edge.label) svg.append(edgeLabel(route));
  }

  for (const node of parsed.nodes.values()) svg.append(nodeShape(node, boxes.get(node.id)));

  return svg;
}

// The smallest box around `boxes` and `points`.
function boundsOf(boxes, points = []) {
  let left = Infinity;
  let top = Infinity;
  let right = -Infinity;
  let bottom = -Infinity;
  const include = (x, y) => {
    left = Math.min(left, x);
    top = Math.min(top, y);
    right = Math.max(right, x);
    bottom = Math.max(bottom, y);
  };
  for (const box of boxes) {
    include(box.x, box.y);
    include(box.x + box.width, box.y + box.height);
  }

  for (const point of points) include(point.x, point.y);

  return { x: left, y: top, width: right - left, height: bottom - top };
}

// The frame of `subgraph`: around its nodes, with room for its title above them.
function groupBox(subgraph, boxes) {
  const inside = boundsOf([...subgraph.nodes].map((id) => boxes.get(id)));

  return {
    title: subgraph.title,
    x: inside.x - 14,
    y: inside.y - 28,
    width: inside.width + 28,
    height: inside.height + 42,
  };
}

// The points of `route`, cut at the frame of the subgraph its edge comes from or goes to.
function betweenFrames({ edge, points }, frames) {
  const cut = cutAt(points, frames.get(edge.toGroup));

  return cutAt(cut.toReversed(), frames.get(edge.fromGroup)).toReversed();
}

// `points` up to where they enter `frame`, to stay inside it; all of them when there is no
// frame, or when they never leave it.
function cutAt(points, frame) {
  if (!frame) return points;

  const right = frame.x + frame.width;
  const bottom = frame.y + frame.height;
  const last = points.findLastIndex(
    ({ x, y }) => x < frame.x || x > right || y < frame.y || y > bottom,
  );
  if (last === -1 || last === points.length - 1) return points;

  // How far along the line from the last point outside to the next, inside, it is within the
  // frame's sides, then within its top and bottom: the later of the two is where it enters.
  const from = points[last];
  const to = points[last + 1];
  const enters = (start, end, low, high) => {
    if (start < low) return (low - start) / (end - start);

    return start > high ? (high - start) / (end - start) : 0;
  };
  const along = Math.max(
    enters(from.x, to.x, frame.x, right),
    enters(from.y, to.y, frame.y, bottom),
  );
  const entry = { x: from.x + (to.x - from.x) * along, y: from.y + (to.y - from.y) * along };

  return [...points.slice(0, last + 1), entry];
}

function groupNode({ title, x, y, width, height }) {
  const group = svgEl("g", { class: "md-mermaid-subgraph" });
  group.append(
    svgEl("rect", { x, y, width, height, rx: 8 }),
    svgEl("text", { x: x + 10, y: y + 17, class: "md-mermaid-sg-title" }, title),
  );

  return group;
}

// The line of an edge, with the arrowheads it has; `start` and `end` are their addresses.
function edgeLine({ edge, points }, start, end) {
  const style = edge.style === "solid" ? "" : ` ${edge.style}`;
  const attrs = { d: smoothPath(points), class: `md-mermaid-edge${style}` };
  if (edge.arrow !== "none") attrs["marker-end"] = end;
  if (edge.arrow === "both") attrs["marker-start"] = start;

  return svgEl("path", attrs);
}

// A path through two or more `points`, its corners rounded.
function smoothPath(points) {
  const parts = [`M ${points[0].x} ${points[0].y}`];
  for (let i = 1; i < points.length - 1; i += 1) {
    const middleX = (points[i].x + points[i + 1].x) / 2;
    const middleY = (points[i].y + points[i + 1].y) / 2;
    parts.push(`Q ${points[i].x} ${points[i].y} ${middleX} ${middleY}`);
  }

  const last = points.at(-1);
  parts.push(`L ${last.x} ${last.y}`);

  return parts.join(" ");
}

function edgeLabel({ edge, labelX, labelY }) {
  const lines = edge.label.split("\n");
  const width = longest(lines) * 6.6 + 12;
  const height = lines.length * 14 + 6;
  const group = svgEl("g", { class: "md-mermaid-edge-label" });
  group.append(
    svgEl("rect", { x: labelX - width / 2, y: labelY - height / 2, width, height, rx: 4 }),
  );
  appendCenteredText(group, lines, labelX, labelY, "md-mermaid-edge-text", 14);

  return group;
}

function nodeShape(node, box) {
  const group = svgEl("g", { class: `md-mermaid-node shape-${node.shape}` });
  group.append(...outline(node.shape, box));
  if (node.label) {
    appendCenteredText(group, node.label.split("\n"), box.cx, box.cy, "md-mermaid-label", 15);
  }

  return group;
}

// The elements that draw a node of `shape` in its box.
function outline(shape, { x, y, width, height, cx, cy }) {
  const right = x + width;
  const bottom = y + height;
  switch (shape) {
    case "dot":
      return [svgEl("circle", { cx, cy, r: 7, class: "md-mermaid-dot" })];
    case "endDot":
      return [
        svgEl("circle", { cx, cy, r: 9, class: "md-mermaid-end-outer" }),
        svgEl("circle", { cx, cy, r: 5, class: "md-mermaid-dot" }),
      ];
    case "diamond":
      return [svgEl("polygon", { points: `${cx},${y} ${right},${cy} ${cx},${bottom} ${x},${cy}` })];
    case "circle":
      return [svgEl("circle", { cx, cy, r: Math.min(width, height) / 2 })];
    case "cylinder": {
      const rx = width / 2;
      const ry = 7;
      const arc = `A ${rx} ${ry} 0 0 1`;
      const d = `M ${x} ${y + ry} ${arc} ${right} ${y + ry} L ${right} ${bottom - ry} ${arc} ${x} ${bottom - ry} Z`;

      return [
        svgEl("path", { d }),
        svgEl("ellipse", { cx, cy: y + ry, rx, ry, class: "md-mermaid-cyl-top" }),
      ];
    }
    case "subroutine":
      return [
        svgEl("rect", { x, y, width, height, rx: 5 }),
        svgEl("line", { x1: x + 8, y1: y, x2: x + 8, y2: bottom }),
        svgEl("line", { x1: right - 8, y1: y, x2: right - 8, y2: bottom }),
      ];
    case "stadium":
      return [svgEl("rect", { x, y, width, height, rx: height / 2 })];
    default:
      return [svgEl("rect", { x, y, width, height, rx: shape === "round" ? 10 : 5 })];
  }
}
