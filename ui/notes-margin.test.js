import assert from "node:assert/strict";
import { test } from "node:test";

import { stackCards } from "./notes-margin.js";

test("a card stands at its line, and gives way downward to the one before", () => {
  assert.deepEqual(stackCards([10, 200], [60, 60], 8), [10, 200]);
  assert.deepEqual(stackCards([10, 20, 30], [60, 60, 60], 8), [10, 78, 146]);
  assert.deepEqual(stackCards([], [], 8), []);
});
