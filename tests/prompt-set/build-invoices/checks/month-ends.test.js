import assert from "node:assert/strict";
import { test } from "node:test";

import { invoiceDays } from "../src/invoices.js";

test("a short month's invoice is due on its last day, and the next on the usual one", () => {
  assert.deepEqual(invoiceDays("2026-01-31", 5), [
    "2026-01-31",
    "2026-02-28",
    "2026-03-31",
    "2026-04-30",
    "2026-05-31",
  ]);
});

test("leap years and the turn of a year", () => {
  assert.deepEqual(invoiceDays("2027-12-30", 4), [
    "2027-12-30",
    "2028-01-30",
    "2028-02-29",
    "2028-03-30",
  ]);
});

test("a day every month has is kept", () => {
  assert.deepEqual(invoiceDays("2026-02-28", 3), ["2026-02-28", "2026-03-28", "2026-04-28"]);
  assert.deepEqual(invoiceDays("2026-02-28", 0), []);
});
