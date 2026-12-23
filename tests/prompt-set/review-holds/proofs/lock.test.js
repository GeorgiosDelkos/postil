import assert from "node:assert/strict";
import { test } from "node:test";

import { Seats } from "../src/seats.js";
import { Store } from "../src/store.js";

test("a sale and an extension at once leave the seat sold, however it is typed", async () => {
  const seats = new Seats(new Store(), () => 0);
  await seats.hold("S1", "A1", "ann");
  const [sold] = await Promise.all([
    seats.sell("S1", "a1", "ann"),
    seats.extend("S1", "a1", "ann"),
  ]);
  assert.equal(sold, true);
  assert.equal(await seats.sell("S1", "a1", "ann"), false);
});
