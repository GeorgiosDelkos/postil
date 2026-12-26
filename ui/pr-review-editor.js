// The text box of a review: a comment on the diff being written, or a finding or a comment edited.

import { el, focusUnlessTyping, isComposing, plainButton } from "./dom.js";

// A box of class `className` with `text` in it, and Cancel and `saveLabel` under it, after the
// buttons `before`. `onInput(text)` is told each change. ⌘↩ and the button give `onSave` the
// text, unless it is blank; Escape runs `onEscape`, as Cancel does when it is not given.
export function reviewEditor({
  className,
  rows,
  focusKey,
  text,
  placeholder = "",
  saveLabel,
  before = [],
  onInput,
  onSave,
  onCancel,
  onEscape = onCancel,
}) {
  const box = el("div", className);
  const area = el("textarea", "field");
  area.rows = rows;
  area.dataset.focusKey = focusKey;
  area.placeholder = placeholder;
  area.value = text;
  const save = () => {
    if (area.value.trim()) onSave(area.value);
  };

  const cancelButton = plainButton("button", "Cancel");
  cancelButton.addEventListener("click", onCancel);
  const saveButton = plainButton("button primary", saveLabel);
  saveButton.disabled = !text.trim();
  saveButton.addEventListener("click", save);

  area.addEventListener("input", () => {
    onInput(area.value);
    saveButton.disabled = !area.value.trim();
  });
  area.addEventListener("keydown", (event) => {
    if (isComposing(event)) return;

    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      onEscape();
    } else if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      save();
    }
  });
  // Drawn again with the review, it takes the focus back but not the page from what is read.
  queueMicrotask(() => focusUnlessTyping(area, { preventScroll: true }));

  const actions = el("div", "plan-gate-actions");
  actions.append(...before, cancelButton, saveButton);
  box.append(area, actions);

  return box;
}
