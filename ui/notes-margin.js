// The open file's notes beside their lines: a card stands at its note's first line and goes
// with the code as it scrolls. Where two would meet, the later one moves down.

import { el, keepFocus } from "./dom.js";
import { cardLight } from "./card-light.js";

const GAP = 8;

// Where cards that want to start at `wanted` (in order) and are `heights` tall stand: each at
// its own place, or under the card before. Pure, for `node --test`.
export function stackCards(wanted, heights, gap = GAP) {
  let least = 0;
  return wanted.map((top, index) => {
    const at = Math.max(top, least);
    least = at + heights[index] + gap;
    return at;
  });
}

// `notesEl` is the tray's panel and `codeEl` the code beside it, whose lines `code.lineTop(index)`
// places and whose end `code.setOverhang(px)` moves so that a card under the last line can be
// scrolled to.
export function notesMargin({ notesEl, codeEl, code }) {
  const track = el("div", "margin-track");
  const light = cardLight({ codeEl, name: "note-lit" });

  // The notes drawn: `{ id, line, last, node }`, the note's first and last line, 0-based.
  let cards = [];

  // The id of the note whose card the pointer lit last, until the pointer leaves the cards or the
  // keyboard goes to another one; null when there is none.
  let pointed = null;
  let on = false;

  // While the cards are drawn anew, the focus put back on one is no move of the keyboard's.
  let drawing = false;

  function follow() {
    if (!on) return;
    const shift = codeEl.getBoundingClientRect().top - notesEl.getBoundingClientRect().top;
    track.style.transform = `translateY(${shift - codeEl.scrollTop}px)`;
  }

  // The card the pointer or the keyboard is on lights up together with its lines.
  function join(event) {
    const card = cards.find(({ node }) => node.contains(event.target));
    if (event.type === "pointerover") pointed = card?.id ?? null;
    else if (!drawing && card?.id !== pointed) pointed = null;

    lightCard(card);
  }

  // Lights `card` and its lines, or nothing when there is none.
  function lightCard(card) {
    if (card) light.show(card.node, card.line, card.last ?? card.line);
    else light.hide();
  }

  track.addEventListener("pointerover", join);
  track.addEventListener("pointerleave", () => {
    pointed = null;
    lightCard(null);
  });
  track.addEventListener("focusin", join);
  // The focus that moves within a card, to its own buttons, keeps its light.
  track.addEventListener("focusout", (event) => {
    const card = cards.find(({ node }) => node.contains(event.target));
    if (!card?.node.contains(event.relatedTarget)) lightCard(null);
  });

  function place() {
    if (!on) return;

    const heights = cards.map(({ node }) => node.offsetHeight);
    const tops = stackCards(
      cards.map(({ line }) => code.lineTop(line)),
      heights,
    );
    cards.forEach(({ node }, index) => {
      node.style.top = `${tops[index]}px`;
    });
    code.setOverhang(cards.length ? tops.at(-1) + heights.at(-1) + GAP : 0);
    follow();
  }

  codeEl.addEventListener("scroll", follow, { passive: true });
  new ResizeObserver(place).observe(codeEl);
  new ResizeObserver(place).observe(notesEl);
  notesEl.addEventListener(
    "wheel",
    (event) => {
      if (on) codeEl.scrollTop += event.deltaY;
    },
    { passive: true },
  );
  // A card the keyboard goes to is brought into view by the code's scroll, which the cards
  // follow, not by the panel's own.
  notesEl.addEventListener("focusin", (event) => {
    if (!on || drawing) return;

    notesEl.scrollTop = 0;
    const card = cards.find(({ node }) => node.contains(event.target));
    if (!card) return;

    const top = parseFloat(card.node.style.top);
    const { scrollTop, clientHeight } = codeEl;
    if (top >= scrollTop && top + card.node.offsetHeight <= scrollTop + clientHeight) return;

    codeEl.scrollTop = top - clientHeight / 3;
  });

  return {
    // Draws `next` beside the code, in the order of their lines, with `foot` under them all.
    show(next, foot = null) {
      on = true;
      light.hide();
      cards = next.toSorted((a, b) => a.line - b.line);
      drawing = true;
      try {
        keepFocus(notesEl, () => {
          track.replaceChildren(...cards.map(({ node }) => node));
          notesEl.replaceChildren(track, ...(foot ? [foot] : []));
        });
      } finally {
        drawing = false;
      }

      place();

      // The pointer has not left the card it was on, and tells nothing of the one in its place.
      // A card the keyboard was on is lit by the focus put back on it, if it still takes it.
      const under = cards.find(({ id }) => id === pointed);
      if (under) lightCard(under);
    },
    hide() {
      if (!on) return;

      on = false;
      cards = [];
      pointed = null;
      lightCard(null);
      code.setOverhang(0);
    },
    place,
  };
}
