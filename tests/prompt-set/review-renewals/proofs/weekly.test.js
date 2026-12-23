import assert from "node:assert/strict";
import { test } from "node:test";

import { Ledger } from "../src/ledger.js";
import { renew } from "../src/renewals.js";

test("every week of a month is charged", () => {
  const ledger = new Ledger();
  renew({ customer: "bob", cents: 300, start: "2026-01-05", every: "week" }, "2026-01-26", ledger);
  assert.equal(ledger.charges.length, 4);
});
