import assert from "node:assert/strict";
import { test } from "node:test";

import { mapAll } from "../src/map-all.js";

test("gives the results in order", async () => {
  assert.deepEqual(await mapAll([1, 2, 3], async (n) => n * 2), [2, 4, 6]);
  assert.deepEqual(await mapAll([], async (n) => n), []);
});
