// The tests of ui/work-tree-pipeline.js, run by `node --test ui/*.test.js`.

import assert from "node:assert/strict";
import { test } from "node:test";
import { turnBehindStage } from "./work-tree-pipeline.js";

const LANE = {
  id: "R1",
  implementRunId: "R2",
  stages: [
    { runId: "R1", agent: "Planner" },
    { runId: "R2", agent: "Builder" },
    { runId: "R3", agent: "Judge" },
    { runId: null, agent: "Skipped" },
  ],
};
const run = (id, of) => ({ id, agent: "Builder", ...(of && { followUp: { of } }) });

test("a follow-up of a pipeline's judge or planner goes to the implementer's latest turn", () => {
  const views = [run("R1"), run("R2"), run("R3"), run("R4", "R2")];
  for (const stage of ["R1", "R3"]) {
    assert.deepEqual(turnBehindStage(stage, [LANE], views), { thread: "R1", turn: views[3] });
  }
});

test("the implementer's run is named with its stage's agent until it is read", () => {
  assert.deepEqual(turnBehindStage("R3", [LANE], [run("R3")]), {
    thread: "R1",
    turn: { id: "R2", agent: "Builder" },
  });
});

test("a try before a retry, followed up, goes to the retry's latest turn", () => {
  const retried = {
    id: "R1",
    implementRunId: "R3",
    stages: [{ runId: "R3", agent: "Builder" }],
    historyRunIds: ["R1", "R2"],
  };
  const views = [run("R1"), run("R2", "R1"), run("R3")];
  assert.equal(turnBehindStage("R1", [retried], views).turn, views[2]);

  // A follow-up of the work itself is kept among the earlier runs too.
  const followed = { ...retried, implementRunId: "R1", stages: [{ runId: "R1" }] };
  assert.equal(turnBehindStage("R1", [followed], views.slice(0, 2)), null);
});

test("the implementer's run, a run of no pipeline and one followed already keep their own thread", () => {
  assert.equal(turnBehindStage("R2", [LANE], [run("R2")]), null);
  assert.equal(turnBehindStage("R9", [LANE], [run("R9")]), null);
  assert.equal(turnBehindStage("R3", [LANE], [run("R2"), run("R3"), run("R5", "R3")]), null);
});
