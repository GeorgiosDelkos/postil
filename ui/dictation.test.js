import assert from "node:assert/strict";
import { test } from "node:test";

import {
  attachDictation,
  editBetween,
  insertion,
  sliceDelta,
  startDictationFor,
} from "./dictation.js";

test("insertion preserves text before and after the caret", () => {
  const first = insertion("before  after", { start: 7, end: 7 }, "spoken");
  assert.equal(first.text, "before spoken after");
  assert.deepEqual(first.range, { start: 7, end: 13 });

  const grown = insertion(first.text, first.range, "spoken words");
  assert.equal(grown.text, "before spoken words after");
  assert.deepEqual(grown.range, { start: 7, end: 19 });
});

test("insertion handles a shrinking partial and an empty partial", () => {
  const initial = insertion("prefix hello world suffix", { start: 7, end: 18 }, "hello");
  assert.equal(initial.text, "prefix hello suffix");
  assert.deepEqual(initial.range, { start: 7, end: 12 });

  const cleared = insertion(initial.text, initial.range, "");
  assert.equal(cleared.text, "prefix  suffix");
  assert.deepEqual(cleared.range, { start: 7, end: 7 });
});

test("insertion commits a final result in place", () => {
  const partial = insertion("fix ", { start: 4, end: 4 }, "the race");
  const final = insertion(partial.text, partial.range, "the race condition.");
  assert.equal(final.text, "fix the race condition.");
  assert.deepEqual(final.range, { start: 4, end: 23 });
});

test("caret moved mid-partial commits the partial and continues at the new caret", () => {
  const first = insertion("and more", { start: 0, end: 0 }, "first part ");
  assert.equal(first.text, "first part and more");
  const delta = sliceDelta("first part at the end", "first part");
  assert.equal(delta, "at the end");
  const second = insertion(first.text + " ", { start: 20, end: 20 }, delta);
  assert.equal(second.text, "first part and more at the end");
  assert.deepEqual(second.range, { start: 20, end: 30 });
});

test("sliceDelta handles case changes, punctuation revisions, and word boundaries", () => {
  assert.equal(sliceDelta("Hello world next", "hello world"), "next");
  assert.equal(sliceDelta("Hello, world. Next sentence", "hello world"), "Next sentence");
  assert.equal(sliceDelta("testing one two", "test"), "testing one two");
  assert.equal(sliceDelta("fresh words", ""), "fresh words");
  assert.equal(sliceDelta("hello", "hello"), "");
});

test("editBetween finds what was typed or deleted at the caret, also beside the same letters", () => {
  assert.deepEqual(editBetween("save", "ssave", 1), { start: 0, removed: 0, added: 1 });
  assert.deepEqual(editBetween("save", "savee", 5), { start: 4, removed: 0, added: 1 });
  assert.deepEqual(editBetween("a save b", "a b", 2), { start: 2, removed: 5, added: 0 });
  assert.deepEqual(editBetween("save", "save", 2), { start: 2, removed: 0, added: 0 });
});

// A page with just what `attachDictation` touches: text boxes, and the bridge's calls.
function fakePage() {
  const node = () => ({
    classList: { toggle() {} },
    style: { removeProperty() {}, setProperty() {} },
    setAttribute() {},
    append() {},
    addEventListener() {},
  });
  const box = () => ({
    ...node(),
    value: "",
    selectionStart: 0,
    selectionEnd: 0,
    isConnected: true,
    focus() {},
    closest: () => null,
    dispatchEvent() {},
    setSelectionRange(start, end) {
      this.selectionStart = start;
      this.selectionEnd = end;
    },
  });
  const listeners = new Set();
  const bridge = {
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    start() {},
    stop() {},
    cancel() {},
  };

  // To those subscribed now: one that subscribes while it is told is not told too.
  const emit = (event) => Array.from(listeners).forEach((listener) => listener(event));

  return { document: { createElement: node, createElementNS: node }, bridge, box, emit };
}

// Runs `act(page, box)` on a page with a box that dictates, whose spoken "save" saves it: resolves
// to what the box held at each save.
function savedBySaying(act) {
  const saved = { document: globalThis.document, window: globalThis.window };
  const page = fakePage();
  globalThis.document = page.document;
  globalThis.window = { postil: { dictation: page.bridge } };
  try {
    const listeners = new Map();
    const box = page.box();
    box.addEventListener = (type, listener) => listeners.set(type, listener);
    box.tell = (type) => listeners.get(type)?.({ type });
    // As typed or picked by the engineer: the text and the caret after it.
    box.edit = (value, caret) => {
      box.value = value;
      box.setSelectionRange(caret, caret);
      box.tell("input");
    };
    attachDictation(box);
    box.value = "fix it. ";
    box.setSelectionRange(8, 8);
    const held = [];
    startDictationFor(box, {
      onFinal: (text) => (text.toLowerCase() === "save" ? () => held.push(box.value) : null),
    });
    const say = (text, isFinal) => page.emit({ type: "transcript", text, isFinal });
    act({ box, say, idle: () => page.emit({ type: "state", state: "idle" }) });

    return { held, value: box.value };
  } finally {
    page.emit({ type: "state", state: "idle" });
    globalThis.document = saved.document;
    globalThis.window = saved.window;
  }
}

test("a spoken save leaves the note though one typed or moved the caret while it was heard", () => {
  const typedAfter = savedBySaying(({ box, say }) => {
    say("save", false);
    box.edit("fix it. save now", 16);
    say("save", true);
  });
  assert.deepEqual(typedAfter.held, ["fix it.  now"]);

  const typedBefore = savedBySaying(({ box, say }) => {
    say("save", false);
    box.setSelectionRange(0, 0);
    box.tell("keyup");
    box.edit("Please fix it. save", 7);
    say("Save", true);
  });
  assert.deepEqual(typedBefore.held, ["Please fix it. "]);

  // The heard word selected, and replaced by the next ones heard.
  const selected = savedBySaying(({ box, say }) => {
    say("sa", false);
    box.setSelectionRange(8, 10);
    box.tell("select");
    say("save", false);
    say("save", true);
  });
  assert.deepEqual(selected.held, ["fix it. "]);

  // Words the engineer changed are the engineer's.
  const changed = savedBySaying(({ box, say }) => {
    say("save", false);
    box.edit("fix it. saves", 13);
    box.edit("fix it. sves", 9);
    say("save", true);
  });
  assert.deepEqual(changed.held, ["fix it. sves"]);
});

test("a spoken save heard while an input method composes is not written, and saves after", () => {
  const { held, value } = savedBySaying(({ box, say, idle }) => {
    say("save", false);
    box.tell("compositionstart");
    say("save", true);
    idle();
    assert.equal(box.value, "fix it. save", "nothing is changed under the input method");
    box.value = "fix it. save漢";
    box.setSelectionRange(13, 13);
    box.tell("compositionend");
  });
  assert.deepEqual(held, ["fix it. 漢"]);
  assert.equal(value, "fix it. 漢");
});

test("a box started while another records keeps its options once the other is idle", () => {
  const saved = { document: globalThis.document, window: globalThis.window };
  const page = fakePage();
  globalThis.document = page.document;
  globalThis.window = { postil: { dictation: page.bridge } };
  try {
    const first = page.box();
    const second = page.box();
    attachDictation(first);
    attachDictation(second);
    startDictationFor(first);
    const heard = [];
    // Hold-to-talk in the second box, with the composer's spoken "save" (ui/app.js).
    startDictationFor(second, {
      onFinal: (text) => () => heard.push([text, second.value]),
    });

    second.value = "fix the race";
    second.setSelectionRange(8, 12);

    // The first box ends, and the second starts in its place, over what is selected there.
    page.emit({ type: "state", state: "idle" });
    page.emit({ type: "transcript", text: "sa", isFinal: false });
    assert.equal(second.value, "fix the sa");
    page.emit({ type: "transcript", text: "save", isFinal: true });
    assert.deepEqual(heard, [["save", "fix the race"]], "the box is as it was by then");
    assert.equal(second.value, "fix the race", "what the option took is not typed");
    assert.equal(first.value, "");
    page.emit({ type: "state", state: "idle" });
  } finally {
    globalThis.document = saved.document;
    globalThis.window = saved.window;
  }
});
