import assert from "node:assert/strict";
import { test } from "node:test";

import { parseDuration } from "../src/duration.js";
import { startPolling } from "../src/poller.js";

test("reads durations", () => {
  assert.equal(parseDuration("30s"), 30);
  assert.equal(parseDuration("5m"), 300);
  assert.equal(parseDuration("2h"), 7200);
  assert.throws(() => parseDuration("soon"));
});

test("polls at the interval configured", () => {
  let every;
  const timers = { setInterval: (_, ms) => (every = ms), clearInterval() {} };
  startPolling({ pollEvery: "30s" }, () => {}, timers);
  assert.equal(every, 30_000);
});
