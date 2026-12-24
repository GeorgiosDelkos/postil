// Draws a flowchart or state diagram as SVG.

import { layoutFlowchart } from "./mermaid-layout.js";
import { appendCenteredText, svgEl } from "./mermaid-svg.js";
import { longest } from "./mermaid-text.js";

let svgIdCounter = 0;

function smoothPath(points) {
  if (points.length === 0) return "";
  if (points.length === 1) return `M ${points[0].x} ${points[0].y}`;

  if (points.length === 2) {
    return `M ${points[0].x} ${points[0].y} L ${points[1].x} ${points[1].y}`;
  }

  let d = `M ${points[0].x} ${points[0].y}`;
  for (let i = 1; i < points.length - 1; i += 1) {
    const mx = (points[i].x + points[i + 1].x) / 2;
    const my = (points[i].y + points[i + 1].y) / 2;
    d += ` Q ${points[i].x} ${points[i].y} ${mx} ${my}`;
  }

  const last = points[points.length - 1];
  d += ` L ${last.x} ${last.y}`;

  return d;
}

export function renderFlowchartSvg(parsed, dagre) {
  const { boxes, routes } = layoutFlowchart(parsed, dagre);
  const markerId = `md-arrow-${(svgIdCounter += 1)}`;
  const startMarkerId = `md-arrow-start-${svgIdCounter}`;

  // Compute bounding box including subgraphs and edge points
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  const expand = (x, y) => {
    if (x < minX) minX = x;
    if (y < minY) minY = y;
    if (x > maxX) maxX = x;
    if (y > maxY) maxY = y;
  };
  for (const b of boxes.values()) {
    expand(b.x, b.y);
    expand(b.x + b.width, b.y + b.height);
  }

  for (const r of routes) {
    for (const pt of r.points) expand(pt.x, pt.y);
  }

  if (!Number.isFinite(minX)) return null;

  const sgRects = [];
  for (const sg of parsed.subgraphs) {
    let sx0 = Infinity;
    let sy0 = Infinity;
    let sx1 = -Infinity;
    let sy1 = -Infinity;
    for (const id of sg.nodes) {
      const b = boxes.get(id);
      if (!b) continue;

      sx0 = Math.min(sx0, b.x);
      sy0 = Math.min(sy0, b.y);
      sx1 = Math.max(sx1, b.x + b.width);
      sy1 = Math.max(sy1, b.y + b.height);
    }

    if (sx0 < Infinity) {
      const rect = {
        title: sg.title,
        x: sx0 - 14,
        y: sy0 - 28,
        width: sx1 - sx0 + 28,
        height: sy1 - sy0 + 42,
      };
      sgRects.push(rect);
      expand(rect.x, rect.y);
      expand(rect.x + rect.width, rect.y + rect.height);
    }
  }

  const pad = 16;
  const vbX = Math.floor(minX - pad);
  const vbY = Math.floor(minY - pad);
  const vbW = Math.max(120, Math.ceil(maxX - minX + pad * 2));
  const vbH = Math.max(80, Math.ceil(maxY - minY + pad * 2));

  const svg = svgEl("svg", {
    class: "md-mermaid-svg",
    viewBox: `${vbX} ${vbY} ${vbW} ${vbH}`,
    width: vbW,
    height: vbH,
    role: "img",
    "aria-label": "Mermaid flowchart diagram",
  });

  const defs = svgEl("defs");
  const marker = svgEl("marker", {
    id: markerId,
    viewBox: "0 0 10 10",
    refX: 8.5,
    refY: 5,
    markerWidth: 7,
    markerHeight: 7,
    orient: "auto",
  });
  marker.append(svgEl("path", { d: "M 0 1.5 L 9 5 L 0 8.5 z", class: "md-mermaid-arrow" }));
  const startMarker = svgEl("marker", {
    id: startMarkerId,
    viewBox: "0 0 10 10",
    refX: 1.5,
    refY: 5,
    markerWidth: 7,
    markerHeight: 7,
    orient: "auto",
  });
  startMarker.append(svgEl("path", { d: "M 9 1.5 L 0 5 L 9 8.5 z", class: "md-mermaid-arrow" }));
  defs.append(marker, startMarker);
  svg.append(defs);

  // 1. Subgraphs
  for (const sg of sgRects) {
    const g = svgEl("g", { class: "md-mermaid-subgraph" });
    g.append(
      svgEl("rect", {
        x: sg.x,
        y: sg.y,
        width: sg.width,
        height: sg.height,
        rx: 8,
      }),
      svgEl("text", { x: sg.x + 10, y: sg.y + 17, class: "md-mermaid-sg-title" }, sg.title),
    );
    svg.append(g);
  }

  // 2. Edges
  for (const r of routes) {
    if (r.points.length < 2) continue;

    const cls =
      r.edge.style === "dotted"
        ? "md-mermaid-edge dotted"
        : r.edge.style === "thick"
          ? "md-mermaid-edge thick"
          : "md-mermaid-edge";
    const attrs = { d: smoothPath(r.points), class: cls };
    if (r.edge.arrow === "end" || r.edge.arrow === "both") {
      attrs["marker-end"] = `url(#${markerId})`;
    }

    if (r.edge.arrow === "both") {
      attrs["marker-start"] = `url(#${startMarkerId})`;
    }

    svg.append(svgEl("path", attrs));

    if (r.edge.label) {
      const mid = r.points[Math.floor(r.points.length / 2)];
      const lx = r.labelX ?? mid.x;
      const ly = r.labelY ?? mid.y;
      const lines = r.edge.label.split("\n");
      const tw = longest(lines) * 6.6 + 12;
      const th = lines.length * 14 + 6;
      const lg = svgEl("g", { class: "md-mermaid-edge-label" });
      lg.append(
        svgEl("rect", {
          x: lx - tw / 2,
          y: ly - th / 2,
          width: tw,
          height: th,
          rx: 4,
        }),
      );
      appendCenteredText(lg, lines, lx, ly, "md-mermaid-edge-text", 14);
      svg.append(lg);
    }
  }

  // 3. Nodes
  for (const node of parsed.nodes.values()) {
    const b = boxes.get(node.id);
    if (!b) continue;

    const g = svgEl("g", { class: `md-mermaid-node shape-${node.shape}` });
    if (node.shape === "dot") {
      g.append(svgEl("circle", { cx: b.cx, cy: b.cy, r: 7, class: "md-mermaid-dot" }));
    } else if (node.shape === "endDot") {
      g.append(
        svgEl("circle", { cx: b.cx, cy: b.cy, r: 9, class: "md-mermaid-end-outer" }),
        svgEl("circle", { cx: b.cx, cy: b.cy, r: 5, class: "md-mermaid-dot" }),
      );
    } else if (node.shape === "diamond") {
      const pts = `${b.cx},${b.y} ${b.x + b.width},${b.cy} ${b.cx},${b.y + b.height} ${b.x},${b.cy}`;
      g.append(svgEl("polygon", { points: pts }));
    } else if (node.shape === "circle") {
      g.append(svgEl("circle", { cx: b.cx, cy: b.cy, r: Math.min(b.width, b.height) / 2 }));
    } else if (node.shape === "cylinder") {
      const rx = b.width / 2;
      const ry = 7;
      const topY = b.y + ry;
      const botY = b.y + b.height - ry;
      const d = `M ${b.x} ${topY} A ${rx} ${ry} 0 0 1 ${b.x + b.width} ${topY} L ${b.x + b.width} ${botY} A ${rx} ${ry} 0 0 1 ${b.x} ${botY} Z`;
      g.append(
        svgEl("path", { d }),
        svgEl("ellipse", { cx: b.cx, cy: topY, rx, ry, class: "md-mermaid-cyl-top" }),
      );
    } else {
      const rx = node.shape === "stadium" ? b.height / 2 : node.shape === "round" ? 10 : 5;
      g.append(svgEl("rect", { x: b.x, y: b.y, width: b.width, height: b.height, rx }));
      if (node.shape === "subroutine") {
        g.append(
          svgEl("line", { x1: b.x + 8, y1: b.y, x2: b.x + 8, y2: b.y + b.height }),
          svgEl("line", {
            x1: b.x + b.width - 8,
            y1: b.y,
            x2: b.x + b.width - 8,
            y2: b.y + b.height,
          }),
        );
      }
    }

    if (node.label) {
      appendCenteredText(g, node.label.split("\n"), b.cx, b.cy, "md-mermaid-label", 15);
    }

    svg.append(g);
  }

  return svg;
}
