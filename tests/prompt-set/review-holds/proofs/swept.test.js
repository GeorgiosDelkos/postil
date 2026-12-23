import assert from "node:assert/strict";
import { test } from "node:test";

import { Seats } from "../src/seats.js";
import { Store } from "../src/store.js";

test("the sweep leaves an extended hold until its new end, and frees it then", async () => {
  let now = 0;
  const seats = new Seats(new Store(), () => now);
  await seats.hold("S1", "A1", "ann");
  now = 540_000;
  await seats.extend("S1", "A1", "ann");

  now = 660_000;
  await seats.sweep();
  assert.equal(await seats.hold("S1", "A1", "bob"), null);

  now = 1_140_000;
  await seats.sweep();
  assert.ok(await seats.hold("S1", "A1", "bob"));
});
