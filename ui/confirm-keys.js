// What each button that acts on its second click is armed by, and how soon that click may
// come (`actOnSecondClick`, dom.js): one entry for every such button of the page, so each
// names wholly what it acts on, and none is left to lose its arm to a redraw (issue #328).
//
// An `armKey` names the repository, the thing acted on and the question asked, or the state
// it is asked of: a redraw between the two clicks (a thread read again, a sync) draws the
// button armed only while all three hold. Another repository's thread of the same id, another
// thing, or a question that changed under the pointer is asked anew. `confirmAfter` is
// `CONFIRM_AFTER_MS` for what nothing brings back, so a double click only asks; Enter held
// down never answers (`actOnSecondClick`).

import { CONFIRM_AFTER_MS, forgetArmed } from "./dom.js";

// The repository the page has open: the one an `armKey` names unless it names another.
let openRepo = "";

// Says the page has the repository at `root` open. Another one forgets every button armed:
// none of its keys can name what the new one shows.
export function armIn(root) {
  const next = root ?? "";
  if (next === openRepo) return;
  openRepo = next;
  forgetArmed();
}

// The `armKey` of a button that does `act` to `thing` of the repository at `repo`, asking
// `ask`, or "" for a question that never changes.
export function armKey(act, thing, { repo = openRepo, ask = "" } = {}) {
  return `${act}:${repo}\n${thing}${ask ? `?${ask}` : ""}`;
}

// What may be undone: a second click may come as soon as it likes.
const undoable = (key) => ({ armKey: key, confirmAfter: 0 });
// What nothing brings back: a double click only asks.
const lasting = (key) => ({ armKey: key, confirmAfter: CONFIRM_AFTER_MS });

// The question a thread's Discard asks: drop the commit `tip` its branch is at, or, for a
// thread that only read, end it. A run that commits between the clicks asks anew.
const dropAsk = (tip, readOnly) => (readOnly ? "end, nothing changed" : `drop ${tip ?? ""}`);

export const confirmOf = {
  // The run dialog's Discard on the thread's branch line (run-dialog.js).
  runDiscard: (thread, { tip = null, readOnly = false } = {}) =>
    lasting(armKey("run-discard", thread, { ask: dropAsk(tip, readOnly) })),
  // The Work view's Discard, or Clean up for a thread that only read (runs-view.js).
  threadDiscard: (thread, { tip = null, readOnly = false } = {}) =>
    lasting(armKey("discard", thread, { ask: dropAsk(tip, readOnly) })),
  // Take the merge back: what was resolved is kept under a ref (runs-view.js).
  takeBack: (thread) => undoable(armKey("take-back", thread, { ask: "abort the merge" })),
  // A thread's Merge in the Work view (runs-view.js).
  threadMerge: (thread) => lasting(armKey("merge", thread)),
  // The Merge of a pull request's Merge stage, of the open repository or another
  // (hub-stages.js): a thread id is its repository's own.
  stageMerge: (repo, thread) => lasting(armKey("merge-stage", thread, { repo })),
  // Mark ready of a thread's pull request in the Work view and of a pull request's review
  // (runs-view.js, pr-review-panel.js). `markReadyPill` adds its question and its wait.
  threadMarkReady: (thread) => armKey("mark-ready", `thread:${thread}`),
  reviewMarkReady: (pipeline) => armKey("mark-ready", `review:${pipeline}`),
  // A plan's Discard at its gate, in the Work view, on the Hub's item or in the sheet that
  // answers another repository's (runs-view.js, hub-view.js, hub-answer.js).
  gateDiscard: (repo, pipeline) =>
    lasting(armKey("gate-discard", pipeline, { repo: repo ?? openRepo, ask: "discard the plan" })),
  // A work item's Delete in the Work view, with its logs (runs-view.js).
  workDelete: (id) => lasting(armKey("work-delete", id)),
  // A finished lane's delete on the Hub, with its logs (hub-view.js).
  laneClear: (id) => lasting(armKey("lane-clear", id)),
  // A row's delete in the rail (inbox.js).
  inboxDelete: (id) => lasting(armKey("inbox-delete", id)),
  // Clear of the rail's Done: what it clears is `count` items, and one more asks anew.
  inboxClearDone: (count) => lasting(armKey("inbox-clear", "done", { ask: `clear ${count}` })),
  // A note's delete on its card, in its dialog or in the Work view's notes (notes-tray.js,
  // note-dialog.js, notes-panel.js): each a place of its own.
  noteDelete: (place, note) => lasting(armKey(`note-delete-${place}`, note)),
  // A plan's Delete (plan-view.js).
  planDelete: (repo, plan) => lasting(armKey("plan-delete", plan, { repo: repo ?? openRepo })),
  // A trace's delete on the map (diagram-view.js).
  traceDelete: (flow) => lasting(armKey("trace-delete", flow)),
  // Stop following a repository (hub-sheets.js): following it again undoes it.
  repoUnfollow: (path) => undoable(armKey("repo-unfollow", path, { repo: path })),
};
