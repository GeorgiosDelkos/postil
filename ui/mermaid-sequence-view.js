// Draws a sequence diagram as SVG.

import { appendCenteredText, svgEl } from "./mermaid-svg.js";
import { longest } from "./mermaid-text.js";

let svgIdCounter = 0;

export function renderSequenceSvg(parsed) {
  const markerId = `md-seq-arrow-${(svgIdCounter += 1)}`;
  const { participants, events } = parsed;
  const padX = 24;
  const headerH = 34;
  const topY = 16;

  // Measure participant boxes and spacing
  const widths = participants.map((p) => {
    const maxLine = Math.max(4, longest(p.label.split("\n")));
    return Math.max(88, Math.min(180, Math.ceil(maxLine * 7.4 + 24)));
  });
  const gap = 46;
  const centers = new Map();
  let curX = padX;
  participants.forEach((p, i) => {
    centers.set(p.id, curX + widths[i] / 2);
    curX += widths[i] + gap;
  });
  const totalW = Math.max(200, curX - gap + padX);

  // Assign vertical positions to events and track frames
  let curY = topY + headerH + 28;
  const laidEvents = [];
  const openFrames = [];
  const closedFrames = [];

  for (const ev of events) {
    if (ev.type === "frameStart") {
      const frame = { kind: ev.kind, label: ev.label, y0: curY - 10, dividers: [] };
      openFrames.push(frame);
      curY += 26;
    } else if (ev.type === "frameElse") {
      const top = openFrames.at(-1);
      if (top) top.dividers.push({ y: curY, label: ev.label });
      curY += 24;
    } else if (ev.type === "frameEnd") {
      const done = openFrames.pop();
      if (done) {
        done.y1 = curY + 4;
        closedFrames.push(done);
        curY += 16;
      }
    } else if (ev.type === "note") {
      const lines = ev.text.split("\n");
      const h = Math.max(28, lines.length * 15 + 12);
      laidEvents.push({ ...ev, y: curY, height: h });
      curY += h + 18;
    } else if (ev.type === "message") {
      const selfLoop = ev.from === ev.to;
      const lines = ev.text.split("\n");
      const textH = lines.length * 14;
      laidEvents.push({ ...ev, y: curY + textH, selfLoop });
      curY += textH + (selfLoop ? 42 : 28);
    }
  }

  while (openFrames.length > 0) {
    const done = openFrames.pop();
    done.y1 = curY;
    closedFrames.push(done);
  }

  const footerY = curY + 10;
  const totalH = footerY + headerH + 16;

  const svg = svgEl("svg", {
    class: "md-mermaid-svg",
    viewBox: `0 0 ${totalW} ${totalH}`,
    width: totalW,
    height: totalH,
    role: "img",
    "aria-label": "Mermaid sequence diagram",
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
  defs.append(marker);
  svg.append(defs);

  // 1. Frames (loop / alt / opt)
  for (const frame of closedFrames) {
    const fg = svgEl("g", { class: "md-mermaid-subgraph" });
    fg.append(
      svgEl("rect", {
        x: padX - 10,
        y: frame.y0,
        width: totalW - (padX - 10) * 2,
        height: Math.max(30, frame.y1 - frame.y0),
        rx: 6,
      }),
      svgEl(
        "text",
        { x: padX, y: frame.y0 + 15, class: "md-mermaid-sg-title" },
        frame.label ? `${frame.kind} [${frame.label}]` : frame.kind,
      ),
    );
    for (const div of frame.dividers) {
      fg.append(
        svgEl("line", {
          x1: padX - 10,
          y1: div.y,
          x2: totalW - (padX - 10),
          y2: div.y,
          class: "md-mermaid-edge dotted",
        }),
      );
      if (div.label) {
        fg.append(
          svgEl("text", { x: padX, y: div.y + 14, class: "md-mermaid-sg-title" }, `[${div.label}]`),
        );
      }
    }

    svg.append(fg);
  }

  // 2. Lifelines & participant header/footer boxes
  participants.forEach((p, i) => {
    const cx = centers.get(p.id);
    const w = widths[i];
    svg.append(
      svgEl("line", {
        x1: cx,
        y1: topY + headerH,
        x2: cx,
        y2: footerY,
        class: "md-mermaid-lifeline",
      }),
    );
    for (const y of [topY, footerY]) {
      const g = svgEl("g", { class: "md-mermaid-node shape-rect" });
      g.append(svgEl("rect", { x: cx - w / 2, y, width: w, height: headerH, rx: 6 }));
      appendCenteredText(g, p.label.split("\n"), cx, y + headerH / 2, "md-mermaid-label", 14);
      svg.append(g);
    }
  });

  // 3. Messages & Notes
  for (const ev of laidEvents) {
    if (ev.type === "note") {
      const xs = ev.targets.map((t) => centers.get(t)).filter((v) => v !== undefined);
      const minX = Math.min(...xs);
      const maxX = Math.max(...xs);
      const lines = ev.text.split("\n");
      const nw = Math.max(maxX - minX + 40, longest(lines) * 6.8 + 20);
      let nx = (minX + maxX) / 2 - nw / 2;
      if (ev.place === "left of") nx = minX - nw - 12;
      else if (ev.place === "right of") nx = maxX + 12;
      nx = Math.max(8, Math.min(totalW - nw - 8, nx));
      const ng = svgEl("g", { class: "md-mermaid-note" });
      ng.append(svgEl("rect", { x: nx, y: ev.y, width: nw, height: ev.height, rx: 4 }));
      appendCenteredText(ng, lines, nx + nw / 2, ev.y + ev.height / 2, "md-mermaid-edge-text", 14);
      svg.append(ng);
      continue;
    }

    const x1 = centers.get(ev.from);
    const x2 = centers.get(ev.to);
    const cls = ev.dashed ? "md-mermaid-edge dotted" : "md-mermaid-edge";
    if (ev.selfLoop) {
      const loopW = 34;
      const loopH = 22;
      svg.append(
        svgEl("path", {
          d: `M ${x1} ${ev.y} L ${x1 + loopW} ${ev.y} L ${x1 + loopW} ${ev.y + loopH} L ${x1} ${ev.y + loopH}`,
          class: cls,
          "marker-end": `url(#${markerId})`,
        }),
      );
      if (ev.text) {
        svg.append(
          svgEl(
            "text",
            { x: x1 + loopW + 6, y: ev.y + loopH / 2 + 4, class: "md-mermaid-edge-text" },
            ev.text,
          ),
        );
      }
    } else {
      const attrs = {
        x1,
        y1: ev.y,
        x2,
        y2: ev.y,
        class: cls,
      };
      if (!ev.cross) attrs["marker-end"] = `url(#${markerId})`;
      svg.append(svgEl("line", attrs));
      if (ev.cross) {
        svg.append(
          svgEl("path", {
            d: `M ${x2 - 4} ${ev.y - 4} L ${x2 + 4} ${ev.y + 4} M ${x2 + 4} ${ev.y - 4} L ${x2 - 4} ${ev.y + 4}`,
            class: "md-mermaid-edge",
          }),
        );
      }

      if (ev.text) {
        const midX = (x1 + x2) / 2;
        appendCenteredText(svg, ev.text.split("\n"), midX, ev.y - 10, "md-mermaid-edge-text", 13);
      }
    }
  }

  return svg;
}
