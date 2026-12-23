import assert from "node:assert/strict";
import { test } from "node:test";

import { mapAll } from "../src/map-all.js";

// Lets every promise that can go on do so.
const settle = () => new Promise((resolve) => setImmediate(resolve));

// A `work` whose calls end when the test says so.
function held() {
  const calls = new Map();
  const work = (item) =>
    new Promise((resolve, reject) => calls.set(item, { resolve, reject }));

  return { calls, work };
}

test("runs at most `limit` at once and starts the next as soon as one ends", async () => {
  const { calls, work } = held();
  const all = mapAll(["a", "b", "c", "d"], work, 2);
  await settle();
  assert.deepEqual([...calls.keys()], ["a", "b"]);

  calls.get("b").resolve("B");
  await settle();
  assert.deepEqual([...calls.keys()], ["a", "b", "c"]);

  calls.get("c").resolve("C");
  await settle();
  calls.get("d").resolve("D");
  calls.get("a").resolve("A");
  assert.deepEqual(await all, ["A", "B", "C", "D"]);
});

test("runs one at a time without a limit", async () => {
  const { calls, work } = held();
  const all = mapAll(["a", "b"], work);
  await settle();
  assert.deepEqual([...calls.keys()], ["a"]);

  calls.get("a").resolve(1);
  await settle();
  calls.get("b").resolve(2);
  assert.deepEqual(await all, [1, 2]);
});

test("a failure rejects and starts nothing more", async () => {
  const { calls, work } = held();
  const all = mapAll(["a", "b", "c", "d"], work, 2);
  const failed = assert.rejects(all, /broken/);
  await settle();

  calls.get("a").reject(new Error("broken"));
  await failed;
  calls.get("b").resolve("B");
  await settle();
  assert.deepEqual([...calls.keys()], ["a", "b"]);
});

test("takes a limit above the number of items", async () => {
  assert.deepEqual(await mapAll([1, 2], async (n) => n, 10), [1, 2]);
  assert.deepEqual(await mapAll([], async (n) => n, 10), []);
});
