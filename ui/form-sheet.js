// A sheet that writes something: its fields, what else there is to choose behind icons at the
// foot's left, and one button that sends it. What is typed is asked about before it is lost.

import { pill } from "./cockpit-parts.js";
import { closeButton, el, errorText, isComposing } from "./dom.js";

// `dialog` takes the form, also while it shows another one. `middle` stands in the header and
// `tools` at the foot's left. `tone` is that of what the button makes or answers, null for none.
// `submit()` returns why it cannot go, or sends it and resolves once done; a throw is shown and
// leaves the form. `isDraft()` says whether closing would lose something. `focus` is the field to
// start in, the button without one.
// `confirmAfter` ms after it opens it cannot be sent yet, nor by Enter held down: for a question
// that opens by itself, which the keys of what came before must not answer.
export function openFormSheet({
  dialog,
  title,
  middle = [],
  fields,
  tools = [],
  action,
  tone = null,
  actionBusy,
  submit,
  isDraft = () => false,
  focus = null,
  confirmAfter = 0,
}) {
  const openedAt = Date.now();
  let busy = false;
  let warned = false;
  const heading = el("h2", "sheet-title", title);
  heading.id = `${dialog.id}-title`;
  const head = el("header", "sheet-head");
  const tabs = el("div", "sheet-middle");
  tabs.append(...middle);
  const form = el("form", "sheet-form");
  form.noValidate = true;
  const body = el("div", "sheet-body");
  const error = el("p", "sheet-error");
  error.setAttribute("role", "alert");
  error.hidden = true;
  body.append(...fields);
  const go = pill(action, null, { main: true, tone });
  go.type = "submit";
  go.title = `${action} (⌘↵)`;
  const foot = el("footer", "sheet-foot");
  const left = el("div", "sheet-tools");
  left.append(...tools);
  foot.append(left, go);
  // Between the two, so that it shows wherever the fields are scrolled.
  form.append(body, error, foot);

  const say = (text) => {
    error.textContent = text;
    error.hidden = !text;
  };

  // Closes, after asking once when something typed would be lost.
  const close = () => {
    if (busy) return false;

    if (isDraft() && !warned) {
      warned = true;
      say("Close again to throw this away.");

      return false;
    }

    dialog.close();

    return true;
  };
  head.append(heading, tabs, closeButton(close));

  const setBusy = (now) => {
    busy = now;
    for (const each of dialog.querySelectorAll("input, textarea, select, button")) {
      each.disabled = now;
    }
    go.lastChild.textContent = now ? actionBusy : action;
  };

  const send = async () => {
    if (busy || Date.now() - openedAt < confirmAfter) return;
    say("");
    try {
      const sent = submit();
      if (typeof sent === "string") {
        say(sent);
        return;
      }

      setBusy(true);
      await sent;
      busy = false;
      if (dialog.open && form.isConnected) dialog.close();
    } catch (failure) {
      setBusy(false);
      say(errorText(failure));
    }
  };

  form.addEventListener("submit", (event) => {
    event.preventDefault();
    void send();
  });
  form.addEventListener("input", () => {
    if (!warned) return;
    warned = false;
    say("");
  });

  // Properties, not listeners: the dialog is kept, and each form replaces the one before.
  dialog.onkeydown = (event) => {
    if (isComposing(event)) {
      if (event.key === "Escape") event.preventDefault();
    } else if (event.key === "Enter" && event.repeat && confirmAfter > 0) {
      event.preventDefault();
    } else if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      void send();
    }
  };
  // On the press, not the click: a drag that selects text in the form and ends outside the
  // panel clicks the dialog element too, and must not close it with the draft.
  dialog.onmousedown = (event) => {
    if (event.target === dialog) close();
  };
  dialog.oncancel = (event) => {
    event.preventDefault();
    close();
  };

  dialog.className = "sheet is-small";
  dialog.setAttribute("aria-labelledby", heading.id);
  dialog.replaceChildren(head, form);
  if (!dialog.open) dialog.showModal();
  (focus ?? go).focus();
}

// A field of a form: `label` is its name, and `placeholder` asks for what goes in it.
export function formField(tag, { label, placeholder = "", value = "", rows = null }) {
  const field = el(tag, "field");
  if (tag === "input") {
    field.type = "text";
    field.autocomplete = "off";
  }

  if (rows) field.rows = rows;
  field.placeholder = placeholder;
  field.value = value;
  field.setAttribute("aria-label", label);

  return field;
}
