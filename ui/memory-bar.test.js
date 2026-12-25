import assert from "node:assert/strict";
import { test } from "node:test";

import { memoryRing } from "./memory-bar.js";

const ready = { state: { kind: "ready", path: "/bin/hippius-mem" } };
const checking = { state: null };
const loaded = (tookMs, count = 3) => ({ path: "src/a.rs", state: "ready", tookMs, count });
const ringOf = (asked) => memoryRing({ memory: ready, isOn: true, load: null, ...asked });

test("the ring is green for a quick load, orange for a slow one, and says how long it took", () => {
  const quick = ringOf({ load: loaded(240) });
  assert.deepEqual([quick.tone, quick.text], ["work", "240 ms"]);
  assert.equal(quick.says, "3 memories for a.rs, loaded in 240 ms");

  const slow = ringOf({ load: loaded(2340, 1) });
  assert.deepEqual([slow.tone, slow.text], ["you", "2.3 s"]);
  assert.equal(slow.says, "1 memory for a.rs, loaded in 2.3 s, slow");

  // No time is known: neither shown nor called slow.
  const untimed = ringOf({ load: loaded(null, 0) });
  assert.deepEqual([untimed.tone, untimed.text], ["work", ""]);
  assert.equal(untimed.says, "no memories for a.rs");
});

test("the ring turns while memories load, and goes orange once that is slow", () => {
  const loading = (waitedMs) => ringOf({ load: { path: "a.rs", state: "loading", waitedMs } });

  assert.deepEqual([loading(300).isBusy, loading(300).tone], [true, "work"]);
  assert.deepEqual([loading(5000).isBusy, loading(5000).tone], [true, "you"]);
});

test("the ring is red with the reason when hippius-mem fails its check or a load", () => {
  const failed = ringOf({ load: { path: "a.rs", state: "failed", problem: "exited twice" } });
  assert.deepEqual([failed.tone, failed.says], ["fail", "exited twice"]);

  const memory = { state: { kind: "unconfigured", problem: "bucket unreachable\n" } };
  const unhealthy = ringOf({ memory, load: loaded(10) });
  assert.equal(unhealthy.tone, "fail");
  assert.match(unhealthy.says, /bucket unreachable$/);

  const gone = ringOf({ memory: { state: { kind: "missing" } } });
  assert.equal(gone.tone, "fail", "agents are to get a memory that is not there");
});

test("there is no ring without a memory, and a check takes none away", () => {
  assert.equal(ringOf({ memory: { state: { kind: "missing" } }, isOn: false }), null);
  assert.equal(ringOf({ memory: { state: { kind: "unconfigured", problem: null } } }), null);
  assert.equal(ringOf({ memory: null }), null);

  assert.equal(ringOf({ memory: checking }), null, "not known to be there yet");
  assert.equal(ringOf({ memory: checking, wasShown: true }).isUnknown, true);
  assert.equal(ringOf({ memory: checking, load: loaded(90) }).text, "90 ms");
});
