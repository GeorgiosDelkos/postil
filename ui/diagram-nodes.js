// The drawn parts of a diagram of the map: its boundaries, edges and cards, and the legend.
//
// `mark` is "touched" or "near" on a change map, else null.

import { cutAt, nodeState, wrapLines } from "./diagram.js";
import { edgePath, kindIcon, svgEl, svgText } from "./diagram-svg.js";
import { el } from "./dom.js";

// A boundary with its cards in it: soft tinted zone with a clickable header pill at top-left.
export function groupBox(box, { mark, selected }) {
  const group = svgEl("g", `map-group ${nodeState(box.node)}`);
  if (mark) group.classList.add(mark);
  const labelText = shorten(box.node.label, Math.max(16, Math.floor((box.width - 44) / 6.5)));
  const pillW = Math.min(box.width - 20, Math.max(52, labelText.length * 6.5 + 26));
  const head = svgEl("g", "map-group-head", {
    role: "button",
    tabindex: "-1",
    "data-node-id": box.id,
    "aria-label": `${box.node.label}, boundary${mark ? `, ${mark}` : ""}`,
  });
  const title = svgEl("title");
  title.textContent = box.node.summary ? `${box.node.label}\n${box.node.summary}` : box.node.label;
  head.append(
    title,
    svgEl("rect", "map-group-head-bg", {
      x: box.x + 10,
      y: box.y + 8,
      width: pillW,
      height: 22,
      rx: 6,
    }),
    svgEl("circle", "map-group-dot", { cx: box.x + 20, cy: box.y + 19, r: 2.5 }),
    svgText("map-group-label", box.x + 28, box.y + 22.5, labelText),
  );
  head.classList.toggle("selected", selected);
  group.append(
    svgEl("rect", "map-group-box", {
      x: box.x,
      y: box.y,
      width: box.width,
      height: box.height,
      rx: 14,
    }),
    head,
  );

  return { box: group, head };
}

export function edgeLine({ edge, points, labelPos }, byId) {
  const line = svgEl("g", "map-edge", { "data-from": edge.from, "data-to": edge.to });
  const d = edgePath(points);
  const fromLabel = byId.get(edge.from)?.node.label ?? edge.from;
  const toLabel = byId.get(edge.to)?.node.label ?? edge.to;
  const title = svgEl("title");
  title.textContent = edge.label
    ? `${fromLabel} → ${toLabel}: ${edge.label}`
    : `${fromLabel} → ${toLabel}`;
  const hit = svgEl("path", "map-edge-hit", { d });
  const path = svgEl("path", "map-edge-line", { d, "marker-end": "url(#map-arrow)" });
  line.append(title, hit, path);
  if (edge.label) {
    const middle =
      labelPos ??
      (points.length === 2
        ? { x: (points[0].x + points[1].x) / 2, y: (points[0].y + points[1].y) / 2 }
        : points[Math.floor(points.length / 2)]);
    const text = shorten(edge.label, 26);
    const pillW = Math.max(28, text.length * 6.0 + 16);
    const pillH = 20;
    const pill = svgEl("g", "map-edge-label");
    pill.append(
      svgEl("rect", "map-edge-label-bg", {
        x: middle.x - pillW / 2,
        y: middle.y - pillH / 2,
        width: pillW,
        height: pillH,
        rx: 6,
      }),
      svgText("map-edge-label-text", middle.x, middle.y + 3.5, text),
    );
    line.append(pill);
  }

  return { el: line, from: edge.from, to: edge.to, path };
}

// A card: soft elevated surface with a subtle semantic accent bar, kind icon or flow step pill,
// title, drill-down indicator, and up to two wrapped summary lines.
export function nodeCard(box, { step, hasChild, mark, live, selected }) {
  const { node } = box;
  const state = nodeState(node);
  const card = svgEl("g", `map-node kind-${node.kind} ${state}`, {
    transform: `translate(${box.x} ${box.y})`,
    role: "button",
    tabindex: "-1",
    "data-node-id": node.id,
  });
  const named = step ? `Step ${step}, ${node.label}` : node.label;
  if (mark) card.classList.add(mark);
  card.classList.toggle("is-live", live);
  card.setAttribute(
    "aria-label",
    `${named}, ${node.kind}${state === "found" ? "" : `, ${state}`}${mark ? `, ${mark}` : ""}`,
  );
  const title = svgEl("title");
  title.textContent = node.summary ? `${node.label}\n${node.summary}` : node.label;
  card.append(
    title,
    svgEl("rect", "map-node-box", { width: box.width, height: box.height, rx: 10 }),
    svgEl("rect", "map-node-accent", {
      x: 1,
      y: 11,
      width: 3,
      height: box.height - 22,
      rx: 1.5,
    }),
  );

  const outdated = node.summary ? `outdated · ${node.summary}` : "outdated";
  const sub = { unverified: "not found in code", outdated }[state];
  const summaryLines = wrapLines(sub ?? node.summary, 29, 2);
  const hasSummary = summaryLines.length > 0;
  const headerY = hasSummary ? 11 : Math.round((box.height - 20) / 2);

  let left = 13;
  let labelMax = 21;
  if (step) {
    const digits = String(step);
    const badgeW = Math.max(20, digits.length * 7 + 10);
    card.append(
      svgEl("rect", "map-node-step-bg", { x: 13, y: headerY, width: badgeW, height: 18, rx: 5 }),
      svgText("map-node-step", 13 + badgeW / 2, headerY + 12.5, digits),
    );
    left = 13 + badgeW + 8;
    labelMax = digits.length > 1 ? 16 : 18;
  } else {
    card.append(
      svgEl("rect", "map-node-icon-bg", { x: 13, y: headerY - 1, width: 20, height: 20, rx: 6 }),
      kindIcon(node.kind, 17, headerY + 3),
    );
    left = 40;
    labelMax = 19;
  }

  if (hasChild) labelMax -= 3;
  card.append(svgText("map-node-label", left, headerY + 13, shorten(node.label, labelMax)));

  if (hasSummary) {
    const summaryEl = svgEl("text", "map-node-summary", { x: 13, y: 44 });
    summaryLines.forEach((lineText, index) => {
      const tspan = svgEl("tspan", "", { x: 13, dy: index === 0 ? "0" : "14" });
      tspan.textContent = lineText;
      summaryEl.append(tspan);
    });
    card.append(summaryEl);
  }

  if (hasChild) {
    card.append(
      svgEl("rect", "map-node-deeper-bg", {
        x: box.width - 28,
        y: headerY,
        width: 17,
        height: 18,
        rx: 5,
      }),
      svgText("map-node-deeper", box.width - 19.5, headerY + 13, "›"),
    );
  }

  card.classList.toggle("selected", selected);

  return card;
}

// Quiet floating legend in the bottom-left corner showing only the kinds present here.
export function mapLegend(positioned, isChange) {
  const items = [];
  const kinds = new Set(positioned.nodes.map((box) => box.node.kind));
  const kindLabels = [
    ["component", "Component"],
    ["store", "Store"],
    ["external", "External"],
  ];
  for (const [kind, label] of kindLabels) {
    if (kinds.has(kind)) {
      const item = el("span", `map-legend-item kind-${kind}`);
      item.append(el("span", "map-legend-swatch"), el("span", "", label));
      items.push(item);
    }
  }

  if (positioned.groups.length > 0) {
    const item = el("span", "map-legend-item kind-boundary");
    item.append(el("span", "map-legend-swatch"), el("span", "", "Boundary"));
    items.push(item);
  }

  if (isChange) {
    const touchedItem = el("span", "map-legend-item kind-touched");
    touchedItem.append(el("span", "map-legend-swatch"), el("span", "", "Touched"));
    const nearItem = el("span", "map-legend-item kind-near");
    nearItem.append(el("span", "map-legend-swatch"), el("span", "", "Adjacent"));
    items.push(touchedItem, nearItem);
  }

  if (items.length <= 1) return null;

  const bar = el("div", "map-legend");
  bar.setAttribute("aria-hidden", "true");
  bar.append(...items);

  return bar;
}

function shorten(text, length) {
  return text.length > length ? `${cutAt(text, length - 1)}…` : text;
}
