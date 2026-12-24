import assert from "node:assert/strict";
import test from "node:test";

import { waitMark, waitingIn } from "./hub-answer.js";
import { approveBody, planLists } from "./hub-answer-gate.js";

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

test("an open sheet knows from the Hub's next read when what it shows was answered elsewhere", () => {
  const waiting = { runId: "R9", kind: "permission", title: "Edit a.rs" };
  const item = (pipeline) => ({ repoPath: "/api", kind: "issue", number: 6, pipeline });
  const request = { kind: "request", repoPath: "/api", pipelineId: "R8", runId: "R9" };
  const before = waitMark(request, [item({ id: "R8", status: "running", waiting })]);
  assert.equal(before.waits, true);
  const after = waitMark(request, [item({ id: "R8", status: "running" })]);
  assert.equal(after.waits, false, "answered in another window");
  assert.notEqual(after.mark, before.mark);
  const asked = waitMark(request, [
    item({ id: "R8", status: "running", waiting: { ...waiting, title: "Run cargo test" } }),
  ]);
  assert.equal(asked.waits, true);
  assert.notEqual(asked.mark, before.mark, "the same run asks anew");
  // The same pipeline id in another repository is another pipeline.
  assert.equal(
    waitMark(request, [{ ...item({ id: "R8", status: "running" }), repoPath: "/web" }]),
    null,
  );

  const gate = { kind: "gate", repoPath: "/api", pipelineId: "R8" };
  assert.equal(waitMark(gate, [item({ id: "R8", status: "awaitingGate" })]).waits, true);
  assert.equal(waitMark(gate, [item({ id: "R8", status: "running" })]).waits, false);
  assert.equal(waitMark(gate, []), null);
});

// #308: the sheet shows a plan's invariants, risks and tests, as the open project's gate does,
// under the same names, and leaves out the empty ones.
test("a plan over the Hub lists what must stay true, its risks and its tests", () => {
  const plan = {
    summary: "Round once",
    invariants: ["Totals stay exact"],
    risks: [],
    tests: ["fees_round_once", "totals_match"],
  };
  assert.deepEqual(planLists(plan), [
    ["What must stay true", ["Totals stay exact"]],
    ["Tests", ["fees_round_once", "totals_match"]],
  ]);
  assert.deepEqual(planLists(null), []);
  assert.deepEqual(planLists({ risks: ["Rounding drifts"] }), [["Risks", ["Rounding drifts"]]]);
});
