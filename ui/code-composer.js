// The composer of the code: the small form that writes a note on lines, or asks about them.

import { askWarning } from "./dialog-parts.js";
import { attachDictation } from "./dictation.js";
import { $, isComposing } from "./dom.js";
import { fetchFromCommit } from "./first-commit.js";

// `state.composer` is the one open, which code-view.js opens and closes: `{ start, end, intent,
// text, saving, node }`, its lines 0-based. `closeComposer({ save })` closes it, `noteChange` sends
// a change of the notes, and `marginBox()` is the box the notes beside the code stand in, or null.
export function codeComposer({
  state,
  codeEl,
  lineTop,
  linesText,
  marginBox,
  noteChange,
  indexNotes,
  closeComposer,
}) {
  // Where the composer stands: over the page and beside its line, not among the rows, which are
  // taken out as the code scrolls.
  const hostEl = $("composer-host");

  // The working tree's changes since the last commit, above the question once read: the agent
  // reads that commit, and the asked file's lines may differ there. Nothing when they cannot be
  // read: the question can go all the same.
  async function showAskWarning(composer) {
    const path = state.file.path;
    let reply = null;
    try {
      const response = await fetch(`api/run/uncommitted?file=${encodeURIComponent(path)}`);
      if (response.ok) reply = await response.json();
    } catch {
      // A request that never got an answer costs the warning only.
    }

    if (!reply || state.composer !== composer) return;

    const warning = askWarning(reply);
    if (!warning || state.composer !== composer) return;

    composer.node.querySelector("textarea").before(warning);
    placeComposer();
  }

  // Sends the composer's note to the Rust process with the text the page showed on its lines,
  // so a file changed on disk meanwhile cannot attach the note to other text; a question goes
  // to `api/run/ask`, which saves it only once its run starts (src/run.rs, `Runner::ask`).
  // Returns the reason on failure, or null.
  async function saveNote(composer) {
    const note = {
      path: state.file.path,
      lines: { start: composer.start + 1, end: composer.end + 1 },
      snippet: linesText(composer),
      body: composer.text,
    };
    const outcome = await noteChange(() =>
      composer.intent === "ask"
        ? fetchFromCommit("api/run/ask", { method: "POST", body: JSON.stringify({ note }) })
        : fetch("api/notes", { method: "POST", body: JSON.stringify(note) }),
    );
    if (!outcome.ok) return outcome.text;
    if (outcome.taken) indexNotes();

    return null;
  }

  // Builds the composer's element once, when it opens.
  function buildComposer(composer) {
    const node = $("composer-template").content.firstElementChild.cloneNode(true);

    const asks = composer.intent === "ask";
    const kind = asks ? "Ask" : "Note";
    const first = composer.start + 1;
    const last = composer.end + 1;
    node.querySelector("label").textContent =
      first === last ? `${kind} on line ${first}` : `${kind} on lines ${first} to ${last}`;
    node.querySelector(".composer-line").textContent =
      first === last ? String(first) : `${first}-${last}`;
    const textarea = node.querySelector("textarea");
    textarea.placeholder = `${asks ? "Ask" : "Write"}, then ⌘↵`;
    if (asks) {
      const save = node.querySelector("[data-action=save]");
      save.title = "Ask (⌘↵)";
      save.setAttribute("aria-label", "Ask");
    }

    const dictation = attachDictation(textarea);
    node.querySelector(".buttons").prepend(dictation.button);
    const countLines = (text) => text.split("\n").length;
    let lastLength = composer.text.length;
    let lastLines = countLines(composer.text);
    let shrunk = false;
    let resizeRaf = null;
    textarea.addEventListener("input", () => {
      composer.text = textarea.value;
      const lines = countLines(textarea.value);
      if (textarea.value.length < lastLength || lines < lastLines) shrunk = true;
      lastLength = textarea.value.length;
      lastLines = lines;

      // Defer the resize and the composer's new place into a single animation frame, and
      // skip `height = "auto"` when text grew without overflowing the current height.
      if (resizeRaf !== null) return;

      resizeRaf = requestAnimationFrame(() => {
        resizeRaf = null;
        const needsShrink = shrunk;
        shrunk = false;
        if (!textarea.isConnected) return;

        if (needsShrink || textarea.scrollHeight > textarea.clientHeight) {
          textarea.style.height = "auto";
          textarea.style.height = `${textarea.scrollHeight}px`;
          placeComposer();
        }
      });
    });
    textarea.addEventListener("keydown", (event) => {
      // A candidate an input method has not confirmed yet is not the note's text.
      if (isComposing(event)) return;
      // Cmd-Shift-Enter is Send, which the window's handler answers.
      if (event.key === "Enter" && event.metaKey && !event.shiftKey) {
        closeComposer({ save: true });
      }
    });

    node.querySelector("[data-action=save]").addEventListener("click", () => {
      closeComposer({ save: true });
    });
    node.querySelector("[data-action=discard]").addEventListener("click", () => {
      closeComposer({ save: false });
    });

    return node;
  }

  // Lets the composer go, whatever is in it.
  function dropComposer() {
    state.composer = null;
    hostEl.replaceChildren();
    hostEl.hidden = true;
  }

  // Puts the composer beside its first line, in the margin while the notes stand there, else
  // over the code's right end and under its last line; never past the code's own edges, so it
  // stays in sight when its line is scrolled away.
  function placeComposer() {
    const composer = state.composer;
    if (!composer) return;

    const pane = codeEl.getBoundingClientRect();
    const margin = marginBox();
    const width = margin ? margin.width : Math.min(320, pane.width - 32);
    hostEl.style.width = `${Math.round(width)}px`;
    hostEl.style.left = `${Math.round(margin ? margin.left : pane.right - width - 16)}px`;
    const height = hostEl.offsetHeight;
    const at = (index) => pane.top + lineTop(index) - codeEl.scrollTop;
    let top = margin ? at(composer.start) : at(composer.end + 1) + 4;
    if (!margin && top + height > pane.bottom - 8) top = at(composer.start) - height - 4;
    const last = pane.bottom - height - 8;
    hostEl.style.top = `${Math.round(Math.max(pane.top + 8, Math.min(top, last)))}px`;
  }

  function hostComposer(composer) {
    state.composer = composer;
    hostEl.replaceChildren(composer.node);
    hostEl.hidden = false;
  }

  return { showAskWarning, saveNote, buildComposer, hostComposer, dropComposer, placeComposer };
}
