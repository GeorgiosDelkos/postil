// Pure SVG construction primitives for the codebase architecture map (`ui/diagram-view.js`).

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

export function arrowMarkers() {
  const defs = svgEl("defs");
  const variants = [
    ["map-arrow", "map-arrow"],
    ["map-arrow-accent", "map-arrow map-arrow-accent"],
    ["map-arrow-map", "map-arrow map-arrow-map"],
  ];
  for (const [id, cls] of variants) {
    const marker = svgEl("marker", "", {
      id,
      viewBox: "0 0 10 10",
      refX: "8",
      refY: "5",
      markerWidth: "7",
      markerHeight: "7",
      orient: "auto-start-reverse",
    });
    marker.append(svgEl("path", cls, { d: "M 1.5 1.8 L 8.5 5 L 1.5 8.2 L 3.4 5 z" }));
    defs.append(marker);
  }

  return defs;
}

// Smooths multi-point dagre routes with quadratic curves through segment midpoints, and
// curves two-point cross-boundary edges gently along their dominant axis so they read softly.
export function edgePath(points) {
  if (points.length === 2) {
    const [a, b] = points;
    const dx = b.x - a.x;
    const dy = b.y - a.y;
    if (Math.abs(dy) >= Math.abs(dx)) {
      const bend = Math.min(Math.abs(dy) * 0.45, 72) * (dy >= 0 ? 1 : -1);

      return `M${a.x} ${a.y} C${a.x} ${a.y + bend} ${b.x} ${b.y - bend} ${b.x} ${b.y}`;
    }

    const bend = Math.min(Math.abs(dx) * 0.45, 72) * (dx >= 0 ? 1 : -1);

    return `M${a.x} ${a.y} C${a.x + bend} ${a.y} ${b.x - bend} ${b.y} ${b.x} ${b.y}`;
  }

  if (points.length < 2) {
    return points.map((point, index) => `${index ? "L" : "M"}${point.x} ${point.y}`).join(" ");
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

// Minimal 12x12 stroke micro-icon for a node's kind, centred at (x, y).
export function kindIcon(kind, x, y) {
  const g = svgEl("g", "map-node-icon", { transform: `translate(${x} ${y})` });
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
