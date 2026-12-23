import assert from "node:assert/strict";
import { test } from "node:test";

import { priceOn } from "../src/prices.js";

const PRICES = [
  { from: "2026-01-03", cents: 900 },
  { from: "2026-01-05", cents: 1000 },
  { from: "2026-01-06", cents: 1100 },
];

test("gives the price that applies", () => {
  assert.equal(priceOn(PRICES, "2026-01-04").cents, 900);
  assert.equal(priceOn(PRICES, "2026-01-02"), null);
});

test("agrees with a walk over the list, whatever its length", () => {
  const walk = (prices, day) => prices.findLast((price) => price.from <= day) ?? null;
  for (let length = 0; length <= PRICES.length; length += 1) {
    const prices = PRICES.slice(0, length);
    for (let day = 1; day <= 9; day += 1) {
      const date = `2026-01-0${day}`;
      assert.equal(priceOn(prices, date), walk(prices, date), `${length} prices, ${date}`);
    }
  }
});
