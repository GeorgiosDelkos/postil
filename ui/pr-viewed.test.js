import assert from "node:assert/strict";
import { test } from "node:test";

import { parsePatch } from "./patch.js";
import { signOf } from "./pr-viewed.js";

const signs = (patch) => parsePatch(patch).map(signOf);
const head = "diff --git a/a.txt b/a.txt\n";

test("a file's changes are the same wherever they stand in it, and others with another line", () => {
  const [sign] = signs(`${head}@@ -3,1 +3,2 @@\n one\n+two\n`);

  assert.equal(signs(`${head}@@ -90,1 +95,2 @@ fn b()\n one\n+two\n`)[0], sign);
  assert.notEqual(signs(`${head}@@ -3,1 +3,2 @@\n one\n+owt\n`)[0], sign);
  assert.notEqual(signs(`${head}@@ -3,2 +3,1 @@\n one\n-two\n`)[0], sign);
});

test("a binary file with other contents has other changes", () => {
  const binary = (after) =>
    `${head}index aaa..${after} 100644\nBinary files a/a.txt and b/a.txt differ\n`;

  assert.equal(signs(binary("bbb"))[0], signs(binary("bbb"))[0]);
  assert.notEqual(signs(binary("bbb"))[0], signs(binary("ccc"))[0]);
});
