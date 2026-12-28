import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";

import {
  changeKept,
  claimKept,
  followKept,
  isPostedElsewhere,
  keptMark,
  keptValue,
  keptValues,
  readKept,
  releaseKept,
} from "./kept.js";

// Postil's side (src/kept.rs), and what the page said of it.
let stores;
let problem;
// Holds back the answer to a read, or to a change, that Postil has given already.
let holds;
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
  holds = {};
  globalThis.fetch = async (_route, init) => {
    // The request is under way for a moment, as a real one is.
    await new Promise((resolve) => setImmediate(resolve));
    if (problem) return answer(problem, 500);
    const reply = init
      ? answer(keep(JSON.parse(init.body)))
      : answer(Object.fromEntries([...stores].map(([name, kept]) => [name, [...kept]])));
    await (init ? holds.change : holds.read);

    return reply;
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

test("a read answered after a change was does not take it back", async (t) => {
  elsewhere("replies", "a", "old");
  await readKept();
  const { promise, resolve } = Promise.withResolvers();
  holds.read = promise;
  t.after(resolve);
  const reading = readKept();
  await settled();
  changeKept("replies", "a", () => "new");
  await settled();
  resolve();
  await reading;
  assert.equal(keptValue("replies", "a"), "new");
});

test("a read answered before a change is does not make it twice", async (t) => {
  elsewhere("replies", "a", "one");
  await readKept();
  const { promise, resolve } = Promise.withResolvers();
  holds.change = promise;
  t.after(resolve);
  changeKept("replies", "a", (kept) => `${kept} two`);
  await settled();
  await readKept();
  assert.equal(keptValue("replies", "a"), "one two");
  resolve();
  await settled();
  assert.equal(keptValue("replies", "a"), "one two");
});

test("one window posts what is kept, as long as it is what it shows", async () => {
  const text = "Reads well";
  elsewhere("own-reviews", "p", { text });
  await readKept();
  await claimKept("own-reviews", "p");
  const mine = JSON.parse(stores.get("own-reviews").get("p"));
  assert.equal(mine.text, text);
  assert.ok(mine.posting.by);
  assert.equal(isPostedElsewhere("own-reviews", "p"), false);
  releaseKept("own-reviews", "p", (kept) => kept);
  await settled();
  assert.equal(stores.get("own-reviews").get("p"), JSON.stringify({ text }));

  // Another window is at it, then took the words away; one that closed meanwhile holds nothing.
  const posting = { by: "other", at: Date.now() };
  elsewhere("own-reviews", "p", { text, posting });
  await assert.rejects(claimKept("own-reviews", "p"), /is posting it/);
  assert.equal(isPostedElsewhere("own-reviews", "p"), true);
  stores.get("own-reviews").delete("p");
  await assert.rejects(claimKept("own-reviews", "p"), /changed it/);
  elsewhere("own-reviews", "p", { text, posting: { ...posting, at: 1 } });
  await readKept();
  await claimKept("own-reviews", "p");
  releaseKept("own-reviews", "p", () => null);
  await settled();
  assert.equal(stores.get("own-reviews").size, 0);
});

test("a post another window never ended holds nothing for good, whatever reads fail", async (t) => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: Date.now() });
  const drain = async () => {
    for (let at = 0; at < 20; at += 1) await new Promise((resolve) => setImmediate(resolve));
  };
  elsewhere("replies", "p", { text: "Yes", posting: { by: "other", at: Date.now() } });
  await readKept();
  assert.equal(isPostedElsewhere("replies", "p"), true);

  // A read that fails stops no looking, and one just after the mark is old tells of it.
  problem = "gone";
  t.mock.timers.tick(2000);
  await drain();
  problem = null;
  const mark = keptMark("replies", "p");
  changes = 0;
  t.mock.timers.tick(180_000);
  await drain();
  assert.equal(isPostedElsewhere("replies", "p"), false);
  assert.notEqual(keptMark("replies", "p"), mark);
  assert.equal(changes, 1);
  await readKept();
  assert.equal(changes, 1);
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

  // Still so once the window is used again, which was said.
  const { fetch } = globalThis;
  globalThis.fetch = (route, init) => (init ? answer("disk full", 500) : fetch(route));
  problem = null;
  await readKept();
  await settled();
  assert.equal(errors.length, 1);

  globalThis.fetch = fetch;
  await readKept();
  await settled();
  assert.equal(stores.get("replies").get("a"), '"on"');
});
