import assert from "node:assert/strict";
import test from "node:test";

import {
  ARMED_FOR_MS,
  actOnSecondClick,
  isComposing,
  latestOnly,
  radioArrowKeys,
  webUrl,
} from "./dom.js";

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

test("an armed button disarms on its own after a while, and acting starts over", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { button, calls, fire } = setUp({ withArea: false });
  fire(button, "click");
  t.mock.timers.tick(ARMED_FOR_MS - 1);
  assert.deepEqual(calls, ["arm"]);
  t.mock.timers.tick(1);
  assert.deepEqual(calls, ["arm", "disarm"]);
  fire(button, "click");
  assert.deepEqual(calls, ["arm", "disarm", "arm"], "a click after it arms again");

  // Acted on: the next click arms again, and no late timer disarms it.
  fire(button, "click");
  fire(button, "click");
  assert.deepEqual(calls.slice(3), ["act", "arm"]);
  t.mock.timers.tick(ARMED_FOR_MS - 1);
  assert.deepEqual(calls.slice(3), ["act", "arm"]);
  // A blur while not armed does nothing.
  t.mock.timers.tick(1);
  fire(button, "blur");
  assert.deepEqual(calls.slice(3), ["act", "arm", "disarm"]);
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

test("webUrl passes a web address and refuses one that would run in the page", () => {
  assert.equal(webUrl("https://github.com/o/r/pull/1"), "https://github.com/o/r/pull/1");
  assert.equal(webUrl("http://ci.example/job/2"), "http://ci.example/job/2");
  for (const bad of [
    "javascript:fetch('api/run')",
    " JavaScript:alert(1)",
    "data:text/html,<script>1</script>",
    "api/run",
    "",
    null,
    undefined,
    42,
  ]) {
    assert.equal(webUrl(bad), "", String(bad));
  }
});

test("the arrow keys move between a group's radios and choose the one they reach", () => {
  const log = [];
  const radio = (name, disabled = false) => {
    const node = new EventTarget();
    node.disabled = disabled;
    node.focus = () => log.push(`focus ${name}`);
    node.click = () => log.push(`click ${name}`);
    return node;
  };
  const [a, b, c, d] = [radio("a"), radio("b", true), radio("c"), radio("d")];
  radioArrowKeys([a, b, c, d]);
  const press = (target, key, mods = {}) => {
    const event = new Event("keydown", { cancelable: true });
    Object.assign(event, { key, altKey: false, ctrlKey: false, metaKey: false, shiftKey: false });
    Object.assign(event, mods);
    target.dispatchEvent(event);
    return event.defaultPrevented;
  };
  assert.equal(press(a, "ArrowRight"), true);
  assert.deepEqual(log.splice(0), ["focus c", "click c"], "the disabled one passed over");
  press(a, "ArrowLeft");
  assert.deepEqual(log.splice(0), ["focus d", "click d"], "round from the first");
  press(d, "ArrowDown");
  assert.deepEqual(log.splice(0), ["focus a", "click a"], "round from the last");
  press(c, "ArrowUp");
  assert.deepEqual(log.splice(0), ["focus a", "click a"]);
  press(c, "Home");
  press(a, "End");
  assert.deepEqual(log.splice(0), ["focus a", "click a", "focus d", "click d"]);
  // On the one it is: focused, not chosen again.
  press(a, "Home");
  assert.deepEqual(log.splice(0), ["focus a"]);
  // Other keys, and a key with a modifier, are the browser's.
  assert.equal(press(a, "Enter"), false);
  assert.equal(press(a, "ArrowRight", { shiftKey: true }), false);
  assert.deepEqual(log, []);
});
