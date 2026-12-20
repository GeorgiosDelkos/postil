import assert from "node:assert/strict";
import test from "node:test";

import { armIn, armKey, confirmOf } from "./confirm-keys.js";
import { ARMED_FOR_MS, CONFIRM_AFTER_MS, actOnSecondClick, forgetArmed } from "./dom.js";

// Every button that acts on its second click, as its view arms it: `make(repo, thing, ask)`
// gives its options for the thing `thing` of the repository `repo` (the open one where the
// button takes none), asking `ask`; `asks` are two questions it may ask, or none when it asks
// only one; `lasting` whether nothing brings back what it does.
const BUTTONS = {
  "run dialog's Discard": {
    make: (repo, thing, tip) => confirmOf.runDiscard(thing, { tip }),
    asks: ["c1", "c2"],
    lasting: true,
  },
  "run dialog's Discard of a thread that only read": {
    make: (repo, thing, readOnly) => confirmOf.runDiscard(thing, { tip: "c1", readOnly }),
    asks: [true, false],
    lasting: true,
  },
  "Work view's Discard": {
    make: (repo, thing, tip) => confirmOf.threadDiscard(thing, { tip }),
    asks: ["c1", "c2"],
    lasting: true,
  },
  "Take the merge back": { make: (repo, thing) => confirmOf.takeBack(thing), lasting: false },
  "Work view's Merge": { make: (repo, thing) => confirmOf.threadMerge(thing), lasting: true },
  "Merge stage's Merge": {
    make: (repo, thing) => confirmOf.stageMerge(repo, thing),
    lasting: true,
    namesRepo: true,
  },
  "gate's Discard the plan": {
    make: (repo, thing) => confirmOf.gateDiscard(repo, thing),
    lasting: true,
    namesRepo: true,
  },
  "Work view's Delete": { make: (repo, thing) => confirmOf.workDelete(thing), lasting: true },
  "Hub's finished lane delete": {
    make: (repo, thing) => confirmOf.laneClear(thing),
    lasting: true,
  },
  "rail row's delete": { make: (repo, thing) => confirmOf.inboxDelete(thing), lasting: true },
  "rail's Clear of Done": {
    make: (repo, thing, count) => confirmOf.inboxClearDone(count),
    asks: [2, 3],
    lasting: true,
    oneThing: true,
  },
  "note card's delete": {
    make: (repo, thing) => confirmOf.noteDelete("card", thing),
    lasting: true,
  },
  "note dialog's Delete note": {
    make: (repo, thing) => confirmOf.noteDelete("dialog", thing),
    lasting: true,
  },
  "Work view note's Delete": {
    make: (repo, thing) => confirmOf.noteDelete("work", thing),
    lasting: true,
  },
  "plan's Delete": {
    make: (repo, thing) => confirmOf.planDelete(repo, thing),
    lasting: true,
    namesRepo: true,
  },
  "trace's delete": { make: (repo, thing) => confirmOf.traceDelete(thing), lasting: true },
  "Stop following a repository": {
    make: (repo) => confirmOf.repoUnfollow(repo),
    lasting: false,
    namesRepo: true,
    oneThing: true,
  },
};

// Draws a button armed by `options` as a view does, its calls logged in `calls` under `name`.
function draw(calls, name, options) {
  const button = Object.assign(new EventTarget(), { dataset: {}, isConnected: true });
  actOnSecondClick(button, {
    ...options,
    arm: () => calls.push(`${name} arm`),
    disarm: () => calls.push(`${name} disarm`),
    act: () => calls.push(`${name} act`),
  });
  return button;
}

const click = (button) => button.dispatchEvent(new Event("click"));

for (const [name, button] of Object.entries(BUTTONS)) {
  const { make, asks = [undefined], lasting, namesRepo = false, oneThing = false } = button;
  const options = (repo = "/r", thing = "R1", ask = asks[0]) => make(repo, thing, ask);

  test(`${name}: its key names the repository, the thing and the question`, () => {
    armIn("/r");
    const key = options().armKey;
    assert.equal(typeof key, "string");
    assert.ok(key.includes("/r"), `${key} names the repository`);
    if (!oneThing) assert.ok(key.includes("R1"), `${key} names the thing`);
    assert.equal(options().armKey, key, "the same for the same thing, drawn again");
    // Another repository's thing of the same id: open, or named.
    if (namesRepo) {
      assert.notEqual(options("/s").armKey, key);
    } else {
      armIn("/s");
      assert.notEqual(options().armKey, key);
      armIn("/r");
    }
    if (!oneThing) assert.notEqual(options("/r", "R2").armKey, key, "another thing");
    if (asks.length > 1) assert.notEqual(options("/r", "R1", asks[1]).armKey, key, "another ask");
  });

  test(`${name}: ${lasting ? "a double click only asks" : "a second click may come at once"}`, (t) => {
    t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
    armIn("/r");
    forgetArmed();
    assert.equal(options().confirmAfter, lasting ? CONFIRM_AFTER_MS : 0);
    const calls = [];
    const it = draw(calls, "it", options());
    click(it);
    t.mock.timers.tick(1);
    click(it);
    assert.deepEqual(calls, lasting ? ["it arm"] : ["it arm", "it act"]);
    forgetArmed();
  });

  test(`${name}: drawn again between the clicks, its second click acts`, (t) => {
    t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
    armIn("/r");
    forgetArmed();
    const calls = [];
    const first = draw(calls, "first", options());
    click(first);
    t.mock.timers.tick(CONFIRM_AFTER_MS);
    // A sync draws the view again: the old button is taken out and a new one drawn.
    first.isConnected = false;
    const again = draw(calls, "again", options());
    // Another thing's, or the same asking anew, is drawn at rest.
    if (!oneThing) draw(calls, "other", options("/r", "R2"));
    if (asks.length > 1) draw(calls, "anew", options("/r", "R1", asks[1]));
    assert.deepEqual(calls, ["first arm", "again arm"]);
    click(again);
    assert.deepEqual(calls, ["first arm", "again arm", "again act"]);
    // Left past its time, the one drawn after asks again.
    click(draw(calls, "late", options()));
    t.mock.timers.tick(ARMED_FOR_MS);
    draw(calls, "after", options());
    assert.deepEqual(calls.slice(3), ["late arm", "late disarm"]);
    forgetArmed();
  });

  test(`${name}: Enter held down does not answer`, () => {
    const it = draw([], "it", options());
    const repeat = Object.assign(new Event("keydown", { cancelable: true }), {
      key: "Enter",
      repeat: true,
    });
    it.dispatchEvent(repeat);
    assert.equal(repeat.defaultPrevented, true);
  });
}

test("Mark ready's keys name the repository and the pull request or thread", () => {
  armIn("/r");
  const thread = confirmOf.threadMarkReady("R1");
  const review = confirmOf.reviewMarkReady("P1");
  assert.ok(thread.includes("/r") && thread.includes("R1"));
  assert.ok(review.includes("/r") && review.includes("P1"));
  assert.notEqual(confirmOf.threadMarkReady("R2"), thread);
  assert.notEqual(thread, review, "a thread and a review of one id are two things");
  armIn("/s");
  assert.notEqual(confirmOf.threadMarkReady("R1"), thread);
  assert.notEqual(confirmOf.reviewMarkReady("P1"), review);
});

test("opening another repository forgets what was armed", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  armIn("/r");
  forgetArmed();
  const calls = [];
  const key = { armKey: "shared", confirmAfter: 0 };
  click(draw(calls, "first", key));
  armIn("/r");
  draw(calls, "same", key);
  armIn("/s");
  draw(calls, "other", key);
  assert.deepEqual(calls, ["first arm", "same arm"]);
});

test("a key with no question asks none, and one of two names is not another's", () => {
  assert.equal(armKey("merge", "R1", { repo: "/r" }), "merge:/r\nR1");
  assert.equal(armKey("merge", "R1", { repo: "/r", ask: "now" }), "merge:/r\nR1?now");
  assert.notEqual(armKey("merge", "R1", { repo: "/r" }), armKey("merge", "R1", { repo: "/r2" }));
});
