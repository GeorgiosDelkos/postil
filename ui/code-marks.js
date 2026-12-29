// The marks beside a line of the code: the map's stripe and chip, the notes', and the team's
// memories' icon, which the file's header has too.

import { el, plainButton } from "./dom.js";
import { uiIcon } from "./ui-icons.js";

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
  // A question, which changes nothing, is the outline alone (`.is-ask` in app.css).
  const isAsk = mark.note?.intent === "ask";
  chip.classList.toggle("is-ask", isAsk);
  if (isAsk) chip.setAttribute("aria-label", `Question. ${label}`);
  row.append(chip);
  if (others.length > 0) row.append(moreNode("note-chip-more", others.length, "note"));
}

// The icon of `mark` (memory-marks.js, `memoryMark`) as a button, with a count when it stands
// for several memories.
export function memoryButton(mark) {
  const { look, label, memories } = mark;
  const button = plainButton(`memory-mark ${look.tone}`);
  button.title = label;
  button.setAttribute("aria-label", `Team memory. ${label}`);
  button.append(uiIcon(look.icon));
  if (memories.length > 1) button.append(el("span", "", String(memories.length)));

  return button;
}

// The tick `{ lines, top, mark }` (memory-marks.js, `memoryTicks`) on the code's right edge. Out
// of the Tab order, as the marks on the lines are: the keyboard has the header's list.
export function memoryTick({ lines, top, mark }) {
  const numbers = lines.map((line) => line + 1).join(", ");
  const place = `${lines.length === 1 ? "Line" : "Lines"} ${numbers}`;
  const where = lines.length === 0 ? "Whole file" : place;
  const tick = markButton(`memory-tick ${mark.look.tone}`, "", `${where}\n${mark.label}`);
  tick.setAttribute("aria-label", `Team memory. ${where}. ${mark.label}`);
  if (lines.length > 0) tick.dataset.line = String(lines[0]);
  tick.style.top = `${top}px`;

  return tick;
}

// The tick `{ lines, top, notes }` on the code's right edge for the notes that start on `lines`,
// `notes` the mark of each (note-place.js, `noteMarks`). Out of the Tab order, as a memory's is:
// the keyboard has the cards.
export function noteTick({ lines, top, notes }) {
  const label = notes.map((mark) => mark.label).join("\n\n");
  const tick = markButton("note-rail-tick", "", label);
  tick.setAttribute("aria-label", `Note. ${label}`);
  tick.classList.toggle(
    "resolved",
    notes.every((mark) => mark.resolved),
  );
  tick.dataset.line = String(lines[0]);
  tick.style.top = `${top}px`;

  return tick;
}

// Draws `mark` (app.js, `memoryMarkByLine`) on `row`, or nothing for null: its icon right after
// the code, before any chip, and its tone, which tints the line.
export function drawMemoryMark(row, mark) {
  clear(row, ".memory-mark");
  if (mark === null) {
    delete row.dataset.memoryKey;
    delete row.dataset.memoryTone;

    return;
  }

  row.dataset.memoryKey = mark.key;
  row.dataset.memoryTone = mark.look.tone;
  const button = memoryButton(mark);
  button.tabIndex = -1;
  row.querySelector(".c").after(button);
}
