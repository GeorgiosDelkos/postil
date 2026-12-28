// The editor of a note's text in its dialog (note-dialog.js).

import { attachDictation } from "./dictation.js";
import { el, isComposing, plainButton } from "./dom.js";

// The editor of `note`: `{ id, form, hold, focus }`. `editNote(note, body)` resolves to whether
// the new text was saved; `onStop()` is called once it is, or the edit is cancelled, and
// `isOpen(form)` says whether the editor is still the dialog's as a save ends.
export function noteEditor(note, { editNote, onStop, isOpen }) {
  const form = el("form", "note-edit");
  const input = el("textarea", "field note-edit-input");
  input.value = note.body;
  input.rows = 3;
  input.setAttribute("aria-label", `The text of ${note.id}`);
  const cancel = plainButton("button", "Cancel");
  const save = el("button", "button primary tone-note");
  save.type = "submit";
  save.append("Save", el("kbd", "", "⌘↵"));
  const why = el("span", "note-dialog-why");
  const dictation = attachDictation(input);
  const actions = el("div", "note-edit-actions");
  actions.append(why, dictation.button, cancel, save);
  form.append(input, actions);

  cancel.addEventListener("click", onStop);
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const text = input.value.trim();
    if (!text || save.disabled) return;

    // What is saved is what the box shows, a dictation's words so far included: it takes no
    // more typing, or dictation, until the reply.
    const typed = input.value;
    dictation.cancel();
    input.value = typed;
    setSaving(true);
    const isSaved = await editNote(note, text);
    if (!isOpen(form)) return;

    if (isSaved) onStop();
    else setSaving(false);
  });
  input.addEventListener("keydown", (event) => {
    // An input method's Escape cancels its candidate, nothing of the edit's.
    if (isComposing(event)) return;
    // Kept from the dialog: Cmd-Enter there sends the note, and Esc closes it. Esc leaves an
    // unchanged edit; a changed one is kept, and says to save or cancel it.
    if (event.key === "Enter" && event.metaKey) {
      event.preventDefault();
      event.stopPropagation();
      form.requestSubmit();
    } else if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      if (!hold("leaving it")) onStop();
    }
  });

  function setSaving(isSaving) {
    save.disabled = isSaving;
    input.readOnly = isSaving;
  }

  // A changed text is a draft: says so, takes the focus and returns true, for what would lose it
  // (`action`, "quitting") to wait for the engineer.
  function hold(action) {
    const text = input.value.trim();
    if (!text || text === note.body) return false;

    why.textContent = `Save or cancel this edit before ${action}.`;
    why.classList.add("failed");
    input.focus();

    return true;
  }

  return { id: note.id, form, hold, focus: () => input.focus() };
}
