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
