import assert from "node:assert/strict";
import test from "node:test";

import { approveBody, waitingIn } from "./hub-answer.js";

const permission = {
  kind: "permission",
  request: 0,
  title: "Edit a.rs",
  options: [
    { id: "allow", name: "Allow", kind: "allow_once" },
    { id: "reject", name: "Reject", kind: "reject_once" },
  ],
};

test("what waits in a run is its open request, and nothing once it is answered or over", () => {
  const live = { id: "R2", status: "waiting", entries: [permission] };
  const waits = waitingIn(live);
  assert.equal(waits.permission?.title, "Edit a.rs");
  assert.equal(waits.asks, false);

  const answered = {
    ...live,
    entries: [permission, { kind: "answer", request: 0, option: "allow" }],
  };
  assert.equal(waitingIn(answered).permission, null);
  assert.equal(waitingIn({ ...live, status: "ended" }).permission, null, "a run over asks nothing");
  assert.deepEqual(waitingIn(null), { permission: null, asks: false });

  const question = { kind: "question", request: 1, message: "400 or 422?", fields: {} };
  assert.equal(waitingIn({ ...live, entries: [question] }).asks, true);
});

test("a plan approved over the Hub is sent as its gate in the open project sends it", () => {
  assert.deepEqual(approveBody("R40", new Set(["P1", "P3"]), "  Keep the diff small. "), {
    pipeline: "R40",
    acceptedProposals: ["P1", "P3"],
    extraInstructions: "Keep the diff small.",
  });
  assert.deepEqual(approveBody("R40", new Set(), "   "), {
    pipeline: "R40",
    acceptedProposals: [],
    extraInstructions: null,
  });
});
