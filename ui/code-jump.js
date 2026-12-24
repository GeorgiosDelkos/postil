// Go to definition in the code, and the way back and forward through the places jumped from.

import { definitionsDialog } from "./definitions-dialog.js";
import { NO_DEFINITION, jumpHistory, nameAt } from "./definitions.js";
import { $ } from "./dom.js";
import { showError, showToast } from "./toast.js";

// How long to wait before asking again for definitions while the index is first built, in
// ms: the owner's choice (2026-11-26), as the settings dialog asks again during its scan.
const DEFINITIONS_POLL_MS = 250;

// Cmd-click on a name, or Go to Definition in the right-click menu, asks the Rust process
// where the name is defined (src/definitions.rs) and goes there; Cmd-[ and Cmd-] go back
// and forward (app.js). The changes view and the send step's prompt do not jump.
//
// `state` is the page's state, of which it reads `file` and `composer`. `currentPlace()` is where
// the pane is, and `showPlace(place)` goes to one, as `jumpHistory().step` takes it.
export function codeJump({ state, rowsEl, currentPlace, showPlace }) {
  const picker = definitionsDialog($("definitions-dialog"));
  const history = jumpHistory();

  // Every ask is numbered; an answer to an older one, or to one cancelled, is dropped.
  let jumpAsked = 0;
  let jumpRetry = null;

  // Set while Cmd-[ or Cmd-] opens a place, so a held key does not start a second step.
  let stepping = false;

  // The name under the point (`x`, `y`) in the code, with its 0-based line: `{ name, line }`,
  // or null on none, or on a string, keyword or comment. Walks `.c` text nodes so identifiers
  // split by `<mark class="find-hit">` resolve whole.
  function nameAtPoint(x, y) {
    const caret = document.caretRangeFromPoint(x, y);
    const node = caret?.startContainer;
    if (node?.nodeType !== Node.TEXT_NODE) return null;

    const token = node.parentElement;
    const cell = token?.closest(".c");
    if (!cell || !rowsEl.contains(cell)) return null;
    if (token !== cell && [...token.classList].some((cls) => NO_DEFINITION.has(cls))) return null;

    const walker = document.createTreeWalker(cell, NodeFilter.SHOW_TEXT);
    let totalOffset = 0;
    let foundNode = false;
    for (let cur = walker.nextNode(); cur; cur = walker.nextNode()) {
      if (cur === node) {
        totalOffset += caret.startOffset;
        foundNode = true;
        break;
      }
      totalOffset += cur.data.length;
    }

    if (!foundNode) return null;

    const fullText = cell.textContent ?? "";
    const found = nameAt(fullText, totalOffset);
    if (!found) return null;

    // Past a line's end, WebKit puts the caret after its last character: only a point on
    // the name itself counts.
    const range = document.createRange();
    const spanWalker = document.createTreeWalker(cell, NodeFilter.SHOW_TEXT);
    let pos = 0;
    let startSet = false;
    for (let cur = spanWalker.nextNode(); cur; cur = spanWalker.nextNode()) {
      const next = pos + cur.data.length;
      if (!startSet && found.start <= next) {
        range.setStart(cur, found.start - pos);
        startSet = true;
      }

      if (startSet && found.end <= next) {
        range.setEnd(cur, found.end - pos);
        break;
      }

      pos = next;
    }

    const box = range.getBoundingClientRect();
    if (x < box.left || x > box.right || y < box.top || y > box.bottom) return null;

    return { name: found.name, line: Number(cell.closest(".ln").dataset.line) };
  }

  function jumpFromPoint(x, y) {
    if (!state.file) return;

    if (!state.file.definitions) {
      showToast("No definitions for this file type.");

      return;
    }

    const found = nameAtPoint(x, y);
    if (found) goToDefinition(found.name, found.line);
  }

  // Drops a jump still asking: Escape, or a newer jump.
  function cancelJump() {
    jumpAsked += 1;
    clearTimeout(jumpRetry);
  }

  // Goes to where `name`, clicked on 0-based `line` of the open file, is defined.
  async function goToDefinition(name, line) {
    cancelJump();
    await askDefinitions(jumpAsked, name, state.file.path, line);
  }

  // Jumps to definition by spoken or typed `name`, opening the picker when several match.
  async function jumpToName(name) {
    cancelJump();
    await askDefinitions(jumpAsked, name, state.file?.path ?? "", -1);
  }

  async function askDefinitions(asked, name, from, line) {
    const query = `name=${encodeURIComponent(name)}&from=${encodeURIComponent(from)}`;
    const response = await fetch(`api/definitions?${query}`);

    // A newer jump, Escape, or another file opened meanwhile: the answer is not wanted.
    if (asked !== jumpAsked || (state.file?.path ?? "") !== from) return;

    if (!response.ok) {
      showError(await response.text());

      return;
    }

    const reply = await response.json();

    // An Escape during the parse: no further ask. A dialog opened while the index made the
    // jump wait drops it too: the list would open over that dialog, or the code under it move.
    if (asked !== jumpAsked || document.querySelector("dialog[open]")) return;

    if (reply.state === "building") {
      jumpRetry = setTimeout(() => askDefinitions(asked, name, from, line), DEFINITIONS_POLL_MS);

      return;
    }

    const { definitions, total } = reply;
    const here = (definition) =>
      line >= 0 && definition.path === from && definition.line === line + 1;
    if (definitions.length === 0) {
      showToast(`No definition found for ${name}.`);

      return;
    }

    // Taken before the list opens: a refresh while it is open may change the open file.
    const left = state.file ? currentPlace() : null;
    const target =
      definitions.length === 1 ? definitions[0] : await picker.open(name, definitions, total);
    if (!target || asked !== jumpAsked) return;

    if (here(target)) {
      showToast("This is the definition.");

      return;
    }

    const landed = { path: target.path, line: target.line, scrollTop: null, selection: null };
    const shown = await showPlace(landed);
    if (shown === "shown" && left) history.jump(left, landed);
    // The index has not seen the file go yet: it looks again on the next focus.
    else if (shown === "missing") showToast(`${target.path} is no longer there.`);
  }

  async function stepHistory(direction) {
    if (stepping || !state.file) return;

    // A draft note keeps the pane, and its lines on screen: no step, not even in the file.
    if (state.composer?.text.trim()) {
      state.composer.node.querySelector("textarea").focus();

      return;
    }

    cancelJump();
    stepping = true;
    try {
      await history.step(direction, currentPlace(), showPlace);
    } finally {
      stepping = false;
    }
  }

  return {
    history,
    isStepping: () => stepping,
    nameAtPoint,
    jumpFromPoint,
    cancelJump,
    goToDefinition,
    jumpToName,
    stepHistory,
  };
}
