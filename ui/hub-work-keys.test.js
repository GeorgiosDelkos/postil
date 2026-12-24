import assert from "node:assert/strict";
import test from "node:test";

import { placeOfWorkKey, resolveWorkKey } from "./hub-work-keys.js";

const pipelines = [{ id: "P1", stages: [{ runId: "R1" }, { runId: "R2" }] }, { id: "R7" }];

test("a run's key leads to the pipeline it is a stage of, or to the thread it follows up", () => {
  const runs = [
    { id: "R3", followUpOf: "R2" },
    { id: "R5", parent: "R4" },
    { id: "R6", entries: [{ kind: "prompt", followUpOf: "R5" }] },
  ];
  const resolve = (key) => resolveWorkKey(key, { pipelines, runs });

  assert.deepEqual(resolve("pipeline:P1:stage:0"), { key: "pipeline:P1:stage:0", runId: null });
  assert.deepEqual(resolve("thread:R7"), { key: "pipeline:R7", runId: null });
  assert.deepEqual(resolve("thread:R2"), { key: "pipeline:P1", runId: "R2" });
  assert.deepEqual(resolve("thread:R3"), { key: "pipeline:P1", runId: "R3" });
  assert.deepEqual(resolve("thread:R6"), { key: "thread:R4", runId: "R6" });
  assert.deepEqual(resolve("thread:R9:review"), { key: "thread:R9:review", runId: null });
});

test("runs that follow each other up in a ring end the search", () => {
  const runs = [
    { id: "R1", parent: "R2" },
    { id: "R2", parent: "R1" },
  ];
  const resolved = resolveWorkKey("thread:R1", { pipelines: [], runs });
  assert.deepEqual(resolved, { key: "thread:R2", runId: "R1" });
});

test("a work key names an item of the Hub and the stage that shows it", () => {
  const issue = { id: "issue", kind: "issue", pipeline: { id: "P1" }, thread: { id: "T1" } };
  const pr = {
    id: "pr",
    kind: "pr",
    pipeline: { id: "P2", writablePr: true },
    prReviewPipeline: { id: "P3" },
    thread: { id: "T1" },
  };
  const thread = { id: "thread:T2", kind: "thread" };
  const notes = { id: "open-notes", kind: "notes" };
  const model = { byId: new Map([issue, pr, thread, notes].map((item) => [item.id, item])) };
  const place = (key, options) => {
    const found = placeOfWorkKey(key, model, options);

    return found && [found.item.id, found.stageId];
  };

  assert.equal(place("pipeline:P1")[0], "issue");
  assert.deepEqual(place("pipeline:P2:stage:1"), ["pr", "fix"]);
  assert.deepEqual(place("pipeline:P2", { prViewTab: "review" }), ["pr", "review_ci"]);
  assert.deepEqual(place("pipeline:P3"), ["pr", "review_ci"]);
  assert.deepEqual(place("thread:T1"), ["pr", "review_ci"], "before the issue it closes");
  assert.deepEqual(place("thread:T2"), ["thread:T2", "run"]);
  assert.deepEqual(place("thread:T2:review"), ["thread:T2", "peer_review"]);
  assert.deepEqual(place("note:N1"), ["open-notes", "notes"]);
  assert.equal(place("pipeline:gone"), null);
});
