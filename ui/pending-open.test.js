import assert from "node:assert/strict";
import test from "node:test";

import {
  PENDING_PIPELINE,
  PENDING_VIEW,
  dropPendingFor,
  keepPending,
  takePending,
} from "./pending-open.js";

function setUp() {
  const kept = new Map();
  globalThis.sessionStorage = {
    getItem: (key) => kept.get(key) ?? null,
    setItem: (key, value) => kept.set(key, value),
    removeItem: (key) => kept.delete(key),
  };

  return kept;
}

test("what waits for a project is taken once", () => {
  setUp();
  assert.equal(takePending(PENDING_VIEW), null);

  keepPending(PENDING_VIEW, { repoPath: "/work/a", view: "map" });
  assert.deepEqual(takePending(PENDING_VIEW), { repoPath: "/work/a", view: "map" });
  assert.equal(takePending(PENDING_VIEW), null);
});

test("what is no JSON is dropped as it is taken, and throws", () => {
  const kept = setUp();
  kept.set(PENDING_PIPELINE, "{");
  assert.throws(() => takePending(PENDING_PIPELINE));
  assert.equal(kept.size, 0);
});

test("an open that will not happen drops what waits for its project alone", () => {
  const kept = setUp();
  keepPending(PENDING_VIEW, { repoPath: "/private/var/a", view: "code" });
  keepPending(PENDING_PIPELINE, { repoPath: "/var/b", pipelineId: "R1" });
  dropPendingFor("/var/a");
  assert.deepEqual([...kept.keys()], [PENDING_PIPELINE]);
});
