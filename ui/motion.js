// The page's small one-shot motions (docs/design.md, "Motion"): each is short and ends still,
// none runs in an idle window, and none runs at all for a reader who asked for less motion.

import { el } from "./dom.js";

// Whether the reader asked for less motion.
export const isStill = () => matchMedia("(prefers-reduced-motion: reduce)").matches;

// Takes `className` off `node` when its motion has ended, so that it plays once: left on, it
// would play again each time the node is shown after being hidden.
export function once(node, className) {
  const end = (event) => {
    if (event.target !== node) return;

    node.removeEventListener("animationend", end);
    node.classList.remove(className);
  };
  node.addEventListener("animationend", end);
}

// ---- From one screen to the next -------------------------------------------------------------

// Runs `change`, which redraws the page, easing from what was on screen to what comes.
export function eased(change) {
  if (isStill() || !document.startViewTransition) {
    change();

    return null;
  }

  // A newer one takes over from one under way, whose promises then reject.
  const transition = document.startViewTransition(change);
  for (const step of [transition.ready, transition.finished]) step.catch(() => {});

  return transition;
}

// How many items `morphed` moves: past these, the rest fade with the page.
const MOST_MORPHS = 40;
let morphs = 0;

// As `eased`, for a `change` that draws the items in `host` in another shape: each one on screen
// (`data-unified-id`) turns from the one into the other.
export function morphed(host, change) {
  const shown = () => {
    const frame = host.getBoundingClientRect();

    return [...host.querySelectorAll("[data-unified-id]")].filter((node) => {
      const box = node.getBoundingClientRect();
      return box.width > 0 && box.bottom > frame.top && box.top < frame.bottom;
    });
  };
  const names = new Map();
  const named = [];
  const name = (node, as) => {
    node.style.viewTransitionName = as;
    // Cut to the box on its way, not stretched to it (board.css).
    node.style.viewTransitionClass = "item";
    named.push([node, as]);
  };
  // Without the class each would be stretched into the other's shape: the page only fades then.
  if (!isStill() && globalThis.CSS?.supports("view-transition-class", "item")) {
    for (const node of shown().slice(0, MOST_MORPHS)) {
      const as = `item-${(morphs += 1)}`;
      names.set(node.dataset.unifiedId, as);
      name(node, as);
    }
  }

  const transition = eased(() => {
    change();
    for (const node of shown()) {
      const as = names.get(node.dataset.unifiedId);
      if (as) name(node, as);
    }
  });
  const done = () => {
    // One a newer change named again keeps that name.
    for (const [node, as] of named) {
      if (node.style.viewTransitionName !== as) continue;

      node.style.viewTransitionName = "";
      node.style.viewTransitionClass = "";
    }
  };
  transition?.finished.then(done, done);
}

// ---- The thumb that slides ------------------------------------------------------------------

// The groups where one of several is lit, and what says which.
const GROUPS = ".segmented, .top-views, .sidebar-modes, .tray-tabs";
const LIT = '[aria-checked="true"], [aria-pressed="true"], [aria-selected="true"], .active';

const SLIDE = { duration: 280, easing: "cubic-bezier(0.3, 1.3, 0.5, 1)" };

// The one lit in `group`, or null when none or several are.
function onlyLit(group) {
  const lit = group.querySelectorAll(LIT);
  return lit.length === 1 ? lit[0] : null;
}

// In a group where one is lit, a click that lights another slides the wash from the one to the
// other, in the colour of where it lands. The wash is a node of its own for as long as it
// moves, over the group's ground and under its buttons (`.slide-thumb` in cockpit.css).
export function slideThumbs(root = document) {
  root.addEventListener(
    "click",
    (event) => {
      const group = isStill() ? null : event.target.closest?.(GROUPS);
      const from = group && onlyLit(group);
      if (!from) return;

      // Before the click's own handlers light the other; they have, a frame later.
      const start = from.getBoundingClientRect();
      requestAnimationFrame(() => {
        const to = group.isConnected ? onlyLit(group) : null;
        if (to && to !== from) slide(group, start, to);
      });
    },
    true,
  );
}

function slide(group, start, to) {
  const end = to.getBoundingClientRect();
  if (Math.abs(end.left - start.left) < 1 && Math.abs(end.top - start.top) < 1) return;

  // The wash as it will be, not as far as its own fade has come.
  to.style.transitionProperty = "filter";
  const { backgroundColor, boxShadow, borderRadius } = getComputedStyle(to);
  to.style.transitionProperty = "";

  const box = group.getBoundingClientRect();
  const thumb = el("span", "slide-thumb");
  thumb.setAttribute("aria-hidden", "true");
  Object.assign(thumb.style, {
    left: `${end.left - box.left}px`,
    top: `${end.top - box.top}px`,
    width: `${end.width}px`,
    height: `${end.height}px`,
    backgroundColor,
    boxShadow,
    borderRadius,
  });
  group.append(thumb);

  // The button is bare while its wash is on the way.
  to.animate(
    { backgroundColor: ["transparent", "transparent"], boxShadow: ["none", "none"] },
    SLIDE,
  );
  const move = thumb.animate(
    {
      translate: [`${start.left - end.left}px ${start.top - end.top}px`, "0 0"],
      width: [`${start.width}px`, `${end.width}px`],
    },
    SLIDE,
  );
  const done = () => thumb.remove();
  move.finished.then(done, done);
}

// ---- Light under the pointer ----------------------------------------------------------------

// What the pointer lights: the welcome screen's dots, and a card's ground (`--px`, `--py` in
// cockpit.css, from the box's own corner; `--bx`, `--by` say where in the window that is).
const LIT_BY_POINTER = ".welcome, .note, .project-tile, .line-lane, .board-card";

export function pointerLight(root = document) {
  let frame = 0;
  let last = null;
  let lit = [];

  function place() {
    frame = 0;
    const under = [];
    for (let node = last.target.closest?.(LIT_BY_POINTER); node;) {
      under.push(node);
      node = node.parentElement?.closest(LIT_BY_POINTER);
    }

    for (const node of lit) if (!under.includes(node)) clear(node);
    lit = under;
    for (const node of lit) {
      const box = node.getBoundingClientRect();
      node.style.setProperty("--px", `${Math.round(last.clientX - box.left)}px`);
      node.style.setProperty("--py", `${Math.round(last.clientY - box.top)}px`);
      node.style.setProperty("--bx", `${Math.round(box.left)}px`);
      node.style.setProperty("--by", `${Math.round(box.top)}px`);
    }
  }

  function clear(node) {
    for (const name of ["--px", "--py", "--bx", "--by"]) node.style.removeProperty(name);
  }

  root.addEventListener(
    "pointermove",
    (event) => {
      if (event.pointerType !== "mouse" || isStill()) return;

      last = event;
      frame ||= requestAnimationFrame(place);
    },
    { passive: true },
  );
  // The pointer left the window: nothing is under it.
  root.documentElement.addEventListener("pointerleave", () => {
    for (const node of lit) clear(node);
    lit = [];
  });
}

// ---- A count that rolls ---------------------------------------------------------------------

const ROLL = { duration: 320, easing: "cubic-bezier(0.2, 0.8, 0.2, 1)" };

// The first number in `text`, or null.
const numberIn = (text) => {
  const found = /\d+/.exec(text);
  return found ? Number(found[0]) : null;
};

// Writes `text` into `node`, a count that stays on the page while what it counts changes. A new
// count rolls in, from below when it grew and from above when it fell; the first one, and one
// that says the same, are only written.
export function roll(node, text) {
  const was = node.textContent;
  if (was === text) return;

  node.textContent = text;
  if (!was || isStill() || typeof node.animate !== "function") return;

  // A line box does not move: `.rolls` makes the count a box of its own.
  node.classList.add("rolls");
  const from = (numberIn(text) ?? 0) < (numberIn(was) ?? 0) ? "-40%" : "40%";
  node.animate({ translate: [`0 ${from}`, "0 0"], opacity: [0, 1] }, ROLL);
}

// What each count drawn anew said last, by its `slot`: `{ id, text }`.
const counted = new Map();

// For a count whose node is made anew with every drawing: gives `node` back, rolling it in when
// it says something else than the node drawn before it in `slot` did. `id` names what is
// counted: the count of another thing is not a change of this one.
export function rolled(node, slot, id = "") {
  const text = node.textContent;
  const was = counted.get(slot);
  counted.set(slot, { id, text });
  if (!was || was.id !== id || was.text === text || isStill()) return node;
  if (typeof node.animate !== "function") return node;

  node.classList.add("rolls");
  const from = (numberIn(text) ?? 0) < (numberIn(was.text) ?? 0) ? "-40%" : "40%";
  node.animate({ translate: [`0 ${from}`, "0 0"], opacity: [0, 1] }, ROLL);

  return node;
}

// ---- A reply that arrives -------------------------------------------------------------------

// How long a piece of a reply takes to come up, as `.stream-piece` in runs.css has it.
const PIECE_MS = 260;

// For `view`, which shows the text of a run under way and is filled anew with every piece:
// what to call after each fill. The text new since the fill before comes up out of the
// dimness, and a caret stands at its end. A piece still on its way when the next fill comes
// goes on from where it was.
export function streamTail(view) {
  if (typeof document === "undefined" || !document.createTreeWalker) return () => {};

  let length = view.textContent.length;
  let pieces = [];

  return () => {
    const now = performance.now();
    const total = view.textContent.length;
    pieces = pieces.filter((piece) => now - piece.at < PIECE_MS && piece.from < total);
    if (total > length && !isStill()) pieces.push({ from: length, at: now });
    length = total;

    pieces.forEach((piece, index) => {
      const to = pieces[index + 1]?.from ?? total;
      // Read anew for each: the piece before split the nodes at its ends.
      for (const part of within(textsOf(view), piece.from, to)) {
        const span = el("span", "stream-piece");
        span.style.animationDelay = `${Math.round(piece.at - now)}ms`;
        once(span, "stream-piece");
        part.replaceWith(span);
        span.append(part);
      }
    });

    for (const old of view.querySelectorAll(".stream-caret")) old.remove();
    const caret = el("span", "stream-caret");
    caret.setAttribute("aria-hidden", "true");
    const end = textsOf(view).findLast(({ node }) => !node.parentElement?.closest("button, svg"));
    if (end) end.node.after(caret);
  };
}

// The text nodes of `view` in order, each with where its text begins in the whole.
function textsOf(view) {
  const walker = document.createTreeWalker(view, NodeFilter.SHOW_TEXT);
  const texts = [];
  let from = 0;
  while (walker.nextNode()) {
    const node = walker.currentNode;
    texts.push({ node, from });
    from += node.data.length;
  }

  return texts;
}

// The text of `texts` from `from` to `to` of the whole, as text nodes of their own: a node
// that reaches over an end is split there. Text is left as it is where a span cannot stand or
// already does: in a drawing, in a button, and in a piece still on its way.
function within(texts, from, to) {
  const parts = [];
  for (const text of texts) {
    const parent = text.node.parentElement;
    if (!(parent instanceof HTMLElement) || parent.closest("button, .stream-piece")) continue;

    const start = Math.max(from - text.from, 0);
    const stop = Math.min(to - text.from, text.node.data.length);
    if (start >= stop) continue;

    // The end first, while the node still holds it.
    if (stop < text.node.data.length) text.node.splitText(stop);
    parts.push(start > 0 ? text.node.splitText(start) : text.node);
  }

  return parts;
}

// ---- Sent, as a gesture ---------------------------------------------------------------------

const FLIGHT = { duration: 420, easing: "cubic-bezier(0.5, 0, 0.2, 1)", fill: "backwards" };
const FLIGHT_GAP_MS = 45;
const MOST_FLIGHTS = 5;

// Where the cards in `nodes` stand now, those in the window: ask before they are taken away,
// and give the answer to `flyTo`.
export function placesOf(nodes) {
  return [...nodes]
    .map((node) => node.getBoundingClientRect())
    .filter((box) => box.width > 0 && box.bottom > 0 && box.top < innerHeight)
    .slice(0, MOST_FLIGHTS);
}

// What was sent leaves from `places` and lands in `target`, which takes the hit (`.send-ghost`
// and `.takes-hit` in cockpit.css).
export function flyTo(places, target) {
  const goal = target?.getBoundingClientRect();
  if (!goal?.width || places.length === 0 || isStill()) return;

  const x = goal.left + goal.width / 2;
  const y = goal.top + goal.height / 2;
  const flights = places.map((box, index) => {
    const ghost = el("div", "send-ghost");
    ghost.setAttribute("aria-hidden", "true");
    Object.assign(ghost.style, {
      left: `${box.left}px`,
      top: `${box.top}px`,
      width: `${box.width}px`,
      height: `${box.height}px`,
    });
    document.body.append(ghost);

    const dx = x - (box.left + box.width / 2);
    const dy = y - (box.top + box.height / 2);
    const flight = ghost.animate(
      [
        { translate: "0 0", scale: "1", opacity: 0.9 },
        { translate: `${dx * 0.2}px ${dy * 0.5 - 10}px`, scale: "0.7", opacity: 1, offset: 0.4 },
        { translate: `${dx}px ${dy}px`, scale: "0.06", opacity: 0.4 },
      ],
      { ...FLIGHT, delay: index * FLIGHT_GAP_MS },
    );
    const done = () => ghost.remove();

    return flight.finished.then(done, done);
  });

  Promise.all(flights).then(() => {
    target.classList.remove("takes-hit");
    // Read, so the class put back starts its motion again.
    void target.offsetWidth;
    target.classList.add("takes-hit");
    once(target, "takes-hit");
  });
}

// ---- A sheet that leaves --------------------------------------------------------------------

// The sheets that leave as they came, and how long that takes (`sheet-leave` in cockpit.css).
const SHEETS = ".sheet, .settings, .note-dialog, .wizard";
const LEAVE_MS = 150;

// A sheet of more parts than this, a long run's, closes with no picture: copying it would hold
// the close back.
const MOST_PARTS = 1500;

// The sheets on their way out.
const leaving = new WeakSet();

// A closed dialog is gone from the screen at once, and WebKit cannot hold it there while it
// fades (it has no `overlay` to transition). So a sheet that closes leaves a picture of itself
// behind, which fades where it stood: a copy of what it showed, that nothing can reach, gone
// after `LEAVE_MS`. `close()` stays what it was, done when it returns.
export function sheetsLeave() {
  // A page under automation asks the document for a sheet's parts the moment it has closed,
  // and would find the picture's: there a sheet closes as it always did.
  if (navigator.webdriver) return;

  // A dialog is drawn over the whole page, a picture still fading too, whose shade would lie
  // under the dialog's own: a sheet opened as another leaves takes the picture away.
  const showModal = HTMLDialogElement.prototype.showModal;
  HTMLDialogElement.prototype.showModal = function showOverNoPicture(...given) {
    for (const ghost of document.querySelectorAll(".sheet-ghost")) ghost.remove();

    return showModal.apply(this, given);
  };

  const close = HTMLDialogElement.prototype.close;
  HTMLDialogElement.prototype.close = function closeAndLeave(...given) {
    leave(this);

    return close.apply(this, given);
  };

  // Escape closes with no call of `close()`. The dialog's own listeners may refuse it, so the
  // answer is read after them.
  document.addEventListener(
    "cancel",
    (event) => {
      const dialog = event.target;
      if (!(dialog instanceof HTMLDialogElement)) return;

      const last = (end) => {
        if (!end.defaultPrevented) leave(dialog);
      };
      dialog.addEventListener("cancel", last, { once: true });
    },
    true,
  );
}

function leave(dialog) {
  if (!dialog.open || !dialog.matches(SHEETS) || leaving.has(dialog) || isStill()) return;

  // Under a dialog that stays open the picture would not show, and its shade would darken the
  // page a second time; so would the shade of a second picture, when every sheet closes at once.
  const others = [...document.querySelectorAll("dialog[open]")].some((open) => open !== dialog);
  if (others || document.querySelector(".sheet-ghost")) return;

  const box = dialog.getBoundingClientRect();
  if (box.width === 0 || dialog.getElementsByTagName("*").length > MOST_PARTS) return;

  const ghost = el("div", `${dialog.className} sheet-ghost`);
  ghost.setAttribute("open", "");
  ghost.setAttribute("aria-hidden", "true");
  ghost.inert = true;
  for (const child of dialog.childNodes) ghost.append(child.cloneNode(true));
  // Before it is in the page: a copy with a name would take its radio group's choice, and one
  // with an id would answer for the sheet's own part.
  for (const part of ghost.querySelectorAll("[id], [name], [for]")) {
    for (const name of ["id", "name", "for"]) part.removeAttribute(name);
  }

  Object.assign(ghost.style, {
    left: `${box.left}px`,
    top: `${box.top}px`,
    width: `${box.width}px`,
    height: `${box.height}px`,
  });
  document.body.append(ghost);

  // What was scrolled stays where it was.
  const parts = dialog.querySelectorAll("*");
  const copies = ghost.querySelectorAll("*");
  parts.forEach((part, at) => {
    if (part.scrollTop > 0 && copies[at]) copies[at].scrollTop = part.scrollTop;
  });

  leaving.add(dialog);
  setTimeout(() => {
    ghost.remove();
    leaving.delete(dialog);
  }, LEAVE_MS);
}
