import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import { GAP } from "./panes.js";
import { STAGE_ICON, STAGE_KIND } from "./line-model.js";
import { ICON_KIND } from "./ui-icons.js";

// All stylesheets as ui/index.html loads them in cascade order, with comments stripped so prose
// cannot match.
const STYLESHEETS = [
  "app.css",
  "styles/dialogs.css",
  "styles/runs.css",
  "styles/changes.css",
  "styles/map.css",
  "styles/hub.css",
  "styles/timeline.css",
  "styles/work.css",
  "styles/plan.css",
  "styles/cockpit.css",
  "styles/board.css",
  "styles/reduced-motion.css",
];
const css = STYLESHEETS.map((file) => readFileSync(new URL(file, import.meta.url), "utf8"))
  .join("\n")
  .replaceAll(/\/\*[\s\S]*?\*\//g, "");

// The text between `opening` and the first line after it that is `closing`.
function block(opening, closing) {
  const start = css.indexOf(opening);
  assert.notEqual(start, -1, `app.css has no ${opening}`);
  const end = css.indexOf(`\n${closing}\n`, start);
  assert.notEqual(end, -1, `app.css does not close ${opening}`);

  return { start, end: end + closing.length + 2, text: css.slice(start, end) };
}

// The two palettes: Dusk on the bare :root, its light twin in the light media query.
const dark = block(":root {", "}");
const light = block("@media (prefers-color-scheme: light) {", "}");

const declared = (text) => new Set([...text.matchAll(/(--[\w-]+):/g)].map((match) => match[1]));
const COLOR = /#[0-9a-f]{3,8}\b|\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch)\(|\b(?:white|black)\b/i;

test("every colour in the rules is a palette variable", () => {
  const rules = css.slice(0, dark.start) + css.slice(dark.end, light.start) + css.slice(light.end);
  const literals = rules.split("\n").filter((line) => COLOR.test(line.replace(/white-space/g, "")));
  assert.deepEqual(literals, []);
});

test("the light palette sets every colour the dark one sets", () => {
  const paper = declared(light.text);

  // A declaration's value may run over several lines, as a shadow list does.
  const colors = [...dark.text.matchAll(/(--[\w-]+):([^;]*);/g)]
    .filter(([, , value]) => COLOR.test(value))
    .map(([, name]) => name);
  assert.ok(colors.length > 30, "the dark palette was found");
  assert.deepEqual(
    colors.filter((name) => !paper.has(name)),
    [],
  );
});

// The colours that each say one thing: two of them alike, a map's kinds, the lanes, a run's
// states or the rail's views read as one (review of PR #135).
const ROLES = [
  "--accent",
  "--added",
  "--removed",
  "--note",
  "--attention",
  "--info",
  "--run",
  "--issue",
  "--plan",
  "--review",
  "--auto",
  "--map",
  "--code",
  "--hippius",
  "--syntax-type",
  "--syntax-keyword",
  "--syntax-function",
  "--syntax-string",
  "--syntax-constant",
];

test("no two roles share a colour, and selected differs from hovered, in either palette", () => {
  for (const [name, text] of [
    ["dark", dark.text],
    ["light", light.text],
  ]) {
    const value = (prop) =>
      text
        .match(new RegExp(`${prop}: ([^;]+);`))?.[1]
        .trim()
        .toLowerCase();
    const seen = new Map();
    for (const role of ROLES) {
      const color = value(role);
      assert.ok(color, `${name} sets ${role}`);
      assert.equal(seen.get(color), undefined, `${name}: ${role} is ${seen.get(color)}'s ${color}`);
      seen.set(color, role);
    }

    assert.notEqual(value("--pill-active"), value("--hover"), `${name}: selected is not hovered`);
  }
});

test("every kind an icon can have has a colour", () => {
  const html = readFileSync(new URL("index.html", import.meta.url), "utf8");
  const inPage = [...html.matchAll(/data-kind="([\w-]+)"/g)].map((match) => match[1]);
  assert.ok(inPage.length > 0, "the page's own icons have kinds");
  assert.deepEqual(Object.keys(STAGE_KIND), Object.keys(STAGE_ICON), "every stage has a kind");
  const kinds = [...Object.values(ICON_KIND), ...Object.values(STAGE_KIND), ...inPage];
  for (const kind of new Set(kinds)) {
    assert.ok(css.includes(`\n[data-kind="${kind}"]`), `cockpit.css has no colour for ${kind}`);
  }
});

// Whose hue a rule may read: what a selector must name for each ink that was once borrowed for a
// warning or an emphasis (docs/design.md, "The colour map").
const OWNERS = {
  note: /note|composer|\.count\b|prompt-heading|send-ghost|welcome-quote/,
  map: /map|node|welcome\.at-evening/,
  hippius: /memor|remembered|hub-mem/,
};

test("a note's, the map's and memory's ink are on nothing else", () => {
  const rules = css.slice(0, dark.start) + css.slice(dark.end, light.start) + css.slice(light.end);
  const strays = [];
  for (const [, selector, body] of rules.matchAll(/([^{};]+)\{([^{}]*)\}/g)) {
    for (const [ink, owner] of Object.entries(OWNERS)) {
      const reads = new RegExp(`var\\(--${ink}(?:-wash|-border)?\\)`).test(body);
      if (reads && !owner.test(selector)) strays.push(`${ink}: ${selector.trim()}`);
    }
  }

  assert.deepEqual(strays, []);
});

test("every variable a rule reads without a fallback is declared", () => {
  // A misspelt name makes the declaration that reads it invalid, and the browser drops it
  // without a word. Variables the page sets (pane widths, gutter digits) carry a fallback.
  const names = declared(css);
  const read = [...css.matchAll(/var\((--[\w-]+)\)/g)].map((match) => match[1]);
  assert.deepEqual(
    [...new Set(read)].filter((name) => !names.has(name)),
    [],
  );
});

// The declarations of the first rule whose selector is exactly `selector`.
function rule(selector) {
  const start = css.indexOf(`\n${selector} {\n`);
  assert.notEqual(start, -1, `app.css has no ${selector}`);
  return css.slice(start, css.indexOf("\n}\n", start));
}

// The px fallback `var(--name, <n>px)` gives, drawn before the page sets `--name`.
function fallback(name) {
  const match = css.match(new RegExp(`var\\(${name}, (\\d+)px\\)`));
  assert.ok(match, `app.css reads ${name} with a px fallback`);
  return Number(match[1]);
}

test("the gap the pane maths counts is the one app.css draws", () => {
  assert.equal(rule(":root").match(/--gap: (\d+)px;/)?.[1], String(GAP));
});

test("primary and main buttons use the glowing timeline-head style rather than solid fills", () => {
  assert.doesNotMatch(css, /--primary\b/);
  assert.match(rule(".button.primary"), /color-mix\(/);
  assert.match(rule(".pill.is-main,\n.pill.is-hot"), /color-mix\(/);
});

test("a short project name is not cut by a percentage cap inside the shrink-wrapped repo pill", () => {
  assert.doesNotMatch(rule(".repo-pill > .repo-name"), /calc\(100%/);
  // The pill takes its width from its content, and only its column limits it.
  assert.match(rule(".repo-pill"), /width: fit-content;/);
  assert.match(rule(".repo-pill"), /max-width: 100%;/);
  assert.match(rule(".repo-pill"), /justify-content: center;/);
  assert.doesNotMatch(rule(".top-bar .repo-pill"), /width/);
});

test("the Hub takes the window's width, and Code's rail keeps its column", () => {
  assert.match(rule("body.hub-mode"), /grid-template-columns: minmax\(0, 1fr\)/);
  assert.equal(fallback("--sidebar-drawn-width"), 248);
  assert.doesNotMatch(css, /\nbody\.files-collapsed[^{]*\{\n\s*padding/);
});

test("a note card beside its send-step tick shrinks to fit the tray", () => {
  assert.match(rule(".note-item:has(.note-tick)"), /display: flex;/);
  assert.match(rule(".note-item:has(.note-tick) > .note"), /min-width: 0;/);
});

test("an Activity summary is cut inside its row, and leaves the item's name room (#339)", () => {
  const say = rule(".sheet-row-say.hub-event-say");
  assert.match(say, /min-width: 0;/);
  assert.match(say, /flex: 0 1 auto;/);
  assert.match(say, /max-width: 55%;/);
  assert.match(say, /text-overflow: ellipsis;/);
  assert.match(say, /white-space: nowrap;/);
  assert.match(rule(".sheet-row-text"), /min-width: 0;/);
});

// A squeezed title keeps room for its ` · …`, so it never reads as a lone dot (#374).
test("an Activity row cuts the item's title, then its repository, never its number (#362)", () => {
  assert.match(rule(".sheet-row-text.hub-event-item"), /display: flex;/);
  assert.match(rule(".hub-event-number"), /flex: none;/);
  for (const [part, flex, min] of [
    [".hub-event-repo", "0 1 auto", "0"],
    [".hub-event-title", "0 100000 auto", "4ch"],
  ]) {
    assert.match(rule(part), new RegExp(`flex: ${flex};`));
    assert.match(rule(part), new RegExp(`min-width: ${min};`));
    assert.match(rule(part), /text-overflow: ellipsis;/);
  }
});

test("a project's place gives way before its name, which is cut only once it has none (#364)", () => {
  assert.match(rule(".project-tile"), /display: flex;/);
  assert.match(rule(".project-tile .tile-name"), /flex: 0 1 auto;/);
  assert.match(rule(".project-where"), /flex: 0 100000 auto;/);
  for (const part of [".project-tile .tile-name", ".project-where"]) {
    assert.match(rule(part), /min-width: 0;/);
    assert.match(rule(part), /text-overflow: ellipsis;/);
  }

  assert.match(rule(".welcome.is-first #open-folder"), /display: grid;/);
});

test("the welcome screen hides project switching and view navigation when no project is open", () => {
  const hidden = rule(
    "body.welcome-mode.no-project .repo-pill,\nbody.welcome-mode.no-project #primary-nav",
  );
  assert.match(hidden, /visibility: hidden;/);
  assert.match(hidden, /pointer-events: none;/);
});

test("project tiles have enough spacing so hover graphics do not crowd each other", () => {
  const gap = Number(rule(".project-tiles").match(/gap: (\d+)px;/)?.[1]);
  assert.ok(gap >= 8, `expected .project-tiles gap >= 8px, got ${gap}`);
  const rightPad = Number(
    rule(".project-slot .project-tile").match(/padding-right: (\d+)px;/)?.[1],
  );
  assert.ok(
    rightPad >= 48,
    `expected .project-slot .project-tile padding-right >= 48px, got ${rightPad}`,
  );
  const orbGlow = Number(rule(".project-tile .orb").match(/0 0 (\d+)px /)?.[1]);
  assert.ok(orbGlow <= 16, `expected .project-tile .orb glow <= 16px, got ${orbGlow}`);
});

test("the dock's Find says only Find when too narrow for its words (#376)", () => {
  assert.match(rule(".dock-find"), /container: find \/ inline-size;/);
  assert.match(rule(".dock-find > .dock-find-short"), /display: none;/);
  const narrow = block("@container find (width < 200px) {", "}").text;
  assert.match(narrow, /\.dock-find > \.dock-find-long \{\n\s*display: none;/);
  assert.match(narrow, /\.dock-find > \.dock-find-short \{\n\s*display: inline;/);
});
