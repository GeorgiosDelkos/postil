import assert from "node:assert/strict";
import test from "node:test";

import { noteDialog } from "./note-dialog.js";

// As much of a `<dialog>` as opening one takes: whether it shows, and its listeners kept.
function fakeDialog() {
  return {
    open: false,
    shown: 0,
    addEventListener() {},
    querySelector: () => null,
    showModal() {
      this.open = true;
      this.shown += 1;
    },
    close() {
      this.open = false;
    },
  };
}

test("a card of a note deleted since opens no dialog", () => {
  const dialogEl = fakeDialog();
  const dialog = noteDialog(dialogEl, { find: () => null });
  dialog.open("N7");
  assert.equal(dialogEl.shown, 0, "shown, it would hold the note drawn in it last");
  assert.equal(dialog.isOpen(), false);
});
