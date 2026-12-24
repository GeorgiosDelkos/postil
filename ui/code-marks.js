// The marks beside a line of the code: the map's stripe and chip, and the notes'.

import { el, plainButton } from "./dom.js";

// Draws `mark` (app.js, `markByLine`) on `row`, or nothing for null: the stripe at the
// gutter's left edge, beside the line number rather than in it, whose press would start a
// line selection; a flow's step number; and on the node's first line its chip, before any
// note chip, and the count of other diagrams on the line.
export function drawMark(row, mark) {
  for (const old of row.querySelectorAll(".map-stripe, .map-step, .map-chip, .map-chip-more")) {
    old.remove();
  }

  if (mark === null) {
    delete row.dataset.markKey;

    return;
  }

  row.dataset.markKey = mark.key;
  const number = row.querySelector(".n");
  const stripe = plainButton("map-stripe");
  stripe.tabIndex = -1;
  stripe.classList.toggle("outdated", mark.outdated);
  stripe.title = mark.outdated ? `${mark.label} (outdated)` : mark.label;
  stripe.setAttribute("aria-label", `Map: ${mark.label}`);
  number.before(stripe);
  if (mark.step !== null) number.before(el("span", "map-step", String(mark.step)));
  if (!mark.chip) return;

  const noteChip = row.querySelector(".note-chip, .note-chip-more");
  const chip = plainButton("map-chip", mark.chip.label);
  chip.tabIndex = -1;
  chip.title = mark.chip.label;
  row.insertBefore(chip, noteChip);
  const { others } = mark.chip;
  if (others.length === 0) return;

  const more = plainButton("map-chip-more", `+${others.length}`);
  more.tabIndex = -1;
  const diagrams = others.length === 1 ? "diagram" : "diagrams";
  more.setAttribute("aria-label", `${others.length} more ${diagrams} on this line`);
  row.insertBefore(more, noteChip);
}

// Draws `mark` (app.js, `noteMarkByLine`) on `row`, or nothing for null: the amber stripe
// along the gutter's right edge spanning the note's lines, its clickable chip on its first
// line, and a `+N` menu button when other notes overlap on that line.
export function drawNoteMark(row, mark) {
  for (const old of row.querySelectorAll(".note-stripe, .note-chip, .note-chip-more")) {
    old.remove();
  }

  if (mark === null) {
    delete row.dataset.noteKey;

    return;
  }

  row.dataset.noteKey = mark.key;
  const number = row.querySelector(".n");
  const stripe = plainButton("note-stripe");
  stripe.tabIndex = -1;
  stripe.classList.toggle("resolved", mark.resolved);
  stripe.title = mark.resolved ? `${mark.label} (resolved)` : mark.label;
  stripe.setAttribute("aria-label", `Note: ${mark.label}`);
  number.after(stripe);
  if (!mark.chip) return;

  const chip = plainButton("note-chip", mark.chip.label);
  chip.tabIndex = -1;
  chip.classList.toggle("resolved", mark.chip.resolved);
  chip.title = mark.chip.label;
  row.append(chip);
  const { others } = mark.chip;
  if (others.length === 0) return;

  const more = plainButton("note-chip-more", `+${others.length}`);
  more.tabIndex = -1;
  const noun = others.length === 1 ? "note" : "notes";
  more.setAttribute("aria-label", `${others.length} more ${noun} on this line`);
  row.append(more);
}
