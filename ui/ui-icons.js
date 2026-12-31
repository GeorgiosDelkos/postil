// The icons the page draws: its own stroke icons, the file tree's and the agents' logos.

import { agentLogo } from "./icons.js";

const SVG = "http://www.w3.org/2000/svg";

// Crisp 16x16 inline stroke icons matching Postil's native Activity Bar visual language
// (stroke="currentColor", stroke-width="1.5", round caps/joins, fill="none").
const UI_ICON_PATHS = {
  plus: ['<path d="M8 3.25v9.5M3.25 8h9.5"/>'],
  minus: ['<path d="M3.25 8h9.5"/>'],
  sun: [
    '<circle cx="8" cy="8" r="2.75"/>',
    '<path d="M8 1.75v1.5M8 12.75v1.5M1.75 8h1.5M12.75 8h1.5M3.6 3.6l1 1M11.4 11.4l1 1M12.4 3.6l-1 1M4.6 11.4l-1 1"/>',
  ],
  moon: ['<path d="M13 9.6A5.4 5.4 0 0 1 6.4 3 5.4 5.4 0 1 0 13 9.6Z"/>'],
  monitor: ['<rect x="2" y="3" width="12" height="8" rx="1.5"/>', '<path d="M6 13.5h4"/>'],
  lock: [
    '<rect x="3.5" y="7.25" width="9" height="6.25" rx="1.25"/>',
    '<path d="M5.5 7.25V5.5a2.5 2.5 0 0 1 5 0v1.75"/>',
  ],
  users: [
    '<circle cx="6" cy="5.5" r="2.25"/>',
    '<path d="M2 13c0-2.2 1.8-3.5 4-3.5s4 1.3 4 3.5M10.5 3.5a2.25 2.25 0 0 1 0 4M11.75 9.9c1.4.5 2.25 1.6 2.25 3.1"/>',
  ],
  pilot: ['<path d="M8 2.5 13 13.25 8 10.75 3 13.25 8 2.5Z"/>'],
  file: ['<path d="M4.25 2.25h4.5l3 3v8.5h-7.5v-11.5Z"/>', '<path d="M8.75 2.25v3h3"/>'],
  folder: [
    '<path d="M2 4.5a1 1 0 0 1 1-1h3l1.5 1.75H13a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1V4.5Z"/>',
  ],
  clock: ['<circle cx="8" cy="8" r="5.5"/>', '<path d="M8 4.75V8l2.25 1.5"/>'],
  pencil: ['<path d="M3 13l.75-3L10.5 3.25l2.25 2.25L6 12.25 3 13Z"/>'],
  arrowDown: ['<path d="M8 3.5v9M4.5 9 8 12.5 11.5 9"/>'],
  tag: ['<path d="M2.75 8.25v-5.5h5.5l5 5-5.5 5.5-5-5Z"/>', '<circle cx="5.5" cy="5.5" r=".75"/>'],
  close: ['<path d="M4.25 4.25l7.5 7.5M11.75 4.25l-7.5 7.5"/>'],
  refresh: ['<path d="M13 8a5 5 0 1 1-1.35-3.42"/>', '<path d="M13 3.25v2.75h-2.75"/>'],
  issue: [
    '<circle cx="8" cy="8" r="5.5"/>',
    '<circle cx="8" cy="8" r="1.25" fill="currentColor" stroke="none"/>',
  ],
  pr: [
    '<circle cx="4.5" cy="4" r="1.5"/>',
    '<circle cx="4.5" cy="12" r="1.5"/>',
    '<circle cx="11.5" cy="12" r="1.5"/>',
    '<path d="M4.5 5.5v5M11.5 10.5V6.5a2 2 0 0 0-2-2H8"/>',
    '<path d="M9.5 3 8 4.5 9.5 6"/>',
  ],
  prDraft: [
    '<circle cx="4.5" cy="4" r="1.5"/>',
    '<circle cx="4.5" cy="12" r="1.5"/>',
    '<circle cx="11.5" cy="12" r="1.5"/>',
    '<path d="M4.5 5.5v5"/>',
    '<circle cx="11.5" cy="4.25" r="0.9" fill="currentColor" stroke="none"/>',
    '<circle cx="11.5" cy="7.5" r="0.9" fill="currentColor" stroke="none"/>',
  ],
  branch: [
    '<circle cx="5" cy="4" r="1.5"/>',
    '<circle cx="5" cy="12" r="1.5"/>',
    '<circle cx="11.5" cy="6" r="1.5"/>',
    '<path d="M5 5.5v5M11.5 7.5a3 3 0 0 1-3 3H5"/>',
  ],
  arrowUp: ['<path d="M8 12.5v-9M4.5 7 8 3.5 11.5 7"/>'],
  more: [
    '<circle cx="3.5" cy="8" r="1.1" fill="currentColor" stroke="none"/>',
    '<circle cx="8" cy="8" r="1.1" fill="currentColor" stroke="none"/>',
    '<circle cx="12.5" cy="8" r="1.1" fill="currentColor" stroke="none"/>',
  ],
  diff: ['<path d="M8 2.75v6M5 5.75h6M5 12.75h6"/>'],
  ask: [
    '<path d="M3.5 3h9a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1H7.25L4.5 13.25V11h-1a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1Z"/>',
  ],
  arrowRight: ['<path d="M3.5 8h9M9 4.5 12.5 8 9 11.5"/>'],
  chevronDown: ['<path d="M4 6l4 4 4-4"/>'],
  chevronLeft: ['<path d="M10 4 6 8l4 4"/>'],
  chevronRight: ['<path d="M6 4l4 4-4 4"/>'],
  plan: [
    '<rect x="3" y="2.5" width="10" height="11" rx="1.5"/>',
    '<path d="M5.5 6h5M5.5 8.5h5M5.5 11h3"/>',
  ],
  note: [
    '<path d="M3.5 3h9a1 1 0 0 1 1 1v6.25L10.25 13.5H3.5a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1Z"/>',
    '<path d="M10 13.25V10.5a.5.5 0 0 1 .5-.5h2.75"/>',
  ],
  terminal: [
    '<rect x="2.25" y="3" width="11.5" height="10" rx="1.75"/>',
    '<path d="M5 6.5 7 8.25 5 10M8.5 10h2.5"/>',
  ],
  sparkles: ['<path d="M8 2.5 9.2 6.8 13.5 8 9.2 9.2 8 13.5 6.8 9.2 2.5 8 6.8 6.8Z"/>'],
  cloud: [
    '<path d="M4.75 12h7a2.5 2.5 0 0 0 .4-4.96A3.75 3.75 0 0 0 5 6.2a2.75 2.75 0 0 0-.25 5.8Z"/>',
  ],
  database: [
    '<ellipse cx="8" cy="4.25" rx="4.75" ry="1.75"/>',
    '<path d="M3.25 4.25v7.5c0 .97 2.13 1.75 4.75 1.75s4.75-.78 4.75-1.75v-7.5"/>',
    '<path d="M3.25 8c0 .97 2.13 1.75 4.75 1.75s4.75-.78 4.75-1.75"/>',
  ],
  check: ['<path d="M3.5 8.25 6.5 11.25 12.5 4.75"/>'],
  panelRight: [
    '<rect x="2.25" y="2.75" width="11.5" height="10.5" rx="1.75"/>',
    '<path d="M10 2.75v10.5"/>',
  ],
  trash: [
    '<path d="M3 4.5h10"/>',
    '<path d="M6 4.5V3.25A.75.75 0 0 1 6.75 2.5h2.5a.75.75 0 0 1 .75.75V4.5"/>',
    '<path d="M4.25 4.5l.6 8.1a1.25 1.25 0 0 0 1.25 1.15h3.8a1.25 1.25 0 0 0 1.25-1.15l.6-8.1"/>',
    '<path d="M6.75 7.25v4M9.25 7.25v4"/>',
  ],
  bell: [
    '<path d="M4.5 11.25h7c-.8-.9-1-2.2-1-4a2.5 2.5 0 0 0-5 0c0 1.8-.2 3.1-1 4Z"/>',
    '<path d="M6.75 12.75a1.35 1.35 0 0 0 2.5 0"/>',
  ],
  bolt: ['<path d="M9 2.25 4.25 8.75H8l-1 5 4.75-6.5H8l1-5Z"/>'],
  compass: [
    '<circle cx="8" cy="8" r="5.5"/>',
    '<path d="M10.25 5.75 6.8 6.8 5.75 10.25 9.2 9.2 10.25 5.75Z"/>',
  ],
  shieldCheck: [
    '<path d="M8 2.25 12.75 4v3.6c0 2.8-1.95 4.9-4.75 6.15-2.8-1.25-4.75-3.35-4.75-6.15V4L8 2.25Z"/>',
    '<path d="M5.75 8.1 7.3 9.65 10.4 6.55"/>',
  ],
  gitMerge: [
    '<circle cx="4.75" cy="4" r="1.5"/>',
    '<circle cx="4.75" cy="12" r="1.5"/>',
    '<circle cx="11.25" cy="10.5" r="1.5"/>',
    '<path d="M4.75 5.5v5M4.75 6.25c0 2.5 2 4.25 5 4.25"/>',
  ],
  code: ['<path d="M5.5 5 2.75 8 5.5 11M10.5 5 13.25 8 10.5 11M9 3.5 7 12.5"/>'],
  externalLink: [
    '<path d="M9.25 3.25h3.5v3.5"/>',
    '<path d="M12.75 3.25 7.5 8.5"/>',
    '<path d="M11.5 9.25v2.5a1 1 0 0 1-1 1H4.25a1 1 0 0 1-1-1V5.5a1 1 0 0 1 1-1h2.5"/>',
  ],
  sliders: [
    '<path d="M2.75 4.75h10.5M2.75 8h10.5M2.75 11.25h10.5"/>',
    '<circle cx="5.5" cy="4.75" r="1.25" fill="currentColor" stroke="none"/>',
    '<circle cx="10.5" cy="8" r="1.25" fill="currentColor" stroke="none"/>',
    '<circle cx="6.75" cy="11.25" r="1.25" fill="currentColor" stroke="none"/>',
  ],
  eye: [
    '<path d="M1.75 8S4 3.75 8 3.75 14.25 8 14.25 8 12 12.25 8 12.25 1.75 8 1.75 8Z"/>',
    '<circle cx="8" cy="8" r="1.75"/>',
  ],
  route: [
    '<circle cx="4" cy="12" r="1.5"/>',
    '<circle cx="12" cy="4" r="1.5"/>',
    '<path d="M5.5 12h4.25a2 2 0 0 0 0-4h-3.5a2 2 0 0 1 0-4h4.25"/>',
  ],
  fit: [
    '<path d="M2.75 5.75v-2a1 1 0 0 1 1-1h2M10.25 2.75h2a1 1 0 0 1 1 1v2M13.25 10.25v2a1 1 0 0 1-1 1h-2M5.75 13.25h-2a1 1 0 0 1-1-1v-2"/>',
  ],
  copy: [
    '<rect x="5.75" y="5.75" width="7.5" height="7.5" rx="1"/>',
    '<path d="M10.25 3.75v-.5a.5.5 0 0 0-.5-.5h-6.5a.5.5 0 0 0-.5.5v6.5a.5.5 0 0 0 .5.5h.5"/>',
  ],
  search: ['<circle cx="7.25" cy="7.25" r="4"/>', '<path d="M10.25 10.25 13 13"/>'],
  timeline: ['<path d="M2.5 4h6.5M5 8h8.5M3.5 12h6"/>'],
  board: [
    '<rect x="2.5" y="2.75" width="3" height="10.5" rx="1"/>',
    '<rect x="6.5" y="2.75" width="3" height="6.5" rx="1"/>',
    '<rect x="10.5" y="2.75" width="3" height="8.5" rx="1"/>',
  ],
  grid: [
    '<rect x="2.75" y="2.75" width="4.25" height="4.25" rx="1"/>',
    '<rect x="9" y="2.75" width="4.25" height="4.25" rx="1"/>',
    '<rect x="2.75" y="9" width="4.25" height="4.25" rx="1"/>',
    '<rect x="9" y="9" width="4.25" height="4.25" rx="1"/>',
  ],
  activity: ['<path d="M2.25 8h2.5l1.5-3.75 3 7.5 1.75-3.75h2.75"/>'],
  play: ['<path d="M5 3.75 12.25 8 5 12.25V3.75Z"/>'],
  rocket: [
    '<path d="M8.75 10.25 5.75 7.25c1.3-2.5 4.2-4.2 7.5-4.5-.3 3.3-2 6.2-4.5 7.5Z"/>',
    '<path d="M5.75 7.25 3.75 7.75 2.75 9.75l2.5.5M8.75 10.25l-.5 2-2 1-.5-2.5"/>',
    '<circle cx="9.5" cy="6.5" r="0.9" fill="currentColor" stroke="none"/>',
  ],
  flask: [
    '<path d="M6 2.5h4M6.75 2.5v3.75L3.4 12a1 1 0 0 0 .87 1.5h7.46a1 1 0 0 0 .87-1.5L9.25 6.25V2.5"/>',
    '<path d="M5 9.75h6"/>',
  ],
  // The Map's, as its button in the top bar draws it (index.html).
  map: [
    '<rect x="5.75" y="2" width="4.5" height="3.5" rx="1"/>',
    '<rect x="1.75" y="10.5" width="4.5" height="3.5" rx="1"/>',
    '<rect x="9.75" y="10.5" width="4.5" height="3.5" rx="1"/><path d="M8 5.5V8M4 10.5V8h8v2.5"/>',
  ],
  layers: [
    '<path d="M8 2.75 13.25 5.5 8 8.25 2.75 5.5 8 2.75Z"/>',
    '<path d="M2.75 8.25 8 11l5.25-2.75M2.75 10.75 8 13.5l5.25-2.75"/>',
  ],
  scale: [
    '<path d="M8 3v10M4.5 13h7M3.5 5.5h9"/>',
    '<path d="M3.5 5.5 2.25 8.75a1.75 1.75 0 0 0 2.5 0L3.5 5.5Z"/>',
    '<path d="M12.5 5.5 11.25 8.75a1.75 1.75 0 0 0 2.5 0L12.5 5.5Z"/>',
  ],
  target: [
    '<circle cx="8" cy="8" r="5.5"/>',
    '<circle cx="8" cy="8" r="2.25"/>',
    '<path d="M8 1.25v2.5M8 12.25v2.5M1.25 8h2.5M12.25 8h2.5"/>',
  ],
  alertTriangle: [
    '<path d="M8 2.5 14 13H2L8 2.5Z"/>',
    '<path d="M8 6.5v3"/>',
    '<circle cx="8" cy="11.25" r="0.75" fill="currentColor" stroke="none"/>',
  ],
  infoCircle: [
    '<circle cx="8" cy="8" r="5.5"/>',
    '<path d="M8 7.5v3.25"/>',
    '<circle cx="8" cy="5.25" r="0.85" fill="currentColor" stroke="none"/>',
  ],
  alertCircle: [
    '<circle cx="8" cy="8" r="5.5"/>',
    '<path d="M8 5.25v3.25"/>',
    '<circle cx="8" cy="10.75" r="0.85" fill="currentColor" stroke="none"/>',
  ],
};

// The kind of thing an icon stands for, whose colour cockpit.css gives it where icons stand side
// by side to be told apart. An icon of an action (close, copy, delete) or one that stands for
// several things has none, and stays grey.
export const ICON_KIND = {
  issue: "issue",
  pr: "pr",
  prDraft: "pr",
  gitMerge: "pr",
  plan: "plan",
  note: "note",
  diff: "change",
  terminal: "run",
  database: "memory",
  code: "code",
  file: "code",
  search: "search",
  shieldCheck: "review",
};

const UI_ICON_TEMPLATE_CACHE = new Map();

// `kind` is what it stands for here, when its name does not say (`ICON_KIND`).
export function uiIcon(name, className = "", kind = ICON_KIND[name]) {
  let cached = UI_ICON_TEMPLATE_CACHE.get(name);
  if (!cached) {
    const svg = document.createElementNS(SVG, "svg");
    svg.setAttribute("viewBox", "0 0 16 16");
    svg.setAttribute("aria-hidden", "true");
    const doc = new DOMParser().parseFromString(
      `<svg xmlns="${SVG}">${(UI_ICON_PATHS[name] ?? []).join("")}</svg>`,
      "image/svg+xml",
    );
    for (const child of doc.documentElement.childNodes) {
      svg.append(document.importNode(child, true));
    }

    cached = svg;
    UI_ICON_TEMPLATE_CACHE.set(name, cached);
  }

  const node = cached.cloneNode(true);
  node.setAttribute("class", className ? `ui-icon ${className}` : "ui-icon");
  if (kind) node.dataset.kind = kind;

  return node;
}

// An icon from the sprite that `loadIcons` put in the page, by symbol id.
export function icon(id) {
  const svg = document.createElementNS(SVG, "svg");
  svg.setAttribute("class", "icon");
  svg.setAttribute("aria-hidden", "true");
  const use = document.createElementNS(SVG, "use");
  use.setAttribute("href", `#${id}`);
  svg.append(use);

  return svg;
}

// The logo of the agent called `name` (agentLogo in icons.js), or null for an agent without
// one, which shows its name alone.
export function agentLogoIcon(name) {
  const id = agentLogo(name);
  if (!id) return null;

  const svg = icon(id);
  svg.setAttribute("class", "agent-logo");
  // Which agent's, for the ring in its own colour (`[data-agent]` in cockpit.css).
  svg.setAttribute("data-agent", id.replace(/^agent-/, ""));

  return svg;
}

// Puts icons.svg (the file tree's icons) and agent-logos.svg into the page once, so every
// icon refers to a symbol in this document. Until a sprite arrives, or if it fails, its icons
// are empty boxes and nothing else changes.
export async function loadIcons() {
  await Promise.all(["icons.svg", "agent-logos.svg"].map(loadSprite));
}

async function loadSprite(file) {
  const response = await fetch(file);
  if (!response.ok) return;

  const sprite = new DOMParser().parseFromString(await response.text(), "image/svg+xml");
  const root = document.importNode(sprite.documentElement, true);
  root.setAttribute("class", "icon-sprite");
  root.setAttribute("aria-hidden", "true");
  document.body.prepend(root);
}
