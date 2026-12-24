// A sheet: the one frame of the app's floating panels. A title and a close button at the top,
// the content below, and what to do with it at the bottom. Escape and a click outside close it.

import { closeButton, el } from "./dom.js";
import { forgetArmed } from "./second-click.js";

// `dialogEl` becomes the sheet. `onClose` runs however it closes.
export function sheet({ dialogEl, title, small = false, onClose = null }) {
  dialogEl.className = `sheet${small ? " is-small" : ""}`;
  const heading = el("h2", "sheet-title", title);
  heading.id = `${dialogEl.id}-title`;
  dialogEl.setAttribute("aria-labelledby", heading.id);
  const head = el("header", "sheet-head");
  const middle = el("div", "sheet-middle");
  const close = () => dialogEl.close();
  head.append(heading, middle, closeButton(close));
  const body = el("div", "sheet-body");
  const foot = el("footer", "sheet-foot");
  dialogEl.replaceChildren(head, body, foot);
  dialogEl.addEventListener("click", (event) => {
    if (event.target === dialogEl) close();
  });
  // Opened again, its buttons that act on a second click are drawn at rest.
  dialogEl.addEventListener("close", forgetArmed);
  if (onClose) dialogEl.addEventListener("close", onClose);

  return {
    heading,
    middle,
    body,
    foot,
    open() {
      if (!dialogEl.open) dialogEl.showModal();
    },
    close() {
      if (dialogEl.open) close();
    },
    isOpen: () => dialogEl.open,
  };
}

// The dot a row begins with, in the colour `tone`.
export const sheetDot = (tone) => el("span", `sheet-dot tone-${tone}`);

// One row of a sheet's list: an icon or control in the first 32 px, the text, then what can be
// done with it. `detail` is what the row says under the pointer.
export function sheetRow({ lead, title, detail = "", end = [], className = "" }) {
  const row = el("div", `sheet-row ${className}`.trim());
  const text = el("span", "sheet-row-text", title);
  text.title = detail || title;
  row.append(lead, text, ...end);

  return row;
}
