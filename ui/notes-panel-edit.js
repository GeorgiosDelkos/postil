// The edit of a note's text on its page in the Work view (notes-panel.js). One note is edited at
// a time, and its text is kept across redraws and while another page shows.

import { pill } from "./cockpit-parts.js";
import { el, errorText, focusUnlessTyping, isComposing } from "./dom.js";
import { showToast } from "./toast.js";

// `editNote(note, body)` resolves to whether the new text was saved, `selectNote(id)` shows a
// note's page and `onRedraw()` draws it again.
export function noteEdit({ state, editNote, selectNote, onError, onRedraw }) {
  // `{ noteId, text, original, saving }` while a note is edited, else null.
  let editing = null;

  const isOf = (note) => editing?.noteId === note.id;
  const isChanged = () => editing.text !== editing.original;

  function dropOfGoneNote() {
    if (editing && !state.notes.some((note) => note.id === editing.noteId)) editing = null;
  }

  function dropUnchanged(exceptNoteId = null) {
    if (editing && !isChanged() && editing.noteId !== exceptNoteId) editing = null;
  }

  // The note whose edit would be lost, `{ noteId }`, or null.
  function draftHolder() {
    dropOfGoneNote();

    return editing?.text?.trim() && isChanged() ? { noteId: editing.noteId } : null;
  }

  // Whether an edit holds back `action`: then its note shows, and a toast says so.
  function holds(action) {
    const holder = draftHolder();
    if (!holder) return false;

    showToast(`Save or cancel your edit of ${holder.noteId} before ${action}.`, "you");
    selectNote(holder.noteId);

    return true;
  }

  function start(note) {
    dropOfGoneNote();
    if (editing && !isOf(note) && isChanged()) {
      showToast(`Save or cancel your edit of ${editing.noteId} first.`, "you");
      selectNote(editing.noteId);

      return;
    }

    editing = { noteId: note.id, text: note.body, original: note.body, saving: false };
    onRedraw();
  }

  function stop() {
    editing = null;
    onRedraw();
  }

  async function save(note) {
    if (!editing) return;

    const body = editing.text.trim();
    if (!body || editing.saving) return;

    editing.saving = true;
    onRedraw();
    let isSaved = false;
    try {
      isSaved = await editNote(note, body);
    } catch (error) {
      onError(errorText(error));
    }

    if (isOf(note)) {
      if (isSaved) editing = null;
      else editing.saving = false;
    }

    onRedraw();
  }

  // The editor of `note`, which is the one edited.
  function view(note) {
    const { text, saving } = editing;
    const box = el("textarea", "field");
    box.dataset.focusKey = `note-edit:${note.id}`;
    box.rows = 4;
    box.value = text;
    box.disabled = saving;
    box.addEventListener("input", () => {
      if (editing) editing.text = box.value;
    });
    box.addEventListener("keydown", (event) => {
      if (isComposing(event) || !editing) return;

      if (event.key === "Enter" && event.metaKey) {
        event.preventDefault();
        void save(note);
      } else if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        if (editing.text.trim() && isChanged()) {
          showToast("Save or cancel your edit of this note.", "you");
        } else {
          stop();
        }
      }
    });
    queueMicrotask(() => focusUnlessTyping(box));

    const actions = el("div", "plan-gate-actions");
    actions.append(
      pill("Cancel", stop, { disabled: saving }),
      pill(saving ? "Saving…" : "Save", () => void save(note), {
        main: true,
        tone: "note",
        disabled: saving,
      }),
    );
    const editor = el("div", "reviews-note-editor");
    editor.append(box, actions);

    return editor;
  }

  return {
    isOf,
    isSaving: () => editing.saving,
    dropOfGoneNote,
    dropUnchanged,
    draftHolder,
    holds,
    start,
    view,
  };
}
