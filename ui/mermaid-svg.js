// What the drawings of a Mermaid diagram share: SVG elements, built node by node and never from
// text read as markup.

const SVG_NS = "http://www.w3.org/2000/svg";

export function svgEl(tag, attrs = {}, text = "") {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v !== undefined && v !== null) node.setAttribute(k, String(v));
  }

  if (text) node.textContent = text;

  return node;
}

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
    const tspan = svgEl("tspan", { x: cx, dy: i === 0 ? 0 : lineHeight }, line);
    text.append(tspan);
  });
  parent.append(text);
}
