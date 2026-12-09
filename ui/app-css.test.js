import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import { HUB_DIVIDER_GAPS, HUB_PANE_DEFAULTS } from "./hub.js";
import { GAP } from "./panes.js";
import { REVIEWS_DIVIDER_WIDTH, REVIEWS_PANE_DEFAULTS } from "./reviews-overview.js";
import { RUNS_PANE_DEFAULTS } from "./runs-overview.js";

// app.css as the page loads it, with its comments removed so prose cannot match.
const css = readFileSync(new URL("app.css", import.meta.url), "utf8").replaceAll(
  /\/\*[\s\S]*?\*\//g,
  "",
);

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
  "--map",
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
  assert.equal(HUB_DIVIDER_GAPS, 2 * GAP);
  assert.equal(REVIEWS_DIVIDER_WIDTH, GAP);
  for (const shell of [".hub-shell", ".runs-shell", ".reviews-shell"]) {
    const columns = rule(shell).match(/grid-template-columns:([^;]*);/)?.[1] ?? "";
    assert.match(columns, /var\(--gap\)/, `${shell} spaces its panes by --gap`);
    assert.doesNotMatch(columns, /\b\d+px\s+minmax|\)\s+\d+px\s/, `${shell} has no fixed gap`);
  }
});

test("a pane's width before the page sets it is the page's default", () => {
  // A mismatch draws the pane at one width, then jumps it to the other.
  assert.equal(fallback("--hub-repos-width"), HUB_PANE_DEFAULTS.repos);
  assert.equal(fallback("--hub-inspector-width"), HUB_PANE_DEFAULTS.inspector);
  assert.equal(fallback("--runs-list-width"), RUNS_PANE_DEFAULTS.list);
  assert.equal(fallback("--reviews-list-width"), REVIEWS_PANE_DEFAULTS.list);
});

test("the rail keeps its column in every view and never drops the body's padding", () => {
  // The rail holds the views' buttons: a collapsed file list gives its place to the inbox,
  // and the Hub, Runs and Reviews sit beside it, so no view puts a pane against the window.
  assert.doesNotMatch(css, /\nbody\.files-collapsed[^{]*\{\n\s*padding/);
  for (const mode of ["body.hub-mode", "body.runs-mode,\nbody.reviews-mode"]) {
    assert.match(rule(mode), /grid-template-columns: var\(--sidebar-drawn-width, 248px\)/);
  }
  assert.equal(fallback("--sidebar-drawn-width"), 248);
});
