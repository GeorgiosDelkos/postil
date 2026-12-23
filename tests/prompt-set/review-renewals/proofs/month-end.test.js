import assert from "node:assert/strict";
import { test } from "node:test";

import { Ledger } from "../src/ledger.js";
import { renew } from "../src/renewals.js";

test("a plan from the 31st goes back to the 31st after February", () => {
  const ledger = new Ledger();
  renew({ customer: "ann", cents: 900, start: "2026-01-31" }, "2026-04-30", ledger);
  assert.deepEqual(
    ledger.charges.map((charge) => charge.day),
    ["2026-01-31", "2026-02-28", "2026-03-31", "2026-04-30"],
  );
});
