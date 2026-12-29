// What the parts of the run dialog (run-dialog.js) share: whether a thread ended or only reads,
// the steps of a run, and a labelled section.

import { el, plainButton } from "./dom.js";
import { foldRun } from "./run-fold.js";
import { isLive, stepKey } from "./run.js";
import { isListed, isStep } from "./status.js";

// Whether thread `record` (`store.thread`) was applied or discarded: it takes no more runs,
// so no follow-up and no review (src/run.rs, `Runner::follow_up`). Not while it is unknown.
export const ended = (record) =>
  Boolean(record) && record.state !== "open" && record.state !== "evicted";

// Whether the thread that starts at run `root` only reads: its header says so before its
// record (`store.thread`) is read.
export function readsOnly(root, record) {
  return Boolean(root.readOnly) || record?.mode === "read";
}

// What the Steps tab lists of the run, in order (`isListed`), each with its index among the run's
// items, its key, and its `number` among the run's steps, null for what is none: a thought, a
// question, a notice. Once the run is over a request left open is listed too, shown as closed.
export function listedOf(view) {
  const live = isLive(view);
  let steps = 0;

  return foldRun(view.entries)
    .items.map((item, index) => ({
      item,
      index,
      key: stepKey(item, index),
      number: isStep(item) ? (steps += 1) : null,
    }))
    .filter(({ item }) => isListed(item, live));
}

// How many of `listed` (`listedOf`) are steps.
export const stepCount = (listed) => listed.filter(({ number }) => number !== null).length;

export function section(label, ...content) {
  const part = el("section", "note-dialog-section");
  part.append(el("div", "note-dialog-label", label), ...content);
  return part;
}

// A line that says what went wrong, or what else there is to know.
export const notice = (text) => el("div", "run-notice", text);

// The runs from `first` to `last` of a thread, in words.
export const runSpan = (first, last) =>
  first.id === last.id ? first.id : `${first.id} to ${last.id}`;

// A card of `parts` that runs `open` on a click.
export function openingCard(className, parts, open) {
  const card = plainButton(className);
  card.append(...parts, el("span", "run-chevron", "›"));
  card.addEventListener("click", open);

  return card;
}

// The line over a part of run `id`: the way back to the run, which `back` opens, then `text` and
// `more`.
export function detailNav(id, back, text, ...more) {
  const button = plainButton("button", `‹ ${id}`);
  button.addEventListener("click", back);
  const nav = el("div", "run-detail-nav");
  nav.append(button, el("span", "", text), ...more);

  return nav;
}
