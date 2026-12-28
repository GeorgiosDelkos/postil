// Pure SVG construction primitives for the codebase architecture map (`ui/diagram-view.js`).

import { curveOf } from "./diagram.js";

const SVG = "http://www.w3.org/2000/svg";

export function svgEl(tag, className, attributes = {}) {
  const node = document.createElementNS(SVG, tag);
  if (className) node.setAttribute("class", className);
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);

  return node;
}

export function svgText(className, x, y, text) {
  const node = svgEl("text", className, { x, y });
  node.textContent = text;
  return node;
}

// What the parts of a diagram draw with, by the kind of a node: the arrow that ends an edge, the
// halo round an orb, and the light on a card from above. map.css gives each its kind's ink.
export function mapDefs() {
  const defs = svgEl("defs");
  for (const kind of ["component", "store", "external", "boundary", "touched"]) {
    const arrow = svgEl("marker", `map-arrow kind-${kind}`, {
      id: `map-arrow-${kind}`,
      viewBox: "0 0 10 10",
      refX: "8",
      refY: "5",
      markerWidth: "9",
      markerHeight: "9",
      markerUnits: "userSpaceOnUse",
      orient: "auto-start-reverse",
    });
    arrow.append(svgEl("path", "", { d: "M 1 1.4 L 9 5 L 1 8.6 L 3 5 z" }));

    const halo = svgEl("radialGradient", `map-halo kind-${kind}`, { id: `map-halo-${kind}` });
    halo.append(
      svgEl("stop", "map-halo-core", { offset: "0.3" }),
      svgEl("stop", "map-halo-mid", { offset: "0.6" }),
      svgEl("stop", "map-halo-edge", { offset: "1" }),
    );

    const light = { id: `map-sheen-${kind}`, x1: "0", y1: "0", x2: "0.35", y2: "1" };
    const sheen = svgEl("linearGradient", `map-sheen kind-${kind}`, light);
    sheen.append(
      svgEl("stop", "map-sheen-top", { offset: "0" }),
      svgEl("stop", "map-sheen-end", { offset: "1" }),
    );
    defs.append(arrow, halo, sheen);
  }

  return defs;
}

// The colours of an edge between two kinds: the ink of the kind it leaves, turning into the ink of
// the one it enters, from `a` to `b`.
export function edgeInk(id, [fromKind, toKind], a, b) {
  const ink = svgEl("linearGradient", "map-edge-ink", {
    id,
    gradientUnits: "userSpaceOnUse",
    x1: a.x,
    y1: a.y,
    x2: b.x,
    y2: b.y,
  });
  ink.append(
    svgEl("stop", `kind-${fromKind}`, { offset: "0.15" }),
    svgEl("stop", `kind-${toKind}`, { offset: "0.85" }),
  );

  return ink;
}

// The path of an edge through `points`: the curve of one across boundaries, which has the `axis` it
// bends along (diagram.js, `curveOf`), and dagre's route smoothed with quadratic curves through
// the middles of its segments.
export function edgePath(points, axis) {
  if (axis) {
    const [a, c, d, b] = curveOf(points, axis);

    return `M${a.x} ${a.y} C${c.x} ${c.y} ${d.x} ${d.y} ${b.x} ${b.y}`;
  }

  const parts = [`M${points[0].x} ${points[0].y}`];
  for (let index = 1; index < points.length - 1; index += 1) {
    const current = points[index];
    const next = points[index + 1];
    const midX = (current.x + next.x) / 2;
    const midY = (current.y + next.y) / 2;
    parts.push(`Q${current.x} ${current.y} ${midX} ${midY}`);
  }

  const last = points[points.length - 1];
  parts.push(`L${last.x} ${last.y}`);

  return parts.join(" ");
}

// The 12x12 stroke icon of a node's kind, drawn at 14 px with its top left at (x, y).
export function kindIcon(kind, x, y) {
  const g = svgEl("g", "map-node-icon", {
    transform: `translate(${x} ${y}) scale(${14 / 12})`,
  });
  if (kind === "store") {
    g.append(
      svgEl("ellipse", "", { cx: 6, cy: 3, rx: 4.5, ry: 1.8 }),
      svgEl("path", "", { d: "M1.5 3v6c0 1 2 1.8 4.5 1.8s4.5-.8 4.5-1.8V3" }),
      svgEl("path", "", { d: "M1.5 6c0 1 2 1.8 4.5 1.8s4.5-.8 4.5-1.8" }),
    );
  } else if (kind === "external") {
    g.append(
      svgEl("path", "", { d: "M7.5 1.8h2.7v2.7M10.2 1.8L5.6 6.4" }),
      svgEl("path", "", {
        d: "M9.5 6.8v2.2a1.2 1.2 0 0 1-1.2 1.2H3A1.2 1.2 0 0 1 1.8 9V3.7A1.2 1.2 0 0 1 3 2.5h2.2",
      }),
    );
  } else if (kind === "boundary") {
    g.append(
      svgEl("path", "", { d: "M6 1.8L10.8 4.4 6 7 1.2 4.4z" }),
      svgEl("path", "", { d: "M1.2 7.2L6 9.8l4.8-2.6" }),
    );
  } else {
    g.append(
      svgEl("rect", "", { x: 1.8, y: 1.8, width: 8.4, height: 8.4, rx: 2 }),
      svgEl("path", "", { d: "M4.5 6h3M6 4.5v3" }),
    );
  }
  return g;
}
