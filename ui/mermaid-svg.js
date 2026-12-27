// What the drawings of a Mermaid diagram share: SVG elements, built node by node and never from
// text read as markup.

import { written } from "./unseen.js";

const SVG_NS = "http://www.w3.org/2000/svg";
// How many arrowheads were drawn: each has an id of its own, one page holding many diagrams.
let markers = 0;

export function svgEl(tag, attrs = {}, text = "") {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [name, value] of Object.entries(attrs)) node.setAttribute(name, String(value));
  if (text) node.textContent = written(text, true);

  return node;
}

// The empty drawing named `label`, whose view is the box at `x`, `y`.
export function drawing(label, { x, y, width, height }) {
  return svgEl("svg", {
    class: "md-mermaid-svg",
    viewBox: `${x} ${y} ${width} ${height}`,
    width,
    height,
    role: "img",
    "aria-label": label,
  });
}

// An arrowhead for the end of a line, or for its start: the `marker`, and the `url` a line
// names it by.
export function arrowhead(atStart = false) {
  markers += 1;
  const id = `md-arrow-${markers}`;
  const marker = svgEl("marker", {
    id,
    viewBox: "0 0 10 10",
    refX: atStart ? 1.5 : 8.5,
    refY: 5,
    markerWidth: 7,
    markerHeight: 7,
    orient: "auto",
  });
  const d = atStart ? "M 9 1.5 L 0 5 L 9 8.5 z" : "M 0 1.5 L 9 5 L 0 8.5 z";
  marker.append(svgEl("path", { d, class: "md-mermaid-arrow" }));

  return { marker, url: `url(#${id})` };
}

// Appends `lines` to `parent` as one text, its middle at `cx`, `cy`.
export function appendCenteredText(parent, lines, cx, cy, className, lineHeight) {
  const startY = cy - ((lines.length - 1) * lineHeight) / 2;
  const text = svgEl("text", {
    x: cx,
    y: startY,
    class: className,
    "text-anchor": "middle",
    "dominant-baseline": "central",
  });
  lines.forEach((line, i) => {
    text.append(svgEl("tspan", { x: cx, dy: i === 0 ? 0 : lineHeight }, line));
  });
  parent.append(text);
}
