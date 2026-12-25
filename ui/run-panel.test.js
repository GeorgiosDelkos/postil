import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import { runPanel } from "./run-panel.js";

// An element that takes any call: the panel only wires listeners while it is built.
function fakeElement() {
  const element = {};
  return new Proxy(element, {
    get: (target, key) => (key in target ? target[key] : () => undefined),
    set: (target, key, value) => {
      target[key] = value;
      return true;
    },
  });
}

function panel() {
  return runPanel({
    panelEl: fakeElement(),
    headerEl: fakeElement(),
    tabEl: fakeElement(),
    dotEl: fakeElement(),
    detailEl: fakeElement(),
    onChange() {},
    onLoaded() {},
    onApplied() {},
    onError() {},
    noteOf: () => null,
    openNote() {},
    openFile() {},
    reviewers: () => [],
    reviewerChoices: () => [],
    showChanges() {},
    openMemory() {},
    changeMapState: () => null,
    showChangeMap() {},
    pipelines: () => [],
  });
}

// The modules handed the page's `runs` (ui/app.js): each calls only what the panel gives.
const callers = [
  "app.js",
  "diagram-highlight.js",
  "diagram-run.js",
  "diagram-view.js",
  "finding-notes.js",
  "note-cards.js",
  "notes-panel.js",
  "notes-tray.js",
  "page-keys.js",
  "page-notes.js",
  "runs-view-gate.js",
  "runs-view-thread.js",
  "runs-view-turns.js",
  "runs-view.js",
  "send-step.js",
  "voice-commands.js",
];

test("the run panel gives every method its callers use on runs (#358)", () => {
  const runs = panel();
  const missing = [];
  for (const file of callers) {
    const source = readFileSync(new URL(file, import.meta.url), "utf8");
    // Not the file name in an import of work-tree-runs.js.
    for (const [, name] of source.matchAll(/(?<!-)\bruns(?:\(\))?\s*\??\.([A-Za-z_]\w*)/g)) {
      if (!(name in runs)) missing.push(`${file}: runs.${name}`);
    }
  }

  assert.deepEqual([...new Set(missing)], []);
});

test("runs.deleted marks the runs gone, so no draw asks for them", () => {
  const runs = panel();
  const asked = [];
  const previous = globalThis.fetch;
  globalThis.fetch = (url) => {
    asked.push(url);
    return new Promise(() => {});
  };
  try {
    runs.deleted(["R21", "R22"]);
    runs.deleted(undefined);
    assert.equal(runs.byId("R21"), null);
    assert.equal(runs.byId("R22"), null);
    assert.deepEqual(asked, []);
    assert.equal(runs.failure("R22"), "the run was deleted");
  } finally {
    globalThis.fetch = previous;
  }
});
