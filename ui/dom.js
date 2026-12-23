// Small DOM helpers shared by the page's modules.

import { agentLogo } from "./icons.js";

export const $ = (id) => document.getElementById(id);

// Whether `event`, a key event, belongs to an input method's composition (picking or
// cancelling a Japanese or Chinese candidate): WebKit sets `isComposing`, and reports the key
// as 229 while it does.
export function isComposing(event) {
  return Boolean(event.isComposing) || event.keyCode === 229;
}

// Holds back redraws of `dialogEl` (a dialog, or any element) while an input method composes in one
// of its fields: the field drawn again would end the composition and drop the candidate being
// picked. `held()` is true while it composes, and then `redraw` runs once when the composition
// ends. A dialog closed mid-composition (which fires no `compositionend`) holds nothing back once
// opened again.
export function composingGate(dialogEl, redraw) {
  let composing = false;
  let waiting = false;
  dialogEl.addEventListener("compositionstart", () => {
    composing = true;
  });
  dialogEl.addEventListener("compositionend", () => {
    composing = false;
    if (!waiting) return;

    waiting = false;
    redraw();
  });
  dialogEl.addEventListener("close", () => {
    composing = false;
    waiting = false;
  });

  return {
    held() {
      if (composing) waiting = true;
      return composing;
    },
  };
}

/**
 * Runs `rebuild`, which may replace the elements inside `container`, and gives the focus back
 * to the box that had it, with its caret and selection: a view drawn again because something
 * else changed must not take the box the engineer types in, or the button they reached, away
 * from them. A box the rebuild put back as it was (a question's form, kept across redraws)
 * gets it back unless the rebuild gave the focus to another; one it replaced, by its
 * `data-focus-key`. A replaced element without a key, or whose key is not drawn again, is left
 * as the rebuild leaves it; with `byLook`, one without a key goes to the element drawn with
 * the same class and text (or the only one with its class), else to `otherwise` when given,
 * unless the rebuild has put the focus somewhere.
 */
export function keepFocus(container, rebuild, { byLook = false, otherwise = null } = {}) {
  const doc = globalThis.document;
  const active = doc?.activeElement;
  const held = active && container.contains(active) ? active : null;
  const caret =
    held && typeof held.selectionStart === "number"
      ? [held.selectionStart, held.selectionEnd, held.selectionDirection]
      : null;
  rebuild();
  const restore = (box) => {
    box.focus();
    if (caret && typeof box.setSelectionRange === "function") {
      const end = box.value?.length ?? 0;
      box.setSelectionRange(Math.min(caret[0], end), Math.min(caret[1], end), caret[2]);
    }
  };
  if (!held || doc.activeElement === held) return;

  if (held.isConnected) {
    // Taken out and put back, it lost the focus, unless the rebuild gave it to another box.
    if (doc.activeElement === null || doc.activeElement === doc.body) restore(held);

    return;
  }

  const key = held.dataset?.focusKey;
  if (key) {
    const again = container.querySelector(`[data-focus-key="${CSS.escape(key)}"]`);
    if (again) restore(again);

    return;
  }

  if (!byLook || (doc.activeElement !== null && doc.activeElement !== doc.body)) return;

  // `getAttribute`: an SVG element's `className` is not a string.
  const look = held.getAttribute("class");
  const sharing = look ? [...container.getElementsByClassName(look)] : [];
  const match =
    sharing.find((node) => node.textContent === held.textContent) ??
    (sharing.length === 1 ? sharing[0] : otherwise);
  match?.focus({ preventScroll: true });
}

/**
 * Focuses `box`, which was just drawn, unless the engineer is typing in another box: an
 * editor drawn again with the view must not take the focus from the box beside it.
 */
export function focusUnlessTyping(box) {
  const active = globalThis.document?.activeElement;
  const typing =
    active?.isConnected &&
    active !== box &&
    (active.tagName === "TEXTAREA" || active.tagName === "INPUT" || active.isContentEditable);
  if (!typing) box.focus();
}

/**
 * `url` if it is a web address (http or https), else "". A link's address that came from
 * GitHub (a CI check's log, a pull request) goes through this before it is an `href`: a
 * `javascript:` one would run in the page, which can reach every `api/` route.
 * @param {unknown} url
 * @returns {string}
 */
export function webUrl(url) {
  if (typeof url !== "string") return "";
  try {
    const { protocol } = new URL(url);
    return protocol === "https:" || protocol === "http:" ? url : "";
  } catch {
    return "";
  }
}

// Scrolls `element` to `top`, gliding there unless the Mac asks for reduced motion.
export function scrollSmoothly(element, top) {
  const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;
  element.scrollTo({ top, behavior: reduce ? "auto" : "smooth" });
}

// `count` of `noun`, its plural taking an `s`: "1 line", "2 lines", "0 lines".
export function countText(count, noun) {
  return `${count} ${noun}${count === 1 ? "" : "s"}`;
}

export function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;

  return node;
}

// Appends a line of colored code to `node`: `tokens` are its `[class, text]` pairs
// (src/highlight.rs), a token with no class being plain text.
export function appendTokens(node, tokens) {
  for (const [className, text] of tokens) {
    node.append(className ? el("span", className, text) : text);
  }
  return node;
}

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
  alertCircle: [
    '<circle cx="8" cy="8" r="5.5"/>',
    '<path d="M8 5.25v3.25"/>',
    '<circle cx="8" cy="10.75" r="0.85" fill="currentColor" stroke="none"/>',
  ],
};

const UI_ICON_TEMPLATE_CACHE = new Map();

export function uiIcon(name, className = "") {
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

  return node;
}

// A styled Postil checkbox wrapping a native `<input type="checkbox">` so keyboard navigation,
// screen-reader semantics, and dark and light visuals all stay uniform across Hub, Plan Gate,
// and PR Review.
export function postilCheckbox({
  checked = false,
  disabled = false,
  ariaLabel = "",
  title = "",
  onChange,
}) {
  const input = el("input", "postil-check");
  input.type = "checkbox";
  input.checked = checked;
  input.disabled = disabled;
  if (ariaLabel) input.setAttribute("aria-label", ariaLabel);
  if (title) input.title = title;
  if (onChange) input.addEventListener("change", () => onChange(input.checked));

  return input;
}

// Every dialog's close button: one square with an × (drawn by CSS, `.dialog-close`) at the
// right end of the header, the same in every dialog. `button` keeps its handler and any
// `data-key`; its words go, so a dialog closed by `esc` no longer says it in its header.
export function asCloseButton(button, label = "Close") {
  button.className = "icon-button dialog-close";
  button.textContent = "";
  button.setAttribute("aria-label", label);
  button.title = `${label} (Esc)`;

  return button;
}

export function closeButton(onClick, label) {
  const button = el("button");
  button.type = "button";
  button.addEventListener("click", onClick);

  return asCloseButton(button, label);
}

// The way back out of a view drawn over a pane (the changes view, a change map): a square
// with a left chevron (`.back-button`) before the pane's title. `className` keeps the
// caller's own class for its rules and tests.
export function backButton(onClick, label, className = "") {
  const button = el("button", `icon-button back-button ${className}`.trim());
  button.type = "button";
  button.setAttribute("aria-label", label);
  button.title = `${label} (Esc)`;
  button.addEventListener("click", onClick);

  return button;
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

// How long a button that acts on its second click stays armed: a Merge clicked once and left
// must not merge at a stray click minutes later. WebKit does not focus a clicked button, so
// it may never see the blur that would disarm it.
export const ARMED_FOR_MS = 5000;

// How long after the first click a second one does not yet confirm: a double click is one
// gesture, made before the question could be read.
export const CONFIRM_AFTER_MS = 400;

// When the button drawn with each `armKey` was armed and until when it stays so
// (`actOnSecondClick`), `{ at, until }` by key.
const armedUntil = new Map();

// Forgets every button armed (`actOnSecondClick`'s `armKey`): the engineer went to another
// thread, item or plan, and coming back draws its buttons as they are at rest.
export function forgetArmed() {
  armedUntil.clear();
}

// How long a button that cannot be taken back is held down to act at once.
export const HOLD_MS = 700;

// Makes `button` act once it is held down for [`HOLD_MS`], or on its second click, as deleting
// what the engineer wrote does: a hold is one gesture, two clicks do for the keyboard and
// VoiceOver. While it is held it has the class `is-holding`, which fills it. The first click
// calls `arm()`, which shows that the next click acts; the second calls `act()`
// and starts over. The button losing the focus, the pointer leaving `area` when one is given,
// or [`ARMED_FOR_MS`] passing calls `disarm()` and starts over. A button given an `armKey`
// drawn in place of one armed with the same key, as a view drawn again draws it, is armed as
// it is drawn, until the first one would have disarmed: a redraw between the two clicks, such
// as a thread read again, must not make the second click arm once more. The key names what
// the button acts on (`take-back:R1`), never only the kind of action: a key two things share
// would let the second act on one click. Leaving the view forgets it (`forgetArmed`).
// `confirmAfter` ms after the first click, a second one does nothing yet: a double click must
// not answer the question it asks ([`CONFIRM_AFTER_MS`] for a merge). Enter held down clicks
// once: the clicks its repeats send would answer too. `hold: false` takes the hold away, for a
// question that is to be read before it is answered. `clock` tells the time, `Date.now`.
export function actOnSecondClick(
  button,
  { area = null, armKey = null, confirmAfter = 0, hold = true, clock = Date.now, arm, disarm, act },
) {
  const key = armKey;
  let armed = false;

  // When it was armed, by `clock()`.
  let armedAt = 0;
  let timer = null;
  let holding = null;

  // Set by a hold that acted: the click its release sends is not one of the two.
  let held = false;
  const stop = () => {
    armed = false;
    clearTimeout(timer);
    timer = null;
    if (key !== null && button.isConnected !== false) armedUntil.delete(key);
  };
  const letGo = () => {
    clearTimeout(holding);
    holding = null;
    globalThis.window?.removeEventListener("blur", letGo);
    button.classList?.remove("is-holding");
  };
  const reset = () => {
    if (!armed) return;

    stop();
    if (button.isConnected === false) return;

    disarm();
  };
  button.addEventListener("pointerdown", (event) => {
    held = false;

    // Ctrl-click is a right click: its menu takes the release, and nothing would let go.
    if (!hold || event.button !== 0 || event.ctrlKey || button.disabled) return;

    globalThis.window?.addEventListener("blur", letGo);
    button.classList?.add("is-holding");
    holding = setTimeout(() => {
      letGo();
      if (button.isConnected === false || button.disabled) return;

      held = true;
      stop();
      act();
    }, HOLD_MS);
  });
  for (const end of ["pointerup", "pointerleave", "pointercancel", "contextmenu"]) {
    button.addEventListener(end, letGo);
  }

  button.addEventListener("keydown", (event) => {
    if (event.repeat && (event.key === "Enter" || event.key === " ")) event.preventDefault();
  });
  button.addEventListener("click", () => {
    if (held) {
      held = false;

      return;
    }

    if (armed) {
      if (clock() - armedAt < confirmAfter) return;

      stop();
      act();

      return;
    }

    armed = true;
    armedAt = clock();
    timer = setTimeout(reset, ARMED_FOR_MS);
    if (key !== null) armedUntil.set(key, { at: armedAt, until: armedAt + ARMED_FOR_MS });
    arm();
  });
  button.addEventListener("blur", reset);
  area?.addEventListener("mouseleave", reset);
  const before = key === null ? null : armedUntil.get(key);
  const left = before ? before.until - clock() : 0;
  if (left > 0) {
    armed = true;
    armedAt = before.at;
    timer = setTimeout(reset, left);
    arm();
  } else if (key !== null) {
    armedUntil.delete(key);
  }
}

// The glyph inside each kind of status icon that has one.
const STATUS_GLYPHS = {
  needs: "!",
  addressed: "✓",
  answered: "✓",
  resolved: "✓",
  silent: "–",
  failed: "×",
};

// The status icon of a card or a dialog: its shape is CSS (`.status-icon.<kind>`).
export function statusIcon(kind) {
  const glyph = STATUS_GLYPHS[kind] ?? "";
  const icon = el("span", `status-icon ${kind}`, glyph);
  icon.setAttribute("aria-hidden", "true");

  return icon;
}

// The logo of the agent called `name` (agentLogo in icons.js), or null for an agent without
// one, which shows its name alone.
export function agentLogoIcon(name) {
  const id = agentLogo(name);
  if (!id) return null;

  const svg = icon(id);
  svg.setAttribute("class", "agent-logo");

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

// Puts `text` on the clipboard, and says how: "clipboard", "command", or null when it could
// not. The Clipboard API needs a secure context, which a custom URL scheme may not count as;
// the older copy command works from any page with a selection, so it is the fallback
// ("command"). Its selection takes the focus, and it is made inside the open modal dialog
// when there is one: outside it the page is inert, and nothing there can be selected.
export async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);

    return "clipboard";
  } catch {
    // Fall through to the copy command below.
  }

  const area = el("textarea");
  area.value = text;
  area.className = "copy-buffer";
  (document.querySelector("dialog:modal") ?? document.body).append(area);
  area.select();
  const copied = document.execCommand("copy");
  area.remove();

  return copied ? "command" : null;
}

const SIGNAL_ICON = { work: "bell", you: "alertCircle", fail: "alertCircle" };
// How long a signal stands, in ms. What went wrong stands until it is dismissed.
const SIGNAL_MS = { work: 5000, you: 9000 };

// How long a signal with an action stands: long enough to reach its button by the keyboard.
const ACTION_MS = 12000;

// What went wrong and was not dismissed yet, `{ text, action }`, the latest last: another signal
// takes its place only while it stands. No more than the latest few, so that what fails again and
// again, each time in other words, is not a pile to dismiss.
const failures = [];
const MAX_FAILURES = 5;

// Where the focus was before it came into the signal, for a closed one to give it back.
let toastOpener = null;

// The modal dialogs open when the signal was last raised: it lies over these, and under any
// opened since.
let toastOver = new Set();

// The signal elements that already keep their timer stopped while the focus is in them.
const TOASTS_HELD = new WeakSet();

// A signal: a few words over the dock, in the colour of what they mean (`tone`, as in
// `tone-<it>`), for what has no better place to show. It goes by itself, or by its button; one that
// says what went wrong (`fail`) by its button alone.
// `action` (`{ label, run }`) adds a button before Dismiss, such as Open for work started in
// another repository (issue #301): a button in the tab order, which closes the signal and
// runs. Closed while the focus is in it, the signal gives the focus back to where it came from.
// While the focus is in it, it does not go by itself: a keyboard reaching Open would otherwise
// see it vanish under it.
export function showToast(text, tone = "work", action = null) {
  if (tone === "fail") {
    // Said again, it is one message still.
    const same = failures.findIndex((failure) => failure.text === text);
    if (same >= 0) failures.splice(same, 1);
    failures.push({ text, action });
    if (failures.length > MAX_FAILURES) failures.shift();
  }

  drawToast(text, tone, action);
}

// Takes back a failure that is over. One on the screen closes as by its button.
function withdraw(failure) {
  const at = failures.indexOf(failure);
  if (at < 0) return;

  if (showToast.failure === failure) {
    showToast.close();

    return;
  }

  failures.splice(at, 1);
}

// `rising` puts the signal over every open dialog; without it, it stays under those opened since
// it was last raised.
function drawToast(text, tone, action, rising = true) {
  const toast = $("toast");
  if (toast.addEventListener && !TOASTS_HELD.has(toast)) {
    TOASTS_HELD.add(toast);
    toast.addEventListener("focusin", (event) => {
      clearTimeout(showToast.timer);
      // None is given as the window comes back with the focus where it was.
      const from = event.relatedTarget;
      if (from && !toast.contains(from)) toastOpener = from;
    });
    toast.addEventListener("focusout", (event) => {
      if (toast.hidden || toast.contains(event.relatedTarget)) return;
      clearTimeout(showToast.timer);
      if (showToast.ms !== null) showToast.timer = setTimeout(showToast.close, showToast.ms);
    });
  }

  const failure = tone === "fail" ? failures.find((one) => one.text === text) : null;
  const heldFocus = toast.contains?.(document.activeElement) ?? false;
  const opener = toastOpener;
  const close = () => {
    clearTimeout(showToast.timer);
    const hadFocus = toast.contains(document.activeElement);
    const at = failures.indexOf(failure);
    if (at >= 0) failures.splice(at, 1);

    // What went wrong before this, and is not dismissed, is there again.
    const left = failures.at(-1);
    if (left) {
      drawToast(left.text, "fail", left.action, false);

      return;
    }

    toast.hidden = true;
    showToast.failure = null;
    if (toast.hidePopover && toast.isConnected && toast.matches(":popover-open")) {
      toast.hidePopover();
    }

    if (hadFocus && toastOpener?.isConnected) toastOpener.focus();
    toastOpener = null;
  };
  const said = el("span", "toast-text", text);

  // No key closes it: Escape stops a run, or closes the dialog under it.
  const dismiss = closeButton(close, "Dismiss");
  dismiss.title = "Dismiss";
  toast.className = `toast tone-${tone}`;
  const parts = [uiIcon(SIGNAL_ICON[tone]), said];
  if (action) {
    const act = el("button", "button toast-action", action.label);
    act.type = "button";
    act.addEventListener("click", () => {
      close();
      action.run();
    });
    parts.push(act);
  }

  toast.replaceChildren(...parts, dismiss);
  toast.hidden = false;
  // Over the dialogs too, which are in the top layer: shown again, it is the last one there.
  const shown = toast.hidePopover && toast.isConnected && toast.matches(":popover-open");
  if (toast.hidePopover && toast.isConnected && (rising || !shown)) {
    if (shown) toast.hidePopover();
    toast.showPopover();
    toastOver = new Set(document.querySelectorAll("dialog:modal"));
  }

  // The button that had the focus is gone with the last signal: its place is this one's.
  if (heldFocus) {
    dismiss.focus();
    toastOpener = opener;
  }

  clearTimeout(showToast.timer);
  showToast.close = close;
  showToast.failure = failure;
  showToast.ms = SIGNAL_MS[tone] ?? null;
  if (showToast.ms === null) return;
  if (action) showToast.ms = Math.max(ACTION_MS, showToast.ms);

  // A signal shown while the focus is in the last one waits for the focus to leave.
  const focused = document.activeElement;
  if (!focused || focused === document.body || !toast.contains(focused)) {
    showToast.timer = setTimeout(close, showToast.ms);
  }
}

// Lets a signal be pressed while a dialog is open. What is outside a modal dialog is inert, the
// signal too, though it is drawn over it: a press on it lands on the dialog, which takes it for
// one outside its box and closes. It cannot stand inside the dialog instead, as a dialog drawn
// again, or closed, would take it along. Under a dialog opened after it, the signal takes no
// press: what is seen there is the dialog's.
export function toastOverDialogs() {
  // Opened again, a dialog lies over a signal it was under. `close` does not bubble.
  document.addEventListener("close", (event) => toastOver.delete(event.target), { capture: true });

  const within = (event, node) => {
    const box = node.getBoundingClientRect();
    const { clientX: x, clientY: y } = event;
    return x >= box.left && x <= box.right && y >= box.top && y <= box.bottom;
  };
  for (const type of ["pointerdown", "mousedown", "mouseup", "click"]) {
    document.addEventListener(
      type,
      (event) => {
        const toast = $("toast");
        // A key's click has no place (`detail` 0), and is on what has the focus.
        if (toast.hidden || (type === "click" && event.detail === 0)) return;
        const open = [...document.querySelectorAll("dialog:modal")];
        if (!open.length || !open.every((dialog) => toastOver.has(dialog))) return;
        if (!within(event, toast)) return;

        event.preventDefault();
        event.stopImmediatePropagation();
        const dismiss = toast.querySelector(".dialog-close");
        if (type === "click" && within(event, dismiss)) dismiss.click();
      },
      { capture: true },
    );
  }
}

// A signal for what went wrong. Returns what takes it back, for a failure that can be over
// by itself; one already told by something else stays, as that may not be over.
export function showError(text) {
  const told = failures.some((failure) => failure.text === String(text));
  showToast(String(text), "fail");
  const failure = failures.at(-1);

  return () => {
    if (!told) withdraw(failure);
  };
}

// Wraps `send(body)` so its calls go out one at a time, in the order made, and a body that a
// newer one replaced while it waited is never sent. Four workers answer the page
// (docs/design.md, "Why threads"), so two saves sent together could be written in either
// order, the older one last. `send` reports its own failures; one that throws does not stop
// the next. The promise returned settles once every body made so far is sent.
export function latestOnly(send) {
  let running = null;
  let queued = null;
  async function drain() {
    while (queued) {
      const { body } = queued;
      queued = null;
      try {
        await send(body);
      } catch {
        // `send` shows its own failure; the next body still goes.
      }
    }
    running = null;
  }

  return (body) => {
    queued = { body };
    running ??= drain();
    return running;
  };
}

// How far, in CSS pixels, a release may land from its press and still be the same click.
const CLICK_SLOP = 4;

// What a redraw puts back in a node's place looks the same: its tag, its classes, and the key
// of the row it is in.
function looks(node) {
  const key = node.closest("[data-key]")?.dataset.key ?? "";
  return `${node.tagName}|${node.getAttribute("class") ?? ""}|${key}`;
}

// Gives a click lost to a redraw to what the redraw put under the pointer. WebKit fires no
// click when the node pressed is gone by the release, and a dialog drawn again while it is
// pressed (a run's, as the run streams) replaces every node in it: the click would reach
// nothing. A press and release at one point whose pressed node left the page is clicked again
// on the node now there (shifted with the dialog if a taller redraw recentered it), if it looks
// the same (`looks`) and is in the same dialog, still open: a redraw that closed the dialog, or
// drew something else there, takes the click with it, as it must not land on what lay behind. A
// pressed node still on the page gets its own click, so nothing is clicked twice; a drag,
// released elsewhere, or a disabled control gets none.
export function keepClicksAcrossRedraws(root = document) {
  let press = null;
  root.addEventListener(
    "pointerdown",
    (event) => {
      const node = event.target;
      const dialog = node instanceof Element ? node.closest("dialog") : null;
      const box = dialog?.getBoundingClientRect();
      press =
        event.button === 0 && node instanceof Element
          ? {
              x: event.clientX,
              y: event.clientY,
              node,
              looks: looks(node),
              dialog,
              dialogLeft: box?.left ?? 0,
              dialogTop: box?.top ?? 0,
            }
          : null;
    },
    true,
  );
  root.addEventListener(
    "pointerup",
    (event) => {
      const pressed = press;
      press = null;
      if (!pressed || pressed.node.isConnected || event.button !== 0) return;

      const moved = Math.hypot(event.clientX - pressed.x, event.clientY - pressed.y);
      if (moved > CLICK_SLOP) return;

      const { dialog } = pressed;
      let atX = event.clientX;
      let atY = event.clientY;
      if (dialog) {
        if (!(dialog.isConnected && dialog.open)) return;

        const box = dialog.getBoundingClientRect();
        atX += box.left - pressed.dialogLeft;
        atY += box.top - pressed.dialogTop;
      }

      const at = document.elementFromPoint(atX, atY);
      if (!at || at.closest(":disabled") || looks(at) !== pressed.looks) return;
      if (dialog && !dialog.contains(at)) return;
      if (!dialog && at.closest("dialog")) return;

      const { clientX, clientY, screenX, screenY, metaKey, shiftKey, altKey, ctrlKey } = event;
      at.dispatchEvent(
        new MouseEvent("click", {
          bubbles: true,
          cancelable: true,
          view: window,
          detail: 1,
          clientX,
          clientY,
          screenX,
          screenY,
          metaKey,
          shiftKey,
          altKey,
          ctrlKey,
        }),
      );
    },
    true,
  );
}

// The keys that move between the radios of a group, as the ARIA radio group pattern has them:
// the next radio, the previous one, the first and the last.
const RADIO_STEPS = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };

// Makes `radios` (the buttons of one role="radiogroup", in order) move with the arrow keys, as
// a radio group does: an arrow focuses and chooses the next or previous radio, wrapping round,
// Home and End the first and the last; a disabled radio is passed over. A key with a modifier
// is left to the browser. The group is one tab stop, as a native one is: the checked radio, or
// the first that is not disabled while none is, and the stop follows the radio chosen.
export function radioArrowKeys(radios) {
  const rove = (stop) => {
    for (const each of radios) each.tabIndex = each === stop ? 0 : -1;
  };
  const enabled = radios.filter((each) => !each.disabled);
  rove(enabled.find((each) => each.getAttribute("aria-checked") === "true") ?? enabled[0]);
  for (const radio of radios) {
    radio.addEventListener("click", () => rove(radio));
    radio.addEventListener("keydown", (event) => {
      if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;

      const enabled = radios.filter((each) => !each.disabled);
      if (enabled.length === 0) return;

      let next;
      if (event.key === "Home") next = enabled[0];
      else if (event.key === "End") next = enabled.at(-1);
      else if (event.key in RADIO_STEPS) {
        const at = enabled.indexOf(radio);
        const from = at === -1 ? 0 : at;
        next = enabled[(from + RADIO_STEPS[event.key] + enabled.length) % enabled.length];
      } else return;
      event.preventDefault();
      rove(next);
      next.focus();
      if (next !== radio) next.click();
    });
  }
}
