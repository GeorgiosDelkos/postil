// The frame of everything an item shows: a card on top, what is under it, and one dock with
// its tools at the left, a box to write in or the way to anything in the middle, and what to
// do next at the right.

import { iconButton } from "./cockpit-parts.js";
import { attachDictation } from "./dictation.js";
import { el, isComposing } from "./dom.js";

// What the links `nodes` of a dock say, to tell when they are to be drawn again: the Hub learns
// of an item's issue or pull request only at its next sync.
export const linksKey = (nodes) =>
  nodes.map((node) => [node.title, node.href ?? "", Boolean(node.disabled)].join(" ")).join("\n");

// The frame, put in `host`. `findButton()` makes the way to anything, which stands in the dock
// while it has no box to write in.
export function itemFrame(host, { findButton }) {
  const shell = el("div", "runs-shell");
  const pane = el("section", "runs-detail-pane");
  const breadcrumbs = el("nav", "work-breadcrumbs");
  breadcrumbs.setAttribute("aria-label", "Breadcrumb");
  breadcrumbs.hidden = true;
  const detailHeader = el("header", "runs-detail-header");
  const detailBody = el("div", "runs-detail-body");
  const detailFooter = el("footer", "runs-detail-footer dock");
  const tools = el("div", "dock-tools");
  const field = el("div", "dock-field");
  const acts = el("div", "dock-acts");

  // What one of the tools has open, over the dock.
  const drawer = el("div", "dock-drawer");
  drawer.hidden = true;
  detailFooter.append(tools, field, acts, drawer);
  pane.append(breadcrumbs, detailHeader, detailBody, detailFooter);
  shell.append(pane);
  host.replaceChildren(shell);

  // The box in the dock now, null while it has none.
  let say = null;

  // The dock's box to write in. `key` names what it is for: the same box stays while the view
  // is drawn again, so what is being written keeps its caret. `write(text)` keeps the draft and
  // `send` is `{ label, busy, run(text) }`, or null for a box that goes with another action.
  function drawSay({ key, placeholder, value, disabled = false, focusKey, label, write, send }) {
    if (say?.key !== key) {
      const form = el("form", "dock-say runs-followup-form");
      const area = el("textarea", "runs-followup-input");
      area.rows = 1;
      area.value = value;
      area.dataset.focusKey = focusKey ?? `say:${key}`;
      const dictation = attachDictation(area);
      const submit = iconButton("arrowUp", "Send");
      submit.type = "submit";
      // `known` is the draft as the box last had it, to tell when someone else changed it.
      const box = { key, form, area, dictation, submit, write, send, known: value };
      const sync = () => {
        // One line until there is more to show, up to what a short note takes.
        area.style.height = "";
        if (area.value && area.scrollHeight > area.clientHeight) {
          area.style.height = `${Math.min(area.scrollHeight, 128)}px`;
        }
        submit.disabled = !box.send || box.send.busy || area.disabled || !area.value.trim();
      };
      box.sync = sync;
      area.addEventListener("input", () => {
        box.known = area.value;
        box.write(area.value);
        sync();
      });
      area.addEventListener("keydown", (event) => {
        if (isComposing(event)) return;
        if (event.key === "Enter" && event.metaKey) {
          event.preventDefault();
          if (!submit.disabled) form.requestSubmit();
        }
      });
      form.addEventListener("submit", (event) => {
        event.preventDefault();
        if (!submit.disabled) box.send.run(area.value.trim());
      });
      form.append(area, dictation.button, submit);
      say = box;
      field.replaceChildren(form);
    }

    const box = say;
    box.write = write;
    box.send = send;
    box.area.placeholder = placeholder;
    // The box is one line while it is empty, which may cut why it waits.
    box.area.title = disabled ? placeholder : "";
    box.area.setAttribute("aria-label", label ?? placeholder);
    box.area.disabled = disabled;
    box.dictation.button.hidden = disabled;
    // Also while it has the focus: a message sent leaves its box empty.
    if (box.known !== value) {
      box.known = value;
      box.area.value = value;
    }

    box.submit.hidden = !send;
    if (send) {
      box.submit.title = `${send.label} (⌘↩)`;
      box.submit.setAttribute("aria-label", send.label);
    }

    box.sync();
  }

  // No box to write in here: the way to anything stands in its place.
  function drawFind() {
    if (say === null && field.firstChild) return;
    say = null;
    field.replaceChildren(findButton());
  }

  return {
    shell,
    breadcrumbs,
    detailHeader,
    detailBody,
    detailFooter,
    tools,
    field,
    acts,
    drawer,
    drawSay,
    drawFind,
  };
}
