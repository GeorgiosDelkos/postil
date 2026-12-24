import assert from "node:assert/strict";
import { test } from "node:test";

import { attachDictation, insertion, sliceDelta, startDictationFor } from "./dictation.js";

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
