import assert from "node:assert/strict";
import test from "node:test";

import {
  ARMED_FOR_MS,
  CONFIRM_AFTER_MS,
  HOLD_MS,
  actOnSecondClick,
  composingGate,
  countText,
  forgetArmed,
  isComposing,
  keepFocus,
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
    node.getAttribute = () => null;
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

// A radio of a group: a plain event target that reads its own aria-checked, and whose click
// does what a browser's does, firing the click listeners.
function fakeRadio(checked = false, disabled = false) {
  const node = new EventTarget();
  node.disabled = disabled;
  node.tabIndex = 0;
  node.getAttribute = (name) => (name === "aria-checked" ? String(checked) : null);
  node.focus = () => {};
  node.click = () => node.dispatchEvent(new Event("click"));

  return node;
}

test("a radio group is one tab stop, on its checked radio, and the stop follows the choice", () => {
  const stops = (radios) => radios.map((each) => each.tabIndex);
  const group = [fakeRadio(), fakeRadio(false, true), fakeRadio(true), fakeRadio()];
  radioArrowKeys(group);
  assert.deepEqual(stops(group), [-1, -1, 0, -1], "the checked one");

  const press = (target, key) => {
    const event = new Event("keydown", { cancelable: true });
    Object.assign(event, { key, altKey: false, ctrlKey: false, metaKey: false, shiftKey: false });
    target.dispatchEvent(event);
  };
  press(group[2], "ArrowRight");
  assert.deepEqual(stops(group), [-1, -1, -1, 0], "moved by an arrow");
  group[0].click();
  assert.deepEqual(stops(group), [0, -1, -1, -1], "moved by a click");

  const none = [fakeRadio(false, true), fakeRadio(), fakeRadio()];
  radioArrowKeys(none);
  assert.deepEqual(stops(none), [-1, 0, -1], "none checked: the first that can be chosen");
});

// A page of boxes: each has a key and a caret; `document.activeElement` follows focus().
function focusPage() {
  const body = { isConnected: true };
  const doc = { body, activeElement: body };
  const inside = new Set();
  const box = (key, look = "", text = "") => {
    const node = {
      isConnected: true,
      dataset: key ? { focusKey: key } : {},
      textContent: text,
      getAttribute: (name) => (name === "class" ? look : null),
      value: "hello",
      selectionStart: 2,
      selectionEnd: 3,
      selectionDirection: "forward",
      focus(options) {
        doc.activeElement = node;
        node.focusOptions = options ?? null;
      },
      focusOptions: null,
      setSelectionRange(start, end, direction) {
        Object.assign(node, {
          selectionStart: start,
          selectionEnd: end,
          selectionDirection: direction,
        });
      },
    };
    inside.add(node);
    return node;
  };
  const container = {
    contains: (node) => inside.has(node),
    querySelector: (selector) =>
      [...inside].find(
        (node) => node.isConnected && selector.includes(`"${node.dataset.focusKey}"`),
      ) ?? null,
    getElementsByClassName: (look) =>
      [...inside].filter((node) => node.isConnected && node.getAttribute("class") === look),
  };

  // Takes `node` out, as replaceChildren does, which drops its focus.
  const takeOut = (node) => {
    node.isConnected = false;
    if (doc.activeElement === node) doc.activeElement = body;
  };

  return { doc, body, box, container, takeOut };
}

test("keepFocus gives the focus back to a box put back as it was, unless another took it", (t) => {
  const page = focusPage();
  const saved = globalThis.document;
  globalThis.document = page.doc;
  globalThis.CSS ??= { escape: (text) => text };
  t.after(() => {
    globalThis.document = saved;
  });
  const form = page.box(null);
  form.focus();
  keepFocus(page.container, () => {
    page.takeOut(form);
    form.isConnected = true;
  });
  assert.equal(page.doc.activeElement, form, "a kept node without a key gets it back");

  const other = page.box(null);
  keepFocus(page.container, () => {
    page.takeOut(form);
    form.isConnected = true;
    other.focus();
  });
  assert.equal(page.doc.activeElement, other, "the box the rebuild focused keeps it");

  const old = page.box("k");
  old.focus();
  old.selectionStart = 1;
  old.selectionEnd = 4;
  const fresh = page.box("k");
  fresh.isConnected = false;
  keepFocus(page.container, () => {
    page.takeOut(old);
    fresh.isConnected = true;
  });
  assert.equal(page.doc.activeElement, fresh, "a replaced box, by its key");
  assert.deepEqual([fresh.selectionStart, fresh.selectionEnd], [1, 4], "with its caret");

  const keyless = page.box(null);
  keyless.focus();
  keepFocus(page.container, () => page.takeOut(keyless));
  assert.equal(page.doc.activeElement, page.body, "a replaced box without a key is let go");
});

test("a redraw asked for while an input method composes waits for its end, once", () => {
  const dialog = new EventTarget();
  let drawn = 0;
  const gate = composingGate(dialog, () => (drawn += 1));
  assert.equal(gate.held(), false, "nothing composes yet");

  dialog.dispatchEvent(new Event("compositionstart"));
  assert.equal(gate.held(), true);
  assert.equal(gate.held(), true);
  assert.equal(drawn, 0);
  dialog.dispatchEvent(new Event("compositionend"));
  assert.equal(drawn, 1, "two held redraws are one");

  // A composition with no redraw asked for draws nothing at its end.
  dialog.dispatchEvent(new Event("compositionstart"));
  dialog.dispatchEvent(new Event("compositionend"));
  assert.equal(drawn, 1);
  assert.equal(gate.held(), false);
});

test("a dialog closed mid-composition holds nothing back when opened again", () => {
  const dialog = new EventTarget();
  let drawn = 0;
  const gate = composingGate(dialog, () => (drawn += 1));
  dialog.dispatchEvent(new Event("compositionstart"));
  assert.equal(gate.held(), true);
  dialog.dispatchEvent(new Event("close"));
  assert.equal(gate.held(), false);
  dialog.dispatchEvent(new Event("compositionend"));
  assert.equal(drawn, 0, "the redraw held before the close is not drawn after it");
});

test("keepFocus by look finds a replaced control by its class and text, else the fallback", (t) => {
  const page = focusPage();
  const saved = globalThis.document;
  globalThis.document = page.doc;
  t.after(() => {
    globalThis.document = saved;
  });
  const old = page.box(null, "button stop", "Stop");
  old.focus();
  const other = page.box(null, "button stop", "Force stop");
  const fresh = page.box(null, "button stop", "Stop");
  fresh.isConnected = false;
  other.isConnected = false;
  keepFocus(
    page.container,
    () => {
      page.takeOut(old);
      other.isConnected = true;
      fresh.isConnected = true;
    },
    { byLook: true },
  );
  assert.equal(page.doc.activeElement, fresh, "the same class and text");
  assert.deepEqual(fresh.focusOptions, { preventScroll: true });

  // The only one of its class, whatever its text: a label that changed.
  const only = page.box(null, "button apply", "Apply");
  only.isConnected = false;
  fresh.focus();
  fresh.getAttribute = () => "button apply";
  keepFocus(
    page.container,
    () => {
      page.takeOut(fresh);
      only.isConnected = true;
    },
    { byLook: true },
  );
  assert.equal(page.doc.activeElement, only, "the only one with its class");

  // None like it: the fallback, and without `byLook` nothing.
  const dialog = page.box(null, "dialog");
  keepFocus(page.container, () => page.takeOut(only), { byLook: true, otherwise: dialog });
  assert.equal(page.doc.activeElement, dialog, "the fallback");
  const gone = page.box(null, "gone", "x");
  gone.focus();
  keepFocus(page.container, () => page.takeOut(gone), { otherwise: dialog });
  assert.equal(page.doc.activeElement, page.body, "only by look");
});

test("a count names its noun in the singular only for one", () => {
  assert.equal(countText(1, "line"), "1 line");
  assert.equal(countText(0, "line"), "0 lines");
  assert.equal(countText(2, "line"), "2 lines");
});
