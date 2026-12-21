import assert from "node:assert/strict";
import test from "node:test";

import { planGateView } from "./plan-gate.js";

/** Answers each `fetch` with the next of `replies`: a list, or a status to fail with. */
function serve(t, replies) {
  const prev = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = prev;
  });
  const asked = [];
  globalThis.fetch = async (route) => {
    asked.push(route);
    const reply = replies.shift();
    if (typeof reply === "number") {
      return { ok: false, status: reply, text: async () => "unavailable" };
    }

    return { ok: true, status: 200, text: async () => JSON.stringify(reply) };
  };

  return asked;
}

test("a failed pipelines read keeps the last list and tells no one", async (t) => {
  const asked = serve(t, [[{ id: "P1" }, { id: "P2" }], 500, [{ id: "P2" }]]);
  const gate = planGateView();
  const seen = [];
  gate.onChange((list) => seen.push(list.map((p) => p.id)));

  await gate.sync();
  assert.deepEqual(seen, [["P1", "P2"]]);

  await gate.sync();
  assert.deepEqual(
    gate.pipelines().map((p) => p.id),
    ["P1", "P2"],
  );
  assert.equal(seen.length, 1, "the failed read told no one");

  await gate.sync();
  assert.deepEqual(seen, [["P1", "P2"], ["P2"]]);
  assert.deepEqual(asked, ["api/pipelines", "api/pipelines", "api/pipelines"]);
});

test("syncs asked during a read make one more read, and an unchanged list tells no one", async (t) => {
  const prevFetch = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = prevFetch;
  });
  let release;
  const first = new Promise((resolve) => {
    release = resolve;
  });
  let calls = 0;
  globalThis.fetch = async () => {
    calls += 1;
    if (calls === 1) await first;
    const list = calls === 1 ? [{ id: "OLD" }] : [{ id: "NEW" }];

    return { ok: true, status: 200, text: async () => JSON.stringify(list) };
  };
  const gate = planGateView();
  const seen = [];
  gate.onChange((list) => seen.push(list.map((p) => p.id)));
  const older = gate.sync();
  const newer = [gate.sync(), gate.sync(), gate.sync()];
  release();
  await Promise.all([older, ...newer]);
  assert.equal(calls, 2, "one read in flight, and one after it for the asks meanwhile");
  assert.deepEqual(
    gate.pipelines().map((p) => p.id),
    ["NEW"],
  );

  await gate.sync();
  assert.equal(calls, 3);
  assert.deepEqual(seen, [["OLD"], ["NEW"]], "the same list read again tells no one");
  assert.deepEqual(planGateView().pipelines(), [], "none before the first read");
});
