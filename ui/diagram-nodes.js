// The drawn parts of a diagram of the map: its boundaries, edges and cards, and the legend.
//
// `mark` is "touched" or "near" on a change map, else null.

import {
  LABEL_HEIGHT,
  curveAt,
  curveOf,
  edgeLabel,
  fitLabel,
  nodeState,
  roomOf,
  wrapLines,
} from "./diagram.js";
import { edgeInk, edgePath, kindIcon, svgEl, svgText } from "./diagram-svg.js";
import { el } from "./dom.js";

// How many place colours a diagram's boundaries take turns with (`--repo-1` to `--repo-5`).
const PLACES = 5;

// A boundary with its cards in it, the diagram's `index`th: a zone lit in the colour of its place,
// with a clickable header pill at top-left.
export function groupBox(box, { index, mark, selected }) {
  const place = `place-${(index % PLACES) + 1}`;
  const group = svgEl("g", `map-group ${place} ${nodeState(box.node)}`);
  if (mark) group.classList.add(mark);
  const labelText = fitLabel(box.node.label, Math.max(16, Math.floor((box.width - 44) / 7)));
  const pillW = Math.min(box.width - 20, Math.max(52, roomOf(labelText) * 6.8 + 28));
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
      y: box.y + 7,
      width: pillW,
      height: 22,
      rx: 11,
    }),
    svgEl("circle", "map-group-dot", { cx: box.x + 22, cy: box.y + 18, r: 3 }),
    svgText("map-group-label", box.x + 31, box.y + 22, labelText),
  );
  head.classList.toggle("selected", selected);
  group.append(
    svgEl("rect", "map-group-box", {
      x: box.x,
      y: box.y,
      width: box.width,
      height: box.height,
      rx: 18,
    }),
    head,
  );

  return { box: group, head };
}

// The `index`th edge of the diagram: its light, its line, and its label's pill.
export function edgeLine({ edge, points, axis, labelPos }, byId, index) {
  const line = svgEl("g", "map-edge", { "data-from": edge.from, "data-to": edge.to });
  const d = edgePath(points, axis);
  const [from, to] = [byId.get(edge.from).node, byId.get(edge.to).node];
  const title = svgEl("title");
  title.textContent = edge.label
    ? `${from.label} → ${to.label}: ${edge.label}`
    : `${from.label} → ${to.label}`;
  const hit = svgEl("path", "map-edge-hit", { d });
  const glow = svgEl("path", "map-edge-glow", { d });
  const path = svgEl("path", "map-edge-line", {
    d,
    "marker-end": `url(#map-arrow-${to.kind})`,
  });
  line.append(title, hit);
  if (from.kind === to.kind) line.classList.add(`kind-${from.kind}`);
  else {
    const id = `map-ink-${index}`;
    line.append(edgeInk(id, [from.kind, to.kind], points[0], points[points.length - 1]));
    for (const each of [glow, path]) each.setAttribute("stroke", `url(#${id})`);
  }

  line.append(glow, path);
  if (edge.label) {
    const middle =
      labelPos ??
      (axis ? curveAt(curveOf(points, axis), 0.5) : points[Math.floor(points.length / 2)]);
    const { text, width: pillW } = edgeLabel(edge.label);
    const pill = svgEl("g", "map-edge-label");
    pill.append(
      svgEl("rect", "map-edge-label-bg", {
        x: middle.x - pillW / 2,
        y: middle.y - LABEL_HEIGHT / 2,
        width: pillW,
        height: LABEL_HEIGHT,
        rx: LABEL_HEIGHT / 2,
      }),
      svgText("map-edge-label-text", middle.x, middle.y + 4, text),
    );
    line.append(pill);
  }

  return { el: line, from: edge.from, to: edge.to, d };
}

// Where a card's orb is, and where its text starts.
const ORB = { x: 29, r: 15 };
const TEXT_X = 55;

// A card: glass tinted with the ink of its kind, its orb with the kind's icon or a flow's step
// number, and beside it the title, a sign of a diagram inside, and up to two wrapped summary
// lines.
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
  card.classList.toggle("selected", selected);
  card.setAttribute(
    "aria-label",
    `${named}, ${node.kind}${state === "found" ? "" : `, ${state}`}${mark ? `, ${mark}` : ""}`,
  );
  const title = svgEl("title");
  title.textContent = node.summary ? `${node.label}\n${node.summary}` : node.label;
  const lit = mark === "touched" ? mark : node.kind;
  const size = { width: box.width, height: box.height, rx: 14 };
  const orb = { cx: ORB.x, cy: box.height / 2 };
  card.append(
    title,
    svgEl("rect", "map-node-box", size),
    svgEl("rect", "map-node-sheen", { ...size, fill: `url(#map-sheen-${lit})` }),
    svgEl("circle", "map-node-halo", { ...orb, r: 32, fill: `url(#map-halo-${lit})` }),
    svgEl("circle", "map-node-orb", { ...orb, r: ORB.r }),
    step
      ? svgText("map-node-step", orb.cx, orb.cy + 4.5, String(step))
      : kindIcon(node.kind, orb.cx - 7, orb.cy - 7),
  );

  const outdated = node.summary ? `outdated · ${node.summary}` : "outdated";
  const sub = { unverified: "not found in code", outdated }[state];
  const lines = wrapLines(sub ?? node.summary, 28, 2);
  // The label and the lines under it stand in the middle of the card's height.
  const top = box.height / 2 + 4.5 - lines.length * 7.5;
  const label = fitLabel(node.label, hasChild ? 20 : 23);
  card.append(svgText("map-node-label", TEXT_X, top, label));
  for (const [index, text] of lines.entries()) {
    card.append(svgText("map-node-summary", TEXT_X, top + 16 + index * 14.5, text));
  }

  if (hasChild) card.append(svgText("map-node-deeper", box.width - 17, top + 0.5, "›"));

  return card;
}

// Quiet floating legend in the bottom-left corner showing only the kinds present here.
export function mapLegend(positioned, isChange) {
  const items = [];
  const add = (kind, label) => {
    const item = el("span", `map-legend-item kind-${kind}`);
    item.append(el("span", "map-legend-swatch"), el("span", "", label));
    items.push(item);
  };
  const kinds = new Set(positioned.nodes.map((box) => box.node.kind));
  if (kinds.has("component")) add("component", "Component");
  if (kinds.has("store")) add("store", "Store");
  if (kinds.has("external")) add("external", "External");
  if (positioned.groups.length > 0) add("boundary", "Boundary");
  if (isChange) {
    add("touched", "Touched");
    add("near", "Adjacent");
  }

  if (items.length <= 1) return null;

  const bar = el("div", "map-legend");
  bar.setAttribute("aria-hidden", "true");
  bar.append(...items);

  return bar;
}
