// The note, or the comment on a run's changes, written in the changes view, in a box under the line
// it is on.

import { el, errorText, isComposing, plainButton } from "./dom.js";

// `view` is the changes view's state (changes-view.js); `composer` in it is the box that is open,
// `{ path, line, node, area, label, kind, original }`, or null: `kind` is "comment" where the view
// `takes` them, else "note", and `original` the text of the comment being edited.
// `saveComment({ id, path, line, snippet, body })` keeps a comment and returns null, or why not;
// `saved()` draws the view once a note is saved, `notesChanged()` draws what was held back while
// one was written, and `close()` closes the view. The others are the view's own (`changesView`).
export function changesComposer({
  view,
  viewEl,
  addNote,
  saveInlineNote,
  saveComment,
  onError,
  onDraftLetGo,
  notesChanged,
  saved,
  close,
}) {
  // Lets go of the note being written, unsaved, and draws what `notesChanged` held back.
  function discardComposer() {
    closeComposer();
    notesChanged();
    onDraftLetGo();
  }

  // A note being written stays under its line through a redraw (a file ticked Viewed, the
  // order or the layout changed, more lines shown), with what was typed in it; it goes only
  // with its line.
  function placeComposer(typing) {
    const draft = view.composer;
    if (!draft) return;

    const number = [...viewEl.querySelectorAll("[data-path][data-line]")].find(
      (button) => button.dataset.path === draft.path && Number(button.dataset.line) === draft.line,
    );
    const row = number?.closest(".changes-line, .changes-split-row");
    if (row) {
      row.after(draft.node);
      if (typing) draft.area.focus();
    } else {
      view.composer = null;
    }
  }

  // Whether the note being written in the view holds text, which closing it would lose: more than
  // the comment it edits.
  function hasDraft() {
    if (!view.composer) return false;

    const text = view.composer.area.value.trim();

    return text !== "" && text !== view.composer.original.trim();
  }

  // With a note being written in the view, shows it and says to save or discard it before
  // `action`, and returns true; else false.
  function holdDraft(action) {
    if (!hasDraft()) return false;

    const { area, label, kind } = view.composer;
    label.textContent =
      kind === "comment"
        ? `Save or cancel this comment before ${action}.`
        : `Save or discard this note before ${action}.`;
    label.classList.add("failed");
    area.scrollIntoView({ block: "nearest" });
    area.focus();

    return true;
  }

  function closeComposer() {
    view.composer?.node.remove();
    view.composer = null;
  }

  // Opens the box for a note on the line of `number`, a line number of the new side, under it, or
  // for a comment where the view `takes` them: `editing`, or a new one that starts from `text`.
  function openComposer(number, { editing = null, text = "" } = {}) {
    if (holdDraft("writing another")) return;

    closeComposer();
    const { path, snippet } = number.dataset;
    const line = Number(number.dataset.line);
    const node = el("div", "changes-inline-composer");
    const kind = view.takes ? "comment" : "note";
    const isComment = kind === "comment";
    const word = isComment ? "Comment" : "Note";
    const label = el("div", "composer-label", `${word} on ${path}:${line}`);
    const area = el("textarea", "field");
    area.rows = 3;
    area.value = editing?.body ?? text;
    area.placeholder = isComment
      ? `What should ${view.takes.agent} change here? (⌘↵ to save)`
      : "Write a note on this line… (⌘↵ to save)";
    const toFile = plainButton("button", "Open in file");
    const cancel = plainButton("button", "Cancel");
    const saveIt = plainButton("button primary tone-note", `Save ${kind}`);

    // One save at a time: ⌘↵ pressed twice must not write the note twice. Nor is the box let
    // go of meanwhile: the note it saves would go to the file a second time, or not be drawn.
    let saving = false;
    const busy = (on) => {
      saving = on;
      for (const button of [toFile, cancel, saveIt]) button.disabled = on;
    };
    const save = async () => {
      const body = area.value.trim();
      if (!body || saving) return;

      busy(true);
      let refused;
      try {
        refused = isComment
          ? saveComment({ id: editing?.id, path, line, snippet, body })
          : await saveInlineNote({ path, line, snippet, body });
      } catch (error) {
        refused = errorText(error);
      }

      busy(false);
      if (refused) {
        onError(refused);

        return;
      }

      // The view may have closed, or another composer opened, while the note was saved: this
      // box is then gone, and what replaced it is not this save's to close.
      if (view.composer?.node !== node) return;

      closeComposer();
      saved();
      onDraftLetGo();
    };

    // The text written so far goes with the note to the file.
    toFile.addEventListener("click", () => {
      closeComposer();
      close();
      addNote(path, line, area.value);
    });
    cancel.addEventListener("click", discardComposer);
    saveIt.addEventListener("click", () => void save());
    area.addEventListener("keydown", (event) => {
      // Escape cancelling an input method's candidate is not Escape closing the draft.
      if (isComposing(event)) return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        if (!saving && !(isComment && holdDraft("leaving it"))) discardComposer();
      } else if ((event.metaKey || event.ctrlKey) && event.key === "Enter") {
        event.preventDefault();
        void save();
      }
    });

    const buttons = el("div", "plan-gate-actions");
    // A comment is on the run's own lines, which the engineer's file does not have yet.
    if (!isComment) buttons.append(toFile);
    buttons.append(cancel, saveIt);
    node.append(label, area, buttons);
    number.closest(".changes-line, .changes-split-row").after(node);
    const original = editing?.body ?? "";
    view.composer = { path, line, node, area, label, kind, original };
    area.focus();
  }

  return { discardComposer, placeComposer, hasDraft, holdDraft, closeComposer, openComposer };
}
