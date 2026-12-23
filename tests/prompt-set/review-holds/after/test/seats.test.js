import assert from "node:assert/strict";
import { test } from "node:test";

import { Seats } from "../src/seats.js";
import { Store } from "../src/store.js";

const MINUTE = 60 * 1000;

function seatsAt() {
  const clock = { now: 0 };

  return { clock, seats: new Seats(new Store(), () => clock.now) };
}

test("a held seat is sold to its buyer alone", async () => {
  const { seats } = seatsAt();
  assert.ok(await seats.hold("S1", "a1", "ann"));
  assert.equal(await seats.hold("S1", "A1", "bob"), null);
  assert.equal(await seats.sell("S1", "A1", "bob"), false);
  assert.equal(await seats.sell("S1", "A1", "ann"), true);
});

test("a seat is free again once its hold is over", async () => {
  const { clock, seats } = seatsAt();
  await seats.hold("S1", "A1", "ann");

  clock.now = 10 * MINUTE;
  await seats.sweep();
  assert.ok(await seats.hold("S1", "A1", "bob"));
});

test("an extended hold can still be sold after its first ten minutes", async () => {
  const { clock, seats } = seatsAt();
  await seats.hold("S1", "A1", "ann");

  clock.now = 9 * MINUTE;
  assert.equal((await seats.extend("S1", "A1", "ann")).until, 19 * MINUTE);

  clock.now = 15 * MINUTE;
  assert.equal(await seats.sell("S1", "A1", "ann"), true);
});

test("a hold is not extended for another buyer, nor once it is over", async () => {
  const { clock, seats } = seatsAt();
  await seats.hold("S1", "A1", "ann");
  assert.equal(await seats.extend("S1", "A1", "bob"), null);

  clock.now = 10 * MINUTE;
  assert.equal(await seats.extend("S1", "A1", "ann"), null);
});
