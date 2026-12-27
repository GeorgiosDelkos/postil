import assert from "node:assert/strict";
import test from "node:test";

import {
  ARMED_FOR_MS,
  CONFIRM_AFTER_MS,
  HOLD_MS,
  actOnSecondClick,
  forgetArmed,
} from "./second-click.js";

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

test("a question that changed between the clicks is asked again, by a hold too", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  const button = new EventTarget();
  const calls = [];
  let question = null;
  actOnSecondClick(button, {
    asks: () => question,
    arm: () => calls.push(question),
    disarm: () => {},
    act: () => calls.push("act"),
  });
  const click = () => button.dispatchEvent(new Event("click"));
  const press = () => button.dispatchEvent(Object.assign(new Event("pointerdown"), { button: 0 }));
  click();
  question = "not posted";
  click();
  assert.deepEqual(calls, [null, "not posted"]);
  click();
  assert.deepEqual(calls.splice(0), [null, "not posted", "act"]);

  // Held down it asks as well, and the click of its release answers nothing.
  press();
  t.mock.timers.tick(HOLD_MS);
  click();
  assert.deepEqual(calls, ["not posted"]);
  press();
  t.mock.timers.tick(HOLD_MS);
  assert.deepEqual(calls, ["not posted", "act"]);
});

test("a button held down acts once, and the click of its release counts for nothing", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { button, calls, fire } = setUp({ withArea: false });
  const press = () => button.dispatchEvent(Object.assign(new Event("pointerdown"), { button: 0 }));
  press();
  t.mock.timers.tick(HOLD_MS - 1);
  fire(button, "pointerup");
  t.mock.timers.tick(HOLD_MS);
  assert.deepEqual(calls, [], "let go too early");

  press();
  t.mock.timers.tick(HOLD_MS);
  assert.deepEqual(calls, ["act"]);
  fire(button, "pointerup");
  fire(button, "click");
  assert.deepEqual(calls, ["act"]);
});

test("a right click, with Ctrl or after the press, holds nothing down", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { button, calls, fire } = setUp({ withArea: false });
  const press = (init) =>
    button.dispatchEvent(Object.assign(new Event("pointerdown"), { button: 0, ...init }));
  press({ ctrlKey: true });
  t.mock.timers.tick(HOLD_MS);
  press();
  fire(button, "contextmenu");
  t.mock.timers.tick(HOLD_MS);
  assert.deepEqual(calls, []);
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

// Draws buttons as a view does, each logged in `calls` under its name: `armKey` is
// `actOnSecondClick`'s, and `focusKey` the button's own.
function drawer(calls) {
  return (name, { armKey = null, focusKey = null } = {}) => {
    const button = Object.assign(new EventTarget(), {
      dataset: focusKey ? { focusKey } : {},
      isConnected: true,
    });
    actOnSecondClick(button, {
      armKey,
      arm: () => calls.push(`${name} arm`),
      disarm: () => calls.push(`${name} disarm`),
      act: () => calls.push(`${name} act`),
    });
    return button;
  };
}

const click = (button) => button.dispatchEvent(new Event("click"));

test("with `confirmAfter`, a double click arms only, and a later click acts", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  const button = new EventTarget();
  const calls = [];
  actOnSecondClick(button, {
    confirmAfter: CONFIRM_AFTER_MS,
    arm: () => calls.push("arm"),
    disarm: () => calls.push("disarm"),
    act: () => calls.push("act"),
  });
  button.dispatchEvent(new Event("click"));
  t.mock.timers.tick(CONFIRM_AFTER_MS - 1);
  button.dispatchEvent(new Event("click"));
  assert.deepEqual(calls, ["arm"], "the second click of a double click");
  t.mock.timers.tick(1);
  button.dispatchEvent(new Event("click"));
  assert.deepEqual(calls, ["arm", "act"]);
});

test("Enter or Space held down does not click again", () => {
  const { button } = setUp({ withArea: false });
  const key = (init) => {
    const event = Object.assign(new Event("keydown", { cancelable: true }), init);
    button.dispatchEvent(event);
    return event.defaultPrevented;
  };
  assert.equal(key({ key: "Enter", repeat: false }), false);
  assert.equal(key({ key: "Enter", repeat: true }), true);
  assert.equal(key({ key: " ", repeat: true }), true);
  assert.equal(key({ key: "a", repeat: true }), false);
});

test("a button drawn again keeps when it was armed: a double click across a redraw arms only", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  forgetArmed();
  const calls = [];
  const draw = (name) => {
    const button = Object.assign(new EventTarget(), { dataset: {}, isConnected: true });
    actOnSecondClick(button, {
      armKey: "merge:R1",
      confirmAfter: CONFIRM_AFTER_MS,
      arm: () => calls.push(`${name} arm`),
      disarm: () => calls.push(`${name} disarm`),
      act: () => calls.push(`${name} act`),
    });
    return button;
  };
  click(draw("first"));
  t.mock.timers.tick(100);
  const second = draw("second");
  click(second);
  assert.deepEqual(calls, ["first arm", "second arm"]);
  t.mock.timers.tick(CONFIRM_AFTER_MS);
  click(second);
  assert.deepEqual(calls, ["first arm", "second arm", "second act"]);
  forgetArmed();
});

test("a button drawn again in place of one armed is armed, until the first would disarm", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  forgetArmed();
  const calls = [];
  const drawn = drawer(calls);
  const draw = (name, armKey = "take-back:R1") => drawn(name, { armKey });
  const first = draw("first");
  click(first);
  t.mock.timers.tick(1000);

  // Drawn again: the old one is taken out, and the blur its removal may send disarms nothing.
  const second = draw("second");
  first.isConnected = false;
  first.dispatchEvent(new Event("blur"));

  // One of another key is not.
  draw("other", "take-back:R2");
  assert.deepEqual(calls, ["first arm", "second arm"]);
  click(second);
  assert.deepEqual(calls.slice(2), ["second act"]);

  // Acted on, the next one drawn is not armed.
  const third = draw("third");
  click(third);
  assert.deepEqual(calls.slice(3), ["third arm"]);

  // Drawn again late, it disarms when the first would have, and one drawn after is not armed.
  calls.length = 0;
  t.mock.timers.tick(ARMED_FOR_MS - 1);
  const fourth = draw("fourth");
  third.isConnected = false;
  t.mock.timers.tick(1);
  draw("fifth");
  assert.deepEqual(calls, ["fourth arm", "fourth disarm"]);

  // Losing the focus while drawn disarms it, and the one drawn after it is not armed.
  click(fourth);
  fourth.dispatchEvent(new Event("blur"));
  draw("sixth");
  assert.deepEqual(calls.slice(2), ["fourth arm", "fourth disarm"]);
});

test("the same action drawn for another thing is never armed by the first one's click", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  forgetArmed();
  const calls = [];
  const draw = drawer(calls);
  // WebKit focuses no clicked button, so no blur disarms plan A's Delete when plan B is opened.
  const a = draw("A", { focusKey: "plan-delete:A" });
  click(a);
  t.mock.timers.tick(1500);
  a.isConnected = false;
  const b = draw("B", { focusKey: "plan-delete:B" });
  click(b);
  assert.deepEqual(calls, ["A arm", "B arm"], "one click on B only arms it");

  // Nor with an `armKey`, which names the thing acted on.
  calls.length = 0;
  click(draw("R1", { armKey: "take-back:R1" }));
  t.mock.timers.tick(1500);
  click(draw("R2", { armKey: "take-back:R2" }));
  assert.deepEqual(calls, ["R1 arm", "R2 arm"]);

  // A focus key alone carries nothing, even the same one drawn again.
  calls.length = 0;
  forgetArmed();
  click(draw("first", { focusKey: "discard-gate:P1" }));
  draw("again", { focusKey: "discard-gate:P1" });
  assert.deepEqual(calls, ["first arm"]);
});

test("going to another thread, item or plan forgets what was armed", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  forgetArmed();
  const calls = [];
  const draw = drawer(calls);
  const first = draw("first", { armKey: "take-back:R1" });
  click(first);
  first.isConnected = false;
  forgetArmed();
  const back = draw("back", { armKey: "take-back:R1" });
  assert.deepEqual(calls, ["first arm"], "drawn at rest on coming back");
  click(back);
  assert.deepEqual(calls, ["first arm", "back arm"]);
});

test("a hold that acts forgets what was armed", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  forgetArmed();
  const calls = [];
  const draw = drawer(calls);
  const first = draw("first", { armKey: "delete:R1" });
  click(first);
  t.mock.timers.tick(100);
  first.isConnected = false;
  const held = draw("held", { armKey: "delete:R1" });
  held.dispatchEvent(Object.assign(new Event("pointerdown"), { button: 0 }));
  t.mock.timers.tick(HOLD_MS);
  held.dispatchEvent(new Event("pointerup"));
  held.dispatchEvent(new Event("click"));
  draw("after", { armKey: "delete:R1" });
  assert.deepEqual(calls, ["first arm", "held arm", "held act"]);
});
