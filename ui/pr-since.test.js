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
  const { files: shown, takenBack } = filesSince({ files, hasMerge: false }, all);
  assert.deepEqual(takenBack, []);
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

test("a file taken back since the review is shown", () => {
  const files = parsePatch(file("c.txt", "@@ -1 +1 @@\n-n\n+m"));
  const { files: shown } = filesSince({ files, hasMerge: false }, all);
  assert.deepEqual(
    shown.map(({ path, whole }) => [path, whole]),
    [["c.txt", null]],
  );
});

test("after a merge, the files whose own changes are others now are shown whole", () => {
  const hunk = "@@ -1 +1 @@\n-x\n+y";
  // At the review it changed b.txt as now, a.txt otherwise, and gone.txt; not undone.txt.
  const then = parsePatch(
    file("a.txt", "@@ -5,1 +5,2 @@\n top\n+one") + file("b.txt", hunk) + file("gone.txt", hunk),
  );
  const undone = parsePatch(file("undone.txt", "@@ -1 +1 @@\n-fixed\n+broken"));
  const now = { files: [...all.files, ...undone], cut: 0 };
  const since = { files: then, hasMerge: true, cut: 0 };
  const { files, takenBack } = filesSince(since, now);
  assert.deepEqual(files, [now.files[0], undone[0]], "what a wrong merge undid is told too");
  assert.deepEqual(takenBack, ["gone.txt"]);

  assert.equal(filesSince({ ...since, cut: 1 }, now), null);
  assert.equal(filesSince(since, { ...now, cut: 1 }), null);
});
