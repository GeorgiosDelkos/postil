// The signal over the dock: what happened, or went wrong, with no better place to show.

import { $, closeButton, el, plainButton } from "./dom.js";
import { uiIcon } from "./ui-icons.js";

const SIGNAL_ICON = { work: "bell", done: "check", you: "alertCircle", fail: "alertCircle" };
// How long a signal stands, in ms. What went wrong stands until it is dismissed.
const SIGNAL_MS = { work: 5000, done: 5000, you: 9000 };

// How long a signal with an action stands: long enough to reach its button by the keyboard.
const ACTION_MS = 12000;

// What went wrong and was not dismissed yet, `{ text, action }`, the latest last: another signal
// takes its place only while it stands. No more than the latest few, so that what fails again and
// again, each time in other words, is not a pile to dismiss.
const failures = [];
const MAX_FAILURES = 5;

// Where the focus was before it came into the signal, for a closed one to give it back.
let toastOpener = null;

// The modal dialogs open when the signal was last raised: it lies over these, and under any
// opened since.
let toastOver = new Set();

// The signal elements that already keep their timer stopped while the focus is in them.
const TOASTS_HELD = new WeakSet();

// A signal: a few words over the dock, in the colour of what they mean (`tone`, as in
// `tone-<it>`), for what has no better place to show. It goes by itself, or by its button; one that
// says what went wrong (`fail`) by its button alone.
// `action` (`{ label, run }`) adds a button before Dismiss, such as Open for work started in
// another repository (issue #301): a button in the tab order, which closes the signal and
// runs. Closed while the focus is in it, the signal gives the focus back to where it came from.
// While the focus is in it, it does not go by itself: a keyboard reaching Open would otherwise
// see it vanish under it.
export function showToast(text, tone = "work", action = null) {
  if (tone === "fail") {
    // Said again, it is one message still.
    const same = failures.findIndex((failure) => failure.text === text);
    if (same >= 0) failures.splice(same, 1);
    failures.push({ text, action });
    if (failures.length > MAX_FAILURES) failures.shift();
  }

  drawToast(text, tone, action);
}

// Takes back a failure that is over. One on the screen closes as by its button.
function withdraw(failure) {
  const at = failures.indexOf(failure);
  if (at < 0) return;

  if (showToast.failure === failure) {
    showToast.close();

    return;
  }

  failures.splice(at, 1);
}

// Whether `toast` is in the top layer now; false where the page has no popovers, as in a test.
const isRaised = (toast) =>
  Boolean(toast.hidePopover && toast.isConnected && toast.matches(":popover-open"));

// `rising` puts the signal over every open dialog; without it, it stays under those opened since
// it was last raised.
function drawToast(text, tone, action, rising = true) {
  const toast = $("toast");
  if (toast.addEventListener && !TOASTS_HELD.has(toast)) {
    TOASTS_HELD.add(toast);
    toast.addEventListener("focusin", (event) => {
      clearTimeout(showToast.timer);
      // None is given as the window comes back with the focus where it was.
      const from = event.relatedTarget;
      if (from && !toast.contains(from)) toastOpener = from;
    });
    toast.addEventListener("focusout", (event) => {
      if (toast.hidden || toast.contains(event.relatedTarget)) return;
      clearTimeout(showToast.timer);
      if (showToast.ms !== null) showToast.timer = setTimeout(showToast.close, showToast.ms);
    });
  }

  const failure = tone === "fail" ? failures.find((one) => one.text === text) : null;
  const heldFocus = toast.contains?.(document.activeElement) ?? false;
  const opener = toastOpener;
  const close = () => {
    clearTimeout(showToast.timer);
    const hadFocus = toast.contains(document.activeElement);
    const at = failures.indexOf(failure);
    if (at >= 0) failures.splice(at, 1);

    // What went wrong before this, and is not dismissed, is there again.
    const left = failures.at(-1);
    if (left) {
      drawToast(left.text, "fail", left.action, false);

      return;
    }

    toast.hidden = true;
    showToast.failure = null;
    if (isRaised(toast)) toast.hidePopover();

    if (hadFocus && toastOpener?.isConnected) toastOpener.focus();
    toastOpener = null;
  };
  const said = el("span", "toast-text", text);

  // No key closes it: Escape stops a run, or closes the dialog under it.
  const dismiss = closeButton(close, "Dismiss");
  dismiss.title = "Dismiss";
  toast.className = `toast tone-${tone}`;
  const parts = [uiIcon(SIGNAL_ICON[tone]), said];
  if (action) {
    const act = plainButton("button toast-action", action.label);
    act.addEventListener("click", () => {
      close();
      action.run();
    });
    parts.push(act);
  }

  toast.replaceChildren(...parts, dismiss);
  toast.hidden = false;
  // Over the dialogs too, which are in the top layer: shown again, it is the last one there.
  const shown = isRaised(toast);
  if (toast.hidePopover && toast.isConnected && (rising || !shown)) {
    if (shown) toast.hidePopover();
    toast.showPopover();
    toastOver = new Set(document.querySelectorAll("dialog:modal"));
  }

  // The button that had the focus is gone with the last signal: its place is this one's.
  if (heldFocus) {
    dismiss.focus();
    toastOpener = opener;
  }

  clearTimeout(showToast.timer);
  showToast.close = close;
  showToast.failure = failure;
  showToast.ms = SIGNAL_MS[tone] ?? null;
  if (showToast.ms === null) return;
  if (action) showToast.ms = Math.max(ACTION_MS, showToast.ms);

  // A signal shown while the focus is in the last one waits for the focus to leave.
  const focused = document.activeElement;
  if (!focused || focused === document.body || !toast.contains(focused)) {
    showToast.timer = setTimeout(close, showToast.ms);
  }
}

// Lets a signal be pressed while a dialog is open. What is outside a modal dialog is inert, the
// signal too, though it is drawn over it: a press on it lands on the dialog, which takes it for
// one outside its box and closes. It cannot stand inside the dialog instead, as a dialog drawn
// again, or closed, would take it along. Under a dialog opened after it, the signal takes no
// press: what is seen there is the dialog's.
export function toastOverDialogs() {
  // Opened again, a dialog lies over a signal it was under. `close` does not bubble.
  document.addEventListener("close", (event) => toastOver.delete(event.target), { capture: true });

  const within = (event, node) => {
    const box = node.getBoundingClientRect();
    const { clientX: x, clientY: y } = event;
    return x >= box.left && x <= box.right && y >= box.top && y <= box.bottom;
  };
  for (const type of ["pointerdown", "mousedown", "mouseup", "click"]) {
    document.addEventListener(
      type,
      (event) => {
        const toast = $("toast");
        // A key's click has no place (`detail` 0), and is on what has the focus.
        if (toast.hidden || (type === "click" && event.detail === 0)) return;
        const open = [...document.querySelectorAll("dialog:modal")];
        if (!open.length || !open.every((dialog) => toastOver.has(dialog))) return;
        if (!within(event, toast)) return;

        event.preventDefault();
        event.stopImmediatePropagation();
        const dismiss = toast.querySelector(".dialog-close");
        if (type === "click" && within(event, dismiss)) dismiss.click();
      },
      { capture: true },
    );
  }
}

// A signal for what went wrong. Returns what takes it back, for a failure that can be over
// by itself; one already told by something else stays, as that may not be over.
export function showError(text) {
  const told = failures.some((failure) => failure.text === String(text));
  showToast(String(text), "fail");
  const failure = failures.at(-1);

  return () => {
    if (!told) withdraw(failure);
  };
}
