import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";

import { changeKept, followKept, keptMark, keptValue, keptValues, readKept } from "./kept.js";

// Postil's side (src/kept.rs), and what the page said of it.
let stores;
let problem;
let changes;
const errors = [];
const settled = () => new Promise((resolve) => setTimeout(resolve, 20));

const answer = (body, status = 200) => new Response(JSON.stringify(body), { status });

function keep({ store, key, was, now }) {
  const kept = stores.get(store) ?? new Map();
  stores.set(store, kept);
  const text = kept.get(key) ?? null;
  if (text !== was && text !== now) return { done: false, text };

  if (now === null) kept.delete(key);
  else kept.set(key, now);

  return { done: true, text: now };
}

globalThis.window = { addEventListener() {} };
void followKept({
  onChange: () => (changes += 1),
  onError: (text) => errors.push(text),
});

beforeEach(async () => {
  stores = new Map();
  problem = null;
  globalThis.fetch = async (_route, init) => {
    // The request is under way for a moment, as a real one is.
    await new Promise((resolve) => setImmediate(resolve));
    if (problem) return answer(problem, 500);
    if (init) return answer(keep(JSON.parse(init.body)));

    return answer(Object.fromEntries([...stores].map(([name, kept]) => [name, [...kept]])));
  };
  await readKept();
  changes = 0;
  errors.length = 0;
});

const elsewhere = (store, key, value) =>
  stores.set(store, (stores.get(store) ?? new Map()).set(key, JSON.stringify(value)));

test("a change shows at once, and those made while one is sent follow it", async () => {
  changeKept("replies", "a", () => "T");
  changeKept("replies", "a", (kept) => `${kept}w`);
  changeKept("replies", "a", (kept) => `${kept}o`);
  assert.equal(keptValue("replies", "a"), "Two");
  await settled();
  assert.equal(stores.get("replies").get("a"), '"Two"');

  changeKept("replies", "a", () => null);
  assert.equal(keptValue("replies", "a"), null);
  assert.equal(keptValues("replies").size, 0);
  await settled();
  assert.equal(stores.get("replies").size, 0);
  assert.equal(changes, 0, "none was another window's");
});

test("a change is made again on what another window put there meanwhile", async () => {
  const add = (word) => (kept) => [...(kept ?? []), word];
  elsewhere("viewed-files", "p", ["theirs"]);
  const mark = keptMark("viewed-files", "p");
  changeKept("viewed-files", "p", add("mine"));
  await settled();
  assert.deepEqual(keptValue("viewed-files", "p"), ["theirs", "mine"]);
  assert.equal(stores.get("viewed-files").get("p"), '["theirs","mine"]');
  assert.notEqual(keptMark("viewed-files", "p"), mark);
  assert.equal(changes, 1);
});

test("what another window changed or took away is read, and told once", async () => {
  elsewhere("replies", "a", "one");
  elsewhere("replies", "b", "two");
  await readKept();
  assert.deepEqual([...keptValues("replies")].sort(), [
    ["a", "one"],
    ["b", "two"],
  ]);
  assert.equal(changes, 1);
  await readKept();
  assert.equal(changes, 1, "nothing is new");

  stores.get("replies").delete("a");
  await readKept();
  assert.equal(keptValue("replies", "a"), null);
  assert.equal(changes, 2);
});

test("what is read does not take back a change made while it was", async () => {
  elsewhere("replies", "a", "old");
  await readKept();
  const reading = readKept();
  changeKept("replies", "a", () => "new");
  await reading;
  await settled();
  assert.equal(keptValue("replies", "a"), "new");
  assert.equal(stores.get("replies").get("a"), '"new"');
});

test("what could not be kept is said once, and kept once it can be", async () => {
  problem = "disk full";
  changeKept("replies", "a", () => "o");
  await settled();
  changeKept("replies", "a", () => "on");
  await settled();
  assert.equal(errors.length, 1);
  assert.match(errors[0], /not being kept: .*disk full/);
  assert.equal(keptValue("replies", "a"), "on");

  problem = null;
  await readKept();
  await settled();
  assert.equal(stores.get("replies").get("a"), '"on"');
});
