import assert from "node:assert/strict";
import { test } from "node:test";

import { Ledger } from "../src/ledger.js";
import { renew, renewAll } from "../src/renewals.js";

const days = (ledger) => ledger.charges.map((charge) => charge.day);

test("charges each month that began, once", () => {
  const ledger = new Ledger();
  const start = { customer: "ann", cents: 900, start: "2026-01-15" };
  const renewed = renew(start, "2026-03-20", ledger);
  assert.deepEqual(days(ledger), ["2026-01-15", "2026-02-15", "2026-03-15"]);

  renew(renewed, "2026-03-31", ledger);
  assert.equal(ledger.charges.length, 3);
});

test("a run started again charges nothing twice", () => {
  const ledger = new Ledger();
  const start = { customer: "ann", cents: 900, start: "2026-01-31" };
  renew(start, "2026-02-28", ledger);
  renew(start, "2026-02-28", ledger);
  assert.deepEqual(days(ledger), ["2026-01-31", "2026-02-28"]);
});

test("a subscription that ended is left alone", () => {
  const ledger = new Ledger();
  const ended = { customer: "ann", cents: 900, start: "2026-01-15", end: "2026-02-01" };
  assert.deepEqual(renewAll([ended], "2026-02-20", ledger), [ended]);
  assert.deepEqual(days(ledger), []);
});

test("a weekly plan renews every seven days", () => {
  const ledger = new Ledger();
  const start = { customer: "bob", cents: 300, start: "2026-01-28", every: "week" };
  const renewed = renew(start, "2026-02-05", ledger);
  assert.equal(renewed.next, "2026-02-11");
  assert.deepEqual(days(ledger), ["2026-01-28", "2026-02-04"]);
});
