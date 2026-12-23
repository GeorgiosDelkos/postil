import assert from "node:assert/strict";
import { test } from "node:test";

import { invoiceDays } from "../src/invoices.js";

test("an invoice is due every month", () => {
  assert.deepEqual(invoiceDays("2026-11-15", 3), ["2026-11-15", "2026-12-15", "2027-01-15"]);
});
