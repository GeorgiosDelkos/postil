// The run panel: the tray's Run tab (run-tab.js), the dialog a run's card opens (run-dialog.js),
// and the runs both draw (run-store.js). The tab lists the runs, one small card each, newest
// first; a card opens the run's dialog, which holds everything about it: its plan, its notes,
// every step, and the agent's reply (docs/design.md, "The Run tab"). ui/run.js has the rules.
//
// The page's notes read their runs through the same store (`byId`).

import { runDialog } from "./run-dialog.js";
import { MAX_LIVE, runStore } from "./run-store.js";
import { runTab } from "./run-tab.js";
import { foldRun, isLive, openPermission, permissionKey, permissionKeys } from "./run.js";

// `panelEl` is the Run tab's body, `headerEl` the tray header's run part, `tabEl` and `dotEl`
// the tab and its light, `detailEl` the `<dialog>` a card opens. `onChange(run, previous,
// { liveEnded })` is called after every fetch that changed the latest run, so the page can
// follow it (switch tabs, re-read files), `liveEnded` whether another live run ended in it
// (run-store.js); `onLoaded()` after an older run was read. `noteOf(id)` gives a note
// by id, or null once it is deleted; `openNote(id)` opens its detail; `openFile(path)` shows a
// file in the code pane; `reviewers()` names the settings' reviewers, in order, and
// `reviewerChoices()` gives them as slots with the enabled agents (run-dialog.js);
// `showChanges(from, to)` shows what runs `from` to `to` changed in the code pane;
// `openMemory(id)` opens a team memory's dialog; `changeMapState()` and `showChangeMap(from,
// to)` offer and show what they touched on the map (run-dialog.js).
export function runPanel({
  panelEl,
  headerEl,
  tabEl,
  dotEl,
  detailEl,
  onChange,
  onLoaded,
  onApplied,
  onError,
  noteOf,
  openNote,
  openFile,
  reviewers,
  reviewerChoices,
  showChanges,
  openMemory,
  changeMapState,
  showChangeMap,
  pipelines,
  activePermissionRunId = () => null,
}) {
  // `tab` is built below: the store draws only after a fetch, never while it is built.
  const renderListeners = new Set();
  const store = runStore({
    render: () => {
      tab.render();
      for (const listener of renderListeners) listener();
    },
    onChange,
    onLoaded,
    onApplied,
    onError,
  });
  const dialog = runDialog({
    store,
    detailEl,
    noteOf,
    openNote,
    openFile,
    reviewers,
    reviewerChoices,
    showChanges,
    openMemory,
    changeMapState,
    showChangeMap,
    onError,
  });
  const tab = runTab({ store, dialog, panelEl, headerEl, tabEl, dotEl, pipelines });

  // `a`, Shift-`a` and `r` answer the open permission request (`permissionKey`). Returns
  // whether the key was used.
  // When the active view focuses a specific run (`activePermissionRunId`), only that run may be
  // answered so hotkeys never silently approve a permission on a different background run.
  function keydown(event) {
    const key = permissionKey(event);
    if (!key) return false;

    const scopedId = activePermissionRunId();
    // `null` means the active view is scoped (e.g., Work view) with no live run selected;
    // never fall back to approving a background run. `undefined` means unscoped (Code Run tab).
    if (scopedId === null) return false;

    const candidates = scopedId
      ? store.liveRuns().filter((run) => run.id === scopedId)
      : store.liveRuns();
    for (const run of candidates) {
      const request = openPermission(foldRun(run.entries).items);
      if (!request) continue;

      const option = permissionKeys(request.options).get(key);
      if (option === undefined) return false;

      event.preventDefault();
      store.answer(run.id, request.request, option);

      return true;
    }

    return false;
  }

  return {
    sync: store.sync,
    stop: tab.stop,
    keydown,
    byId: store.byId,
    // A run the engineer chose to see: read again if the cache let it go.
    want: store.want,
    knownViews: store.knownViews,
    knownThreads: store.knownThreads,
    startReview: store.startReview,
    answerQuestion: store.answerQuestion,
    holdDraft: dialog.holdDraft,
    forget: store.forget,
    checkPullRequests: store.checkPullRequests,
    followPullRequests: store.followPullRequests,
    reload: store.reload,
    // Runs a delete of finished work removed: never asked for again (run-store.js, #341).
    deleted: store.deleted,
    markListStale: store.markListStale,
    run: store.run,
    liveRuns: store.liveRuns,
    // Whether the latest run, the one the header shows, is under way: Escape stops it.
    live: () => isLive(store.run()),
    // Whether this window runs as many as a repository may: a send would be refused.
    full: () => store.liveRuns().length >= MAX_LIVE,
    busyThread: dialog.busyThread,
    // Whether a run of the thread that starts at run `root` is under way, a memory draft
    // included, which the Run tab does not list.
    threadLive: store.threadLive,
    // How full the context window of the thread that starts at run `root` is, while its agent's
    // session is open (`GET api/run/contexts`).
    contextOf: store.contextOf,
    contextOfRun: store.contextOfRun,
    // A memory draft or an analysis run started, which no read of the latest run finds: followed
    // from now on, its thread busy.
    started: store.started,
    // Opens the dialog of run `id`'s thread, one of its steps, or a review finding.
    openRun: (id) => dialog.open({ kind: "run", id }),
    openStep: (id, key) => dialog.open({ kind: "step", id, key }),
    openFinding: (id, finding) => dialog.open({ kind: "finding", id, finding }),
    // Draws the open dialog again when what it shows changed: an analysis read since changes
    // its Change map.
    drawDialog: dialog.draw,
    // Draws the list of runs again, for lanes read since.
    drawTab: tab.render,
    // Stops a run by its id: the map's analysis run.
    stopRun: store.stop,
    // Read-only accessors, actions, and render subscription for the unified Work view.
    ids: store.ids,
    index: store.index,
    failure: store.failure,
    liveThread: store.liveThread,
    thread: store.thread,
    onlyHere: store.onlyHere,
    saidOnlyHere: store.saidOnlyHere,
    endingBody: store.endingBody,
    noteRefused: store.noteRefused,
    endThread: store.endThread,
    openPullRequest: store.openPullRequest,
    refreshThread: store.refreshThread,
    answer: store.answer,
    post: store.post,
    onRender: (listener) => {
      renderListeners.add(listener);
      return () => renderListeners.delete(listener);
    },
  };
}
