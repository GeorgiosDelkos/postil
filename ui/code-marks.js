// The marks beside a line of the code: the map's stripe and chip, and the notes'.

import { el, plainButton } from "./dom.js";

// A button beside a line, out of the Tab order.
function markButton(className, text, title) {
  const button = plainButton(className, text);
  button.tabIndex = -1;
  if (title !== undefined) button.title = title;

  return button;
}

// The stripe of `mark`, `kind` naming it to a reader. One that is `dimmed` has the class `state`
// ("outdated", "resolved"), and its tooltip says that word too.
function stripeNode(className, mark, { kind, dimmed, state }) {
  const stripe = markButton(className, "", dimmed ? `${mark.label} (${state})` : mark.label);
  stripe.classList.toggle(state, dimmed);
  stripe.setAttribute("aria-label", `${kind}: ${mark.label}`);

  return stripe;
}

// The `+N` button for the `count` other marks on a line.
function moreNode(className, count, noun) {
  const more = markButton(className, `+${count}`);
  more.setAttribute("aria-label", `${count} more ${noun}${count === 1 ? "" : "s"} on this line`);

  return more;
}

function clear(row, selector) {
  for (const old of row.querySelectorAll(selector)) old.remove();
}

// Draws `mark` (app.js, `markByLine`) on `row`, or nothing for null: the stripe at the
// gutter's left edge, beside the line number rather than in it, whose press would start a
// line selection; a flow's step number; and on the node's first line its chip, before any
// note chip, and the count of other diagrams on the line.
export function drawMark(row, mark) {
  clear(row, ".map-stripe, .map-step, .map-chip, .map-chip-more");
  if (mark === null) {
    delete row.dataset.markKey;

    return;
  }

  row.dataset.markKey = mark.key;
  const number = row.querySelector(".n");
  number.before(
    stripeNode("map-stripe", mark, { kind: "Map", dimmed: mark.outdated, state: "outdated" }),
  );
  if (mark.step !== null) number.before(el("span", "map-step", String(mark.step)));
  if (!mark.chip) return;

  const { label, others } = mark.chip;
  const noteChip = row.querySelector(".note-chip, .note-chip-more");
  row.insertBefore(markButton("map-chip", label, label), noteChip);
  if (others.length > 0) {
    row.insertBefore(moreNode("map-chip-more", others.length, "diagram"), noteChip);
  }
}

// Draws `mark` (app.js, `noteMarkByLine`) on `row`, or nothing for null: the amber stripe
// along the gutter's right edge spanning the note's lines, its clickable chip on its first
// line, and a `+N` menu button when other notes overlap on that line.
export function drawNoteMark(row, mark) {
  clear(row, ".note-stripe, .note-chip, .note-chip-more");
  if (mark === null) {
    delete row.dataset.noteKey;

    return;
  }

  row.dataset.noteKey = mark.key;
  row
    .querySelector(".n")
    .after(
      stripeNode("note-stripe", mark, { kind: "Note", dimmed: mark.resolved, state: "resolved" }),
    );
  if (!mark.chip) return;

  const { label, others, resolved } = mark.chip;
  const chip = markButton("note-chip", label, label);
  chip.classList.toggle("resolved", resolved);
  row.append(chip);
  if (others.length > 0) row.append(moreNode("note-chip-more", others.length, "note"));
}
