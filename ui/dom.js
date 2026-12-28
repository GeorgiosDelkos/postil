// Small DOM helpers shared by the page's modules.

import { seenParts } from "./unseen.js";

export const $ = (id) => document.getElementById(id);

// Whether `event`, a key event, belongs to an input method's composition (picking or
// cancelling a Japanese or Chinese candidate): WebKit sets `isComposing`, and reports the key
// as 229 while it does.
export function isComposing(event) {
  return Boolean(event.isComposing) || event.keyCode === 229;
}

// Holds back redraws of `dialogEl` (a dialog, or any element) while an input method composes in one
// of its fields: the field drawn again would end the composition and drop the candidate being
// picked. `held()` is true while it composes, and then `redraw` runs once when the composition
// ends. A dialog closed mid-composition (which fires no `compositionend`) holds nothing back once
// opened again.
export function composingGate(dialogEl, redraw) {
  let composing = false;
  let waiting = false;
  dialogEl.addEventListener("compositionstart", () => {
    composing = true;
  });
  dialogEl.addEventListener("compositionend", () => {
    composing = false;
    if (!waiting) return;

    waiting = false;
    redraw();
  });
  dialogEl.addEventListener("close", () => {
    composing = false;
    waiting = false;
  });

  return {
    held() {
      if (composing) waiting = true;
      return composing;
    },
  };
}

/**
 * Runs `rebuild`, which may replace the elements inside `container`, and gives the focus back
 * to the box that had it, with its caret and selection: a view drawn again because something
 * else changed must not take the box the engineer types in, or the button they reached, away
 * from them. A box the rebuild put back as it was (a question's form, kept across redraws)
 * gets it back unless the rebuild gave the focus to another; one it replaced, by its
 * `data-focus-key`. A replaced element without a key, or whose key is not drawn again, is left
 * as the rebuild leaves it; with `byLook`, one without a key goes to the element drawn with
 * the same class and text (or the only one with its class), else to `otherwise` when given,
 * unless the rebuild has put the focus somewhere. With `preventScroll` the box is not brought into
 * view: for a container that keeps its place itself, whose reader may be far from the box.
 */
export function keepFocus(
  container,
  rebuild,
  { byLook = false, otherwise = null, preventScroll = false } = {},
) {
  const doc = globalThis.document;
  const active = doc?.activeElement;
  const held = active && container.contains(active) ? active : null;
  const caret =
    held && typeof held.selectionStart === "number"
      ? [held.selectionStart, held.selectionEnd, held.selectionDirection]
      : null;
  rebuild();
  const restore = (box) => {
    box.focus({ preventScroll });
    if (caret && typeof box.setSelectionRange === "function") {
      const end = box.value?.length ?? 0;
      box.setSelectionRange(Math.min(caret[0], end), Math.min(caret[1], end), caret[2]);
    }
  };
  if (!held || doc.activeElement === held) return;

  const nowhere = doc.activeElement === null || doc.activeElement === doc.body;

  if (held.isConnected) {
    // Taken out and put back, it lost the focus, unless the rebuild gave it to another box.
    if (nowhere) restore(held);

    return;
  }

  const key = held.dataset?.focusKey;
  if (key) {
    const again = container.querySelector(`[data-focus-key="${CSS.escape(key)}"]`);
    if (again) restore(again);

    return;
  }

  if (!byLook || !nowhere) return;

  // `getAttribute`: an SVG element's `className` is not a string.
  const look = held.getAttribute("class");
  const sharing = look ? [...container.getElementsByClassName(look)] : [];
  const match =
    sharing.find((node) => node.textContent === held.textContent) ??
    (sharing.length === 1 ? sharing[0] : otherwise);
  match?.focus({ preventScroll: true });
}

/**
 * Focuses `box`, which was just drawn, unless the engineer is typing in another box: an
 * editor drawn again with the view must not take the focus from the box beside it. `options` are
 * those of `focus`.
 */
export function focusUnlessTyping(box, options) {
  const active = globalThis.document?.activeElement;
  const typing =
    active?.isConnected &&
    active !== box &&
    (active.tagName === "TEXTAREA" || active.tagName === "INPUT" || active.isContentEditable);
  if (!typing) box.focus(options);
}

// Whether the focus is nowhere: what had it was disabled, or drawn again.
export function nothingFocused() {
  return !document.activeElement || document.activeElement === document.body;
}

// What `error` says, whatever was thrown.
export const errorText = (error) => String(error?.message ?? error);

/**
 * `url` if it is a web address (http or https), else "". A link's address that came from
 * GitHub (a CI check's log, a pull request) goes through this before it is an `href`: a
 * `javascript:` one would run in the page, which can reach every `api/` route.
 * @param {unknown} url
 * @returns {string}
 */
export function webUrl(url) {
  if (typeof url !== "string") return "";
  try {
    const { protocol } = new URL(url);
    return protocol === "https:" || protocol === "http:" ? url : "";
  } catch {
    return "";
  }
}

// Opens `url` in the browser, as a click on a link to it does (src/shell.rs).
export function openLink(url) {
  const link = el("a");
  link.href = url;
  link.rel = "noopener noreferrer";
  link.click();
}

// Scrolls `element` to `top`, gliding there unless the Mac asks for reduced motion.
export function scrollSmoothly(element, top) {
  const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;
  element.scrollTo({ top, behavior: reduce ? "auto" : "smooth" });
}

// `count` of `noun`, its plural taking an `s`: "1 line", "2 lines", "0 lines".
export function countText(count, noun) {
  return `${count} ${noun}${count === 1 ? "" : "s"}`;
}

export function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;

  return node;
}

// A button that does nothing by itself, where one of no type would send the form it is in.
export function plainButton(className, text) {
  const button = el("button", className, text);
  button.type = "button";

  return button;
}

// Appends code `text` to `node`, each character that is not drawn (unseen.js) in a mark, which
// draws its name and keeps it from changing how the rest is drawn. The text stays what it is, for
// what copies it or counts in it. `goesOn` when more follows on its line. Returns `node`.
export function appendSeen(node, text, goesOn = false, isProse = false) {
  for (const part of seenParts(text, goesOn, isProse)) {
    if (part.code === undefined) {
      node.append(part);
      continue;
    }

    const mark = el("span", "unseen", part.char);
    mark.dataset.code = part.code;
    mark.title = `${part.code}: a character that is not drawn, and may hide what the text says`;
    node.append(mark);
  }

  return node;
}

// A `tag` of code `text`, as `appendSeen` draws it.
export const seenCode = (tag, className, text) => appendSeen(el(tag, className), text);

// Appends a line of colored code to `node`: `tokens` are its `[class, text]` pairs
// (src/highlight.rs), a token with no class being plain text. `goesOn` when more follows on it.
export function appendTokens(node, tokens, goesOn = false) {
  tokens.forEach(([className, text], at) => {
    const next = tokens[at + 1];
    const more = next ? !next[1].startsWith("\n") : goesOn;
    if (className) node.append(appendSeen(el("span", className), text, more));
    else appendSeen(node, text, more);
  });

  return node;
}

// A styled Postil checkbox wrapping a native `<input type="checkbox">` so keyboard navigation,
// screen-reader semantics, and dark and light visuals all stay uniform across Hub, Plan Gate,
// and PR Review.
export function postilCheckbox({
  checked = false,
  disabled = false,
  ariaLabel = "",
  title = "",
  onChange,
}) {
  const input = el("input", "postil-check");
  input.type = "checkbox";
  input.checked = checked;
  input.disabled = disabled;
  if (ariaLabel) input.setAttribute("aria-label", ariaLabel);
  if (title) input.title = title;
  if (onChange) input.addEventListener("change", () => onChange(input.checked));

  return input;
}

// Every dialog's close button: one square with an × (drawn by CSS, `.dialog-close`) at the
// right end of the header, the same in every dialog. `button` keeps its handler and any
// `data-key`; its words go, so a dialog closed by `esc` no longer says it in its header.
export function asCloseButton(button, label = "Close") {
  button.className = "icon-button dialog-close";
  button.textContent = "";
  button.setAttribute("aria-label", label);
  button.title = `${label} (Esc)`;

  return button;
}

export function closeButton(onClick, label) {
  const button = plainButton();
  button.addEventListener("click", onClick);

  return asCloseButton(button, label);
}

// The way back out of a view drawn over a pane (the changes view, a change map): a square
// with a left chevron (`.back-button`) before the pane's title. `className` keeps the
// caller's own class for its rules and tests.
export function backButton(onClick, label, className = "") {
  const button = plainButton(`icon-button back-button ${className}`.trim());
  button.setAttribute("aria-label", label);
  button.title = `${label} (Esc)`;
  button.addEventListener("click", onClick);

  return button;
}

// The glyph inside each kind of status icon that has one.
const STATUS_GLYPHS = {
  needs: "!",
  addressed: "✓",
  answered: "✓",
  resolved: "✓",
  silent: "–",
  failed: "×",
};

// The status icon of a card or a dialog: its shape is CSS (`.status-icon.<kind>`).
export function statusIcon(kind) {
  const glyph = STATUS_GLYPHS[kind] ?? "";
  const icon = el("span", `status-icon ${kind}`, glyph);
  icon.setAttribute("aria-hidden", "true");

  return icon;
}

// Puts `text` on the clipboard, and says how: "clipboard", "command", or null when it could
// not. The Clipboard API needs a secure context, which a custom URL scheme may not count as;
// the older copy command works from any page with a selection, so it is the fallback
// ("command"). Its selection takes the focus, and it is made inside the open modal dialog
// when there is one: outside it the page is inert, and nothing there can be selected.
export async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);

    return "clipboard";
  } catch {
    // Fall through to the copy command below.
  }

  const area = el("textarea");
  area.value = text;
  area.className = "copy-buffer";
  (document.querySelector("dialog:modal") ?? document.body).append(area);
  area.select();
  const copied = document.execCommand("copy");
  area.remove();

  return copied ? "command" : null;
}

// Wraps `send(body)` so its calls go out one at a time, in the order made, and a body that a
// newer one replaced while it waited is never sent. Four workers answer the page
// (docs/design.md, "Why threads"), so two saves sent together could be written in either
// order, the older one last. `send` reports its own failures; one that throws does not stop
// the next. The promise returned settles once every body made so far is sent.
export function latestOnly(send) {
  let running = null;
  let queued = null;
  async function drain() {
    while (queued) {
      const { body } = queued;
      queued = null;
      try {
        await send(body);
      } catch {
        // `send` shows its own failure; the next body still goes.
      }
    }
    running = null;
  }

  return (body) => {
    queued = { body };
    running ??= drain();
    return running;
  };
}

// How far, in CSS pixels, a release may land from its press and still be the same click.
const CLICK_SLOP = 4;

const FOCUS_KEYED = "[data-focus-key]";

// What a redraw puts back in a node's place looks the same: its tag, its classes, and the keys
// of the row and the control it is in.
function looks(node) {
  const row = node.closest("[data-key]")?.dataset.key ?? "";
  const control = node.closest(FOCUS_KEYED)?.dataset.focusKey ?? "";

  return `${node.tagName}|${node.getAttribute("class") ?? ""}|${row}|${control}`;
}

// What `control` says, for telling whether it still does the same: its numbers count or age.
const wordsOf = (control) => (control?.textContent ?? "").replace(/\d+/g, "#");

// Where a redraw moved the control that was pressed: the one shown in `dialog`, or outside every
// dialog without one, with its key and its words; null when there is not exactly one.
function movedControl({ control, words }, dialog) {
  if (!control) return null;

  const same = [...(dialog ?? document).querySelectorAll(FOCUS_KEYED)].filter(
    (node) =>
      node.dataset.focusKey === control &&
      wordsOf(node) === words &&
      node.getClientRects().length > 0 &&
      (dialog || !node.closest("dialog")),
  );

  return same.length === 1 ? same[0] : null;
}

// Gives a click lost to a redraw to what the redraw put under the pointer. WebKit fires no
// click when the node pressed is gone by the release, and a dialog drawn again while it is
// pressed (a run's, as the run streams) replaces every node in it: the click would reach
// nothing. A press and release at one point whose pressed node left the page is clicked again
// on the node now there (shifted with the dialog if a taller redraw recentered it), if it looks
// the same (`looks`) and is in the same dialog, still open, or on the pressed control where the
// redraw moved it (`movedControl`): a redraw that closed the dialog, or drew something else in
// place of the control, takes the click with it, as it must not land on what lay behind. A
// pressed node still on the page gets its own click, so nothing is clicked twice; a drag,
// released elsewhere, or a disabled control gets none.
export function keepClicksAcrossRedraws(root = document) {
  let press = null;
  root.addEventListener(
    "pointerdown",
    (event) => {
      const node = event.target;
      const dialog = node instanceof Element ? node.closest("dialog") : null;
      const box = dialog?.getBoundingClientRect();
      const button = node instanceof Element ? node.closest("button, a") : null;
      // A button with no key of its own, in a row that has one, is not the row.
      const control = button?.matches(FOCUS_KEYED) ? button : null;
      press =
        event.button === 0 && node instanceof Element
          ? {
              x: event.clientX,
              y: event.clientY,
              node,
              looks: looks(node),
              control: control?.dataset.focusKey ?? null,
              words: wordsOf(control),
              dialog,
              dialogLeft: box?.left ?? 0,
              dialogTop: box?.top ?? 0,
            }
          : null;
    },
    true,
  );
  root.addEventListener(
    "pointerup",
    (event) => {
      const pressed = press;
      press = null;
      if (!pressed || pressed.node.isConnected || event.button !== 0) return;

      const moved = Math.hypot(event.clientX - pressed.x, event.clientY - pressed.y);
      if (moved > CLICK_SLOP) return;

      const { dialog } = pressed;
      let atX = event.clientX;
      let atY = event.clientY;
      if (dialog) {
        if (!(dialog.isConnected && dialog.open)) return;

        const box = dialog.getBoundingClientRect();
        atX += box.left - pressed.dialogLeft;
        atY += box.top - pressed.dialogTop;
      }

      const under = document.elementFromPoint(atX, atY);
      const isSame =
        under !== null &&
        looks(under) === pressed.looks &&
        (!pressed.control || wordsOf(under.closest(FOCUS_KEYED)) === pressed.words);
      const at = isSame ? under : movedControl(pressed, dialog);
      if (!at || at.closest(":disabled")) return;
      if (dialog && !dialog.contains(at)) return;
      if (!dialog && at.closest("dialog")) return;

      const { clientX, clientY, screenX, screenY, metaKey, shiftKey, altKey, ctrlKey } = event;
      at.dispatchEvent(
        new MouseEvent("click", {
          bubbles: true,
          cancelable: true,
          view: window,
          detail: 1,
          clientX,
          clientY,
          screenX,
          screenY,
          metaKey,
          shiftKey,
          altKey,
          ctrlKey,
        }),
      );
    },
    true,
  );
}

// The keys that move between the radios of a group, as the ARIA radio group pattern has them:
// the next radio, the previous one, the first and the last.
const RADIO_STEPS = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };

// Makes `radios` (the buttons of one role="radiogroup", in order) move with the arrow keys, as
// a radio group does: an arrow focuses and chooses the next or previous radio, wrapping round,
// Home and End the first and the last; a disabled radio is passed over. A key with a modifier
// is left to the browser. The group is one tab stop, as a native one is: the checked radio, or
// the first that is not disabled while none is, and the stop follows the radio chosen.
export function radioArrowKeys(radios) {
  const rove = (stop) => {
    for (const each of radios) each.tabIndex = each === stop ? 0 : -1;
  };
  const enabled = radios.filter((each) => !each.disabled);
  rove(enabled.find((each) => each.getAttribute("aria-checked") === "true") ?? enabled[0]);
  for (const radio of radios) {
    radio.addEventListener("click", () => rove(radio));
    radio.addEventListener("keydown", (event) => {
      if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;

      const enabled = radios.filter((each) => !each.disabled);
      if (enabled.length === 0) return;

      let next;
      if (event.key === "Home") next = enabled[0];
      else if (event.key === "End") next = enabled.at(-1);
      else if (event.key in RADIO_STEPS) {
        const at = enabled.indexOf(radio);
        const from = at === -1 ? 0 : at;
        next = enabled[(from + RADIO_STEPS[event.key] + enabled.length) % enabled.length];
      } else return;
      event.preventDefault();
      rove(next);
      next.focus();
      if (next !== radio) next.click();
    });
  }
}
