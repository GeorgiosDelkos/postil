import assert from "node:assert/strict";
import test from "node:test";

import { actOnSecondClick, isComposing, latestOnly } from "./dom.js";

// A button and its area as plain event targets, and a log of what the helper called.
function setUp({ withArea }) {
  const button = new EventTarget();
  const area = withArea ? new EventTarget() : null;
  const calls = [];
  actOnSecondClick(button, {
    area,
    arm: () => calls.push("arm"),
    disarm: () => calls.push("disarm"),
    act: () => calls.push("act"),
  });
  const fire = (target, type) => target.dispatchEvent(new Event(type));
  return { button, area, calls, fire };
}

test("the first click arms and the second acts", () => {
  const { button, calls, fire } = setUp({ withArea: false });
  fire(button, "click");
  assert.deepEqual(calls, ["arm"]);
  fire(button, "click");
  assert.deepEqual(calls, ["arm", "act"]);
});

test("losing the focus between the clicks starts over", () => {
  const { button, calls, fire } = setUp({ withArea: false });
  fire(button, "click");
  fire(button, "blur");
  fire(button, "click");
  assert.deepEqual(calls, ["arm", "disarm", "arm"]);
});

test("leaving the area between the clicks starts over", () => {
  const { button, area, calls, fire } = setUp({ withArea: true });
  fire(button, "click");
  fire(area, "mouseleave");
  fire(button, "click");
  assert.deepEqual(calls, ["arm", "disarm", "arm"]);
});

test("without an area, the pointer leaving the button keeps it armed", () => {
  const { button, calls, fire } = setUp({ withArea: false });
  fire(button, "click");
  fire(button, "mouseleave");
  fire(button, "click");
  assert.deepEqual(calls, ["arm", "act"]);
});

test("latestOnly sends one body at a time and skips those a newer one replaced", async () => {
  const sent = [];
  const waiting = [];
  const send = latestOnly(async (body) => {
    sent.push(body);
    await new Promise((resolve) => waiting.push(resolve));
    if (body === "b") throw new Error("lost");
  });
  const first = send("a");
  send("b");
  send("c");
  assert.deepEqual(sent, ["a"], "the next waits for the first");
  waiting.shift()();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(sent, ["a", "c"], "b was replaced before it went");
  send("d");
  waiting.shift()();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(sent, ["a", "c", "d"]);
  waiting.shift()();
  await first;

  // A send that throws does not stop the next one.
  const failing = latestOnly(async (body) => {
    sent.push(body);
    if (body === "x") throw new Error("lost");
  });
  failing("x");
  await failing("y");
  assert.deepEqual(sent.slice(-2), ["x", "y"]);
});

test("a key of an input method's composition is told from a command", () => {
  assert.equal(isComposing({ isComposing: true, keyCode: 27 }), true);
  assert.equal(isComposing({ isComposing: false, keyCode: 229 }), true);
  assert.equal(isComposing({ isComposing: false, keyCode: 27 }), false);
  assert.equal(isComposing({ keyCode: 13 }), false);
});
