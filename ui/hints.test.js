import assert from "node:assert/strict";
import test from "node:test";

import { hintPlace, splitHint } from "./hints.js";

test("a title's key is taken from its end, and other words in parentheses stay", () => {
  assert.deepEqual(splitHint("Timeline (⌘1)"), { text: "Timeline", key: "⌘1" });
  assert.deepEqual(splitHint("Not now (Esc)"), { text: "Not now", key: "Esc" });
  assert.deepEqual(splitHint("Usage (⇧⌘U)"), { text: "Usage", key: "⇧⌘U" });
  for (const title of ["Discard (hold, or click twice)", "Plain", "Weekly (opus)"]) {
    assert.deepEqual(splitHint(title), { text: title, key: null });
  }
});

test("a hint stands over its element, under it at the top, and inside the window", () => {
  const size = { width: 100, height: 24 };
  const view = { width: 800, height: 600 };
  const at = (left, top) => ({ left, top, width: 32, height: 32 });
  assert.deepEqual(hintPlace(at(400, 300), size, view), { left: 366, top: 268 });
  assert.deepEqual(hintPlace(at(400, 12), size, view), { left: 366, top: 52 });
  assert.equal(hintPlace(at(0, 300), size, view).left, 8);
  assert.equal(hintPlace(at(780, 300), size, view).left, 692);
  // One with room on neither side stays inside, over its element.
  assert.equal(hintPlace(at(400, 300), { width: 100, height: 400 }, view).top, 192);
});
