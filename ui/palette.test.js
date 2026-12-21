import assert from "node:assert/strict";
import test from "node:test";

import { matchEntries } from "./palette.js";

const entry = (id, label, extra = {}) => ({ id, label, icon: "note", run() {}, ...extra });
const ids = (entries) => entries.map((each) => each.id);

test("an empty query lists what is not quiet, in order", () => {
  const entries = [entry("a", "One"), entry("b", "Two", { quiet: true }), entry("c", "Three")];
  assert.deepEqual(ids(matchEntries("  ", entries)), ["a", "c"]);
});

test("a query finds by label, tag and extra words, quiet ones too", () => {
  const entries = [
    entry("lock", "Slot lock", { tag: "#128", words: "aurora" }),
    entry("sync", "Sync", { quiet: true }),
  ];
  assert.deepEqual(ids(matchEntries("sync", entries)), ["sync"]);
  assert.deepEqual(ids(matchEntries("#128", entries)), ["lock"]);
  assert.deepEqual(ids(matchEntries("aurora", entries)), ["lock"]);
  assert.deepEqual(ids(matchEntries("zzz", entries)), []);
});

test("two entries of one name are both found", () => {
  const entries = [entry("a", "Same"), entry("b", "Same"), entry("c", "Same")];
  assert.deepEqual(ids(matchEntries("same", entries)).toSorted(), ["a", "b", "c"]);
});

test("extra words match as typed, not as letters scattered over them", () => {
  const entries = [
    entry("file", "shelf/catalog.py"),
    entry("search", "Search is case sensitive", { words: "postil-playground bug" }),
    entry("catalog", "Lend", { words: "Catalog" }),
  ];
  assert.deepEqual(ids(matchEntries("catal", entries)), ["file", "catalog"]);
  assert.deepEqual(ids(matchEntries("playground", entries)), ["search"]);
});

test("a file is found by `path:line` and opens at that line", () => {
  const opened = [];
  const file = (path) =>
    entry(`file:${path}`, path, { atLine: (line) => opened.push([path, line]) });
  const entries = [
    entry("settings", "Settings"),
    file("shelf/fees.py"),
    file("tests/test_fees.py"),
  ];
  const found = matchEntries("fees.py:22", entries);
  assert.deepEqual(ids(found), ["file:shelf/fees.py:22", "file:tests/test_fees.py:22"]);
  assert.equal(found[0].label, "shelf/fees.py:22");
  found[0].run();
  assert.deepEqual(opened, [["shelf/fees.py", 22]]);
  // A command takes no line, and a name that ends in `:N` is still found whole.
  assert.deepEqual(ids(matchEntries("settings:3", entries)), []);
  const odd = [entry("odd", "Deploy 1:2")];
  assert.deepEqual(ids(matchEntries("deploy 1:2", odd)), ["odd"]);

  // Even when the rest finds a file: fuzzy, it finds one in nearly any project.
  const both = [entry("standup", "Standup 10:30"), file("notes/standup-10.md")];
  assert.deepEqual(ids(matchEntries("standup 10:30", both)), [
    "file:notes/standup-10.md:30",
    "standup",
  ]);
});
