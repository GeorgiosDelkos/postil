import assert from "node:assert/strict";
import test from "node:test";

import { composingGate } from "./settings-controls.js";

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
