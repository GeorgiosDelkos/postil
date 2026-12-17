import assert from "node:assert/strict";
import { test } from "node:test";

import { beadPlaces } from "./file-history.js";

test("beads stand by their time, the first at the start", () => {
  assert.deepEqual(beadPlaces([0, 50], 100, 400, 20), [0, 200]);
});

test("beads made at nearly the same time keep their distance, and stay on the line", () => {
  assert.deepEqual(beadPlaces([0, 97, 98, 99], 100, 400, 20), [0, 340, 360, 380]);
  assert.deepEqual(beadPlaces([0, 1, 2], 1000, 400, 20), [0, 20, 40]);
});

test("the oldest beads give way where there is no room for all", () => {
  assert.deepEqual(beadPlaces([0, 10, 20, 30], 40, 60, 20), [0, 20, 40]);
  assert.deepEqual(beadPlaces([0, 10], 40, 5, 20), []);
  assert.deepEqual(beadPlaces([], 40, 400, 20), []);
});
