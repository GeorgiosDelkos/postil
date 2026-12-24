// What each button that acts on its second click is armed by, and how soon that click may
// come (`actOnSecondClick`, second-click.js): one entry for every such button of the page, so each
// names wholly what it acts on, and none is left to lose its arm to a redraw (issue #328).
//
// An `armKey` names the repository, the thing acted on and the question asked, or the state
// it is asked of: a redraw between the two clicks (a thread read again, a sync) draws the
// button armed only while all three hold. Another repository's thread of the same id, another
// thing, or a question that changed under the pointer is asked anew. `confirmAfter` is
// `CONFIRM_AFTER_MS` for what nothing brings back, so a double click only asks; Enter held
// down never answers (`actOnSecondClick`).

import { CONFIRM_AFTER_MS, forgetArmed } from "./second-click.js";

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

// What nothing brings back: a double click only asks. Every button here is such a one: none
// that acts on its second click does what a click of the page undoes.
const lasting = (key) => ({ armKey: key, confirmAfter: CONFIRM_AFTER_MS });

// The question a thread's Discard asks: drop the commit `tip` its branch is at, or, for a
// thread that only read, end it. A run that commits between the clicks asks anew.
const dropAsk = (tip, readOnly) => (readOnly ? "end, nothing changed" : `drop ${tip ?? ""}`);

// The question a Merge asks: merge the pull request at commit `head`. A push between the
// clicks asks anew, so a second click never merges commits the first did not see.
const mergeAsk = (head) => `merge ${head ?? ""}`;

export const confirmOf = {
  // The run dialog's Discard on the thread's branch line (run-dialog-actions.js).
  runDiscard: (thread, { tip = null, readOnly = false } = {}) =>
    lasting(armKey("run-discard", thread, { ask: dropAsk(tip, readOnly) })),
  // The Work view's Discard, or Clean up for a thread that only read (runs-view-thread.js).
  threadDiscard: (thread, { tip = null, readOnly = false } = {}) =>
    lasting(armKey("discard", thread, { ask: dropAsk(tip, readOnly) })),
  // Take the merge back (runs-view-thread.js): what was resolved is kept under a ref, but
  // nothing in the page puts it back, and the merge started again asks every conflict anew.
  takeBack: (thread) => lasting(armKey("take-back", thread, { ask: "abort the merge" })),
  // A thread's Merge in the Work view (runs-view-thread.js), of its pull request at `head`.
  threadMerge: (thread, { head = null } = {}) =>
    lasting(armKey("merge", thread, { ask: mergeAsk(head) })),
  // The Merge of a pull request's Merge stage, of the open repository or another
  // (hub-merge-stage.js), at `head`: a thread id is its repository's own.
  stageMerge: (repo, thread, { head = null } = {}) =>
    lasting(armKey("merge-stage", thread, { repo, ask: mergeAsk(head) })),
  // Mark ready of a thread's pull request in the Work view and of a pull request's review
  // (runs-view-thread.js, pr-review-panel.js). `markReadyPill` adds its question and its wait.
  threadMarkReady: (thread) => armKey("mark-ready", `thread:${thread}`),
  reviewMarkReady: (pipeline) => armKey("mark-ready", `review:${pipeline}`),
  // A plan's Discard at its gate, in the Work view, on the Hub's item or in the sheet that
  // answers another repository's (runs-view-gate.js, hub-launch.js, hub-answer-gate.js). The
  // plan is the one the planner's run `plan` wrote: another plan at the gate, asked for
  // meanwhile, asks anew.
  gateDiscard: (repo, pipeline, { plan = null } = {}) =>
    lasting(
      armKey("gate-discard", pipeline, {
        repo: repo ?? openRepo,
        ask: `discard the plan of ${plan ?? ""}`,
      }),
    ),
  // Stop of run `run` of another repository, on the Hub's item or in the sheet that answers
  // it (hub-stage-cards.js, hub-answer.js; issue #340), or of the open one (`repo` null) in the
  // Work view (runs-view.js; issue #364): a run's id is its repository's own.
  runStop: (repo, run) => lasting(armKey("run-stop", run, { repo: repo ?? openRepo })),
  // Stop of the open project's run `run` in its dialog, the Run tab's header (and Escape,
  // which presses it) and the map's strip: every Stop asks once more (run-dialog.js,
  // run-tab.js, diagram-run.js; issue #364). Force stop, offered only after a confirmed
  // Stop, does not.
  runDialogStop: (run) => lasting(armKey("run-dialog-stop", run)),
  runTabStop: (run) => lasting(armKey("run-tab-stop", run)),
  mapRunStop: (run) => lasting(armKey("map-run-stop", run)),
  // Stop of the run of a Hub plan, of the repository at `repo` (plan-dock.js; issue #364).
  planStop: (repo, plan) => lasting(armKey("plan-stop", plan, { repo: repo ?? openRepo })),
  // A work item's Delete in the Work view, with its logs (runs-view.js).
  workDelete: (id) => lasting(armKey("work-delete", id)),
  // A finished lane's delete on the Hub, with its logs (hub-home.js).
  laneClear: (id) => lasting(armKey("lane-clear", id)),
  // A row's delete in the rail (inbox.js).
  inboxDelete: (id) => lasting(armKey("inbox-delete", id)),
  // Clear of the rail's Done: what it clears is `count` items, of which those shown have the
  // ids `ids`. One more, or another of as many, asks anew.
  inboxClearDone: (count, ids = []) =>
    lasting(armKey("inbox-clear", "done", { ask: `clear ${count}: ${[...ids].sort().join(" ")}` })),
  // A note's delete on its card, in its dialog or in the Work view's notes (note-cards.js,
  // note-dialog.js, notes-panel.js): each a place of its own. `work` names what goes with it
  // (run.js, `workDeletedWith`): once that changes, it asks anew.
  noteDelete: (place, note, work = "") =>
    lasting(armKey(`note-delete-${place}`, note, { ask: work })),
  // A plan's Delete (plan-dock.js).
  planDelete: (repo, plan) => lasting(armKey("plan-delete", plan, { repo: repo ?? openRepo })),
  // A trace's delete on the map (diagram-flows.js).
  traceDelete: (flow) => lasting(armKey("trace-delete", flow)),
  // Stop following a repository (hub-sheets.js): following it again does not bring back
  // its activity, which the Hub drops with it.
  repoUnfollow: (path) => lasting(armKey("repo-unfollow", path, { repo: path })),
};
