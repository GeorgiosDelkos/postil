import assert from "node:assert/strict";
import test from "node:test";

import { formatClearDoneToast } from "./runs-view-turns.js";

test("Clear says what it cleared, and what it kept", () => {
  assert.equal(formatClearDoneToast({}), "No done items to clear.");
  assert.equal(
    formatClearDoneToast({ removedThreads: 2, freedBytes: 0, keptUnapplied: 1 }),
    "Cleared 2 done items · 1 with unapplied changes kept.",
  );
  assert.equal(
    formatClearDoneToast({ keptOnlyHere: 2 }),
    "No safe done items to clear · 2 with files that are nowhere else kept.",
  );
  assert.equal(
    formatClearDoneToast({ keptUnapplied: 1 }),
    "No safe done items to clear · 1 with unapplied changes kept.",
  );
});

// #364: an ask's thread stays open until it is deleted, so Clear removes none, and says why.
test("Clear that kept only finished asks says why nothing was removed", () => {
  assert.equal(
    formatClearDoneToast({ keptAsks: 2 }),
    "Nothing cleared: 2 finished asks stay until you delete them.",
  );
  assert.equal(
    formatClearDoneToast({ keptAsks: 1 }),
    "Nothing cleared: 1 finished ask stays until you delete it.",
  );
  assert.equal(
    formatClearDoneToast({ removedPipelines: 1, keptAsks: 1 }),
    "Cleared 1 done item · 1 finished ask stays until you delete it.",
  );
});
