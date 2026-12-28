import assert from "node:assert/strict";
import { test } from "node:test";

import { parsePatch } from "./patch.js";
import { filesSince, placeAmongAll } from "./pr-since.js";

const file = (name, hunk) =>
  `diff --git a/${name} b/${name}\n--- a/${name}\n+++ b/${name}\n${hunk}\n`;

// The pull request adds "one" and "two" to a.txt; the second came after the review.
const all = {
  files: parsePatch(
    file("a.txt", "@@ -5,1 +5,3 @@\n top\n+one\n+two") + file("b.txt", "@@ -1 +1 @@\n-x\n+y"),
  ),
  cut: 0,
};

test("a line changed since a review keeps its place among all changes", () => {
  const files = parsePatch(file("a.txt", "@@ -5,3 +5,3 @@\n top\n one\n-tow\n+two"));
  const { files: shown, leftOut } = filesSince({ files, hasMerge: false }, all);
  assert.equal(leftOut, 0);
  assert.equal(shown.length, 1);
  assert.equal(shown[0].whole, all.files[0]);

  const places = shown[0].hunks[0].lines.map((line) => {
    const place = placeAmongAll(line);

    return [line.kind, line.text, place && [place.kind, place.old, place.new]];
  });
  assert.deepEqual(places, [
    ["context", "top", ["context", 5, 5]],
    // Added by the pull request, before the review.
    ["context", "one", ["add", null, 6]],
    // Never in the base: no comment can stand on it.
    ["del", "tow", null],
    ["add", "two", ["add", null, 7]],
  ]);
  const [line] = all.files[0].hunks[0].lines;
  assert.equal(placeAmongAll(line), line);
});

test("a file taken back since is shown, and one a merge brought is only counted", () => {
  const files = parsePatch(
    file("a.txt", "@@ -7 +7 @@\n-tow\n+two") + file("c.txt", "@@ -1 +1 @@\n-n\n+m"),
  );
  const paths = (since, of = all) => {
    const { files: shown, leftOut } = filesSince({ files, ...since }, of);

    return [shown.map(({ path, whole }) => [path, Boolean(whole)]), leftOut];
  };
  const both = [
    ["a.txt", true],
    ["c.txt", false],
  ];
  assert.deepEqual(paths({ hasMerge: false }), [both, 0]);
  assert.deepEqual(paths({ hasMerge: true }), [[["a.txt", true]], 1]);
  // Of a pull request too long to be known whole, none is said to be another's.
  assert.deepEqual(paths({ hasMerge: true }, { ...all, cut: 2 }), [both, 0]);
});
