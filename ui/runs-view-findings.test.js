import assert from "node:assert/strict";
import test from "node:test";

import { findingSelectionFor, openFirst } from "./runs-view-findings.js";

const finding = (id, word = null) => ({ id, text: id, verdict: word && { word, text: word } });

test("a finding the judge settled is not chosen to fix again", () => {
  const chosen = new Map();
  const before = [finding("F1"), finding("F2"), finding("F3")];
  assert.deepEqual([...findingSelectionFor(chosen, "a", before)], ["F1", "F2", "F3"]);

  const after = [finding("F1", "accepted"), finding("F2", "rejected"), finding("F3")];
  assert.deepEqual([...findingSelectionFor(chosen, "a", after)], ["F3"]);

  // Every finding settled: none is left to fix, so none is chosen.
  assert.deepEqual([...findingSelectionFor(chosen, "b", after.slice(0, 2))], []);
});

test("a settled finding the engineer chose stays chosen", () => {
  const chosen = new Map();
  findingSelectionFor(chosen, "a", [finding("F1", "rejected")]);
  chosen.get("a").selected.add("F1");
  chosen.get("a").overridden.add("F1");
  assert.deepEqual([...findingSelectionFor(chosen, "a", [finding("F1", "rejected")])], ["F1"]);
});

test("open findings come first, and none moves while a judge rules on them", () => {
  const order = (...findings) => openFirst(findings).map(({ id }) => id);
  const ruled = [finding("F1", "accepted"), finding("F2", "no word"), finding("F3", "rejected")];
  assert.deepEqual(order(...ruled, finding("F4", "open")), ["F2", "F4", "F1", "F3"]);
  assert.deepEqual(order(...ruled, finding("F4", "judging")), ["F1", "F2", "F3", "F4"]);
});
