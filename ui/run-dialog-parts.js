// What the parts of the run dialog (run-dialog.js) share: whether a thread ended or only reads,
// the steps of a run, and a labelled section.

import { el } from "./dom.js";
import { foldRun, isLive, stepKey } from "./run.js";
import { isStep } from "./status.js";

// Whether thread `record` (`store.thread`) was applied or discarded: it takes no more runs,
// so no follow-up and no review (src/run.rs, `Runner::follow_up`). Not while it is unknown.
export const ended = (record) =>
  Boolean(record) && record.state !== "open" && record.state !== "evicted";

// Whether the thread that starts at run `root` only reads: its header says so before its
// record (`store.thread`) is read.
export function readsOnly(root, record) {
  return Boolean(root.readOnly) || record?.mode === "read";
}

// The run's steps in order, each with its index among the run's items and its key: every
// item but the agent's messages and, while the run is live, an open request, which shows
// above the runs. Once the run is over a request left open is a step too, shown as closed.
export function stepsOf(view) {
  const live = isLive(view);
  return foldRun(view.entries)
    .items.map((item, index) => ({ item, index, key: stepKey(item, index) }))
    .filter(({ item }) => isStep(item, live));
}

export function section(label, ...content) {
  const part = el("section", "note-dialog-section");
  part.append(el("div", "note-dialog-label", label), ...content);
  return part;
}
