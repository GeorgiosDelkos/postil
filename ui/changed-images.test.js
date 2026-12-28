import assert from "node:assert/strict";
import { test } from "node:test";

import { imageSides, sizeText } from "./changed-images.js";
import { parsePatch } from "./patch.js";

const sidesOf = (head) =>
  imageSides(parsePatch(`diff --git a/a.png b/a.png\n${head}\n`)[0]).map(
    ({ name, path, isBefore }) => [name, path, isBefore],
  );
const binary = (one, other) => `index 111..222 100644\nBinary files ${one} and ${other} differ`;

test("a changed image has the sides it is on, a moved one its old place before", () => {
  assert.deepEqual(sidesOf(binary("a/a.png", "b/a.png")), [
    ["Before", "a.png", true],
    ["After", "a.png", false],
  ]);
  assert.deepEqual(sidesOf(`new file mode 100644\n${binary("/dev/null", "b/a.png")}`), [
    ["New", "a.png", false],
  ]);
  assert.deepEqual(sidesOf(`deleted file mode 100644\n${binary("a/a.png", "/dev/null")}`), [
    ["Deleted", "a.png", true],
  ]);
  const moved = "similarity index 90%\nrename from old.JPG\nrename to a.png";
  assert.deepEqual(sidesOf(`${moved}\n${binary("a/old.JPG", "b/a.png")}`), [
    ["Before", "old.JPG", true],
    ["After", "a.png", false],
  ]);
  // One that was no image before has no picture of then.
  const was = "similarity index 60%\nrename from old.bin\nrename to a.png";
  assert.deepEqual(sidesOf(`${was}\n${binary("a/old.bin", "b/a.png")}`), [
    ["After", "a.png", false],
  ]);
});

test("a picture written as text has its sides, what is no image or did not change has none", () => {
  const of = (patch) => imageSides(parsePatch(patch)[0]).length;
  assert.equal(of("diff --git a/a.svg b/a.svg\n@@ -1 +1 @@\n-<svg/>\n+<svg />\n"), 2);
  assert.equal(of("diff --git a/a.zip b/a.zip\nBinary files a/a.zip and b/a.zip differ\n"), 0);
  assert.equal(of("diff --git a/a.png b/a.png\nold mode 100644\nnew mode 100755\n"), 0);
  assert.equal(of("diff --git a/a.rs b/a.rs\n@@ -1 +1 @@\n-a\n+b\n"), 0);
});

test("a size is told in the unit it fills", () => {
  assert.deepEqual([0, 999, 1000, 999_499, 999_500, 9_960_000].map(sizeText), [
    "0 B",
    "999 B",
    "1 KB",
    "999 KB",
    "1.0 MB",
    "10.0 MB",
  ]);
});
