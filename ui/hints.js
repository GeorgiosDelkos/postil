// What a button or a row does, said beside it a moment after the pointer rests on it or the
// keyboard reaches it: the element's `title`, drawn by the page in place of the system's own
// tooltip, with the key that does the same at its end.

import { el } from "./dom.js";

const DELAY_MS = 350;
// How often a hint shown looks whether its element still is.
const WATCH_MS = 250;
// The room kept to the element and to the window's edges, in px.
const GAP = 8;
// How far a hand at rest lets the pointer drift, in px.
const REST = 4;

const KEY = /^(?:[⌘⇧⌥⌃]+.{1,2}|Esc|Space|↵|[A-Z0-9?/])$/u;

// A title's text and the key at its end in parentheses, null for none. Pure, for `node --test`.
export function splitHint(title) {
  const match = /^([\s\S]*\S)\s*\(([^()]+)\)(\.?)$/u.exec(title);
  if (!match || !KEY.test(match[2])) return { text: title, key: null };
  return { text: match[1] + match[3], key: match[2] };
}

// Where a hint of `size` stands for an element at `box`, in a window of `view`: centred over it,
// or under it where there is no room over it. Pure, for `node --test`.
export function hintPlace(box, size, view) {
  const middle = box.left + box.width / 2 - size.width / 2;
  const left = Math.max(GAP, Math.min(view.width - size.width - GAP, middle));
  const over = box.top - size.height - GAP;
  if (over >= GAP) return { left, top: over };

  const lowest = Math.max(GAP, view.height - size.height - GAP);

  return { left, top: Math.min(box.top + box.height + GAP, lowest) };
}

// Draws the hints of `root`'s elements in `hintEl`, a manual popover.
export function hints({ root, hintEl }) {
  // The element under the pointer whose title is held back, `{ target, title, label }`, so that
  // the system does not show it too; it gets the title back as the pointer leaves.
  let held = null;
  let timer = null;
  let watch = null;

  // Where the pointer last pressed, until it moves: what the press drew anew under it (the
  // button again, a dialog) has the pointer over it, and nobody asked what it does.
  let pressedAt = null;
  const titled = new MutationObserver(() => {
    if (!held?.target.hasAttribute("title")) return;

    // The page named it anew under the pointer.
    const { target, title, label } = held;
    // The name it was lent is of its old title.
    if (label && target.getAttribute("aria-label") === title) target.removeAttribute("aria-label");
    const shown = hintEl.matches(":popover-open");
    take(target);
    if (shown) show(target, held.title);
  });

  function take(target) {
    const title = target.getAttribute("title");
    held = { target, title, label: false };
    target.removeAttribute("title");
    // A name that was only its title stays its name.
    if (!target.hasAttribute("aria-label") && !target.textContent.trim()) {
      target.setAttribute("aria-label", title);
      held.label = true;
    }

    titled.takeRecords();
    titled.observe(target, { attributes: true, attributeFilter: ["title"] });
  }

  function giveBack() {
    if (!held) return;

    titled.disconnect();
    const { target, title, label } = held;
    held = null;
    if (!target.hasAttribute("title")) target.setAttribute("title", title);
    if (label) target.removeAttribute("aria-label");
  }

  function show(target, title) {
    if (!target.isConnected || !title.trim()) return;

    const { text, key } = splitHint(title);
    hintEl.replaceChildren(
      el("span", "hover-hint-text", text),
      ...(key ? [el("kbd", "", key)] : []),
    );
    // Shown again, it is the last one in the top layer: over an open dialog too.
    if (hintEl.matches(":popover-open")) hintEl.hidePopover();
    hintEl.showPopover();
    const size = { width: hintEl.offsetWidth, height: hintEl.offsetHeight };
    const view = { width: innerWidth, height: innerHeight };
    const { left, top } = hintPlace(target.getBoundingClientRect(), size, view);
    hintEl.style.left = `${Math.round(left)}px`;
    hintEl.style.top = `${Math.round(top)}px`;

    // An element taken away under a pointer at rest sends no event.
    clearInterval(watch);
    watch = setInterval(() => {
      if (!target.isConnected || !target.checkVisibility()) hide();
    }, WATCH_MS);
  }

  function hide() {
    clearTimeout(timer);
    clearInterval(watch);
    if (hintEl.matches(":popover-open")) hintEl.hidePopover();
  }

  root.addEventListener("pointerover", (event) => {
    if (pressedAt && Math.hypot(event.clientX - pressedAt.x, event.clientY - pressedAt.y) > REST) {
      pressedAt = null;
    }

    if (event.pointerType !== "mouse" || held?.target.contains(event.target)) {
      const inner = event.target.closest?.("[title]");
      if (!inner || !held || !held.target.contains(inner)) return;
    }

    hide();
    giveBack();
    const target = event.target.closest?.("[title]");
    if (!target) return;

    take(target);
    if (pressedAt) return;

    timer = setTimeout(() => held && show(held.target, held.title), DELAY_MS);
  });
  root.addEventListener("pointerout", (event) => {
    if (!held || held.target.contains(event.relatedTarget)) return;
    hide();
    giveBack();
  });
  root.addEventListener("focusin", (event) => {
    hide();
    const target = event.target;
    if (!root.classList.contains("keyboard-input")) return;

    const title = held?.target === target ? held.title : target.getAttribute?.("title");
    if (title) timer = setTimeout(() => show(target, title), DELAY_MS);
  });
  root.addEventListener(
    "pointerdown",
    (event) => {
      pressedAt = { x: event.clientX, y: event.clientY };
    },
    { capture: true, passive: true },
  );
  for (const end of ["pointerdown", "keydown", "wheel", "focusout"]) {
    root.addEventListener(end, hide, { capture: true, passive: true });
  }

  window.addEventListener("blur", hide);
}
