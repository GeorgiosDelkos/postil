// What the Hub's page keeps between two draws: what it read, what is chosen, and what was drawn.

import { HOME_VIEW_KEY, ONLY_MINE_KEY, RANGE_KEY } from "./hub-home.js";
import { readChoice } from "./storage.js";

export function hubState() {
  return {
    shown: false,
    // The issues agents are writing, by the id the server follows each with, and what was
    // said of the last one that failed, for the sheet to open with.
    writing: new Map(),
    unwritten: null,
    // A quiet reload after the Hub changed is under way, and another is owed after it.
    refreshing: false,
    refreshAgain: false,
    refreshTimer: null,
    lastBgRefreshMs: 0,
    lastHubText: null,
    lastAutopilotText: null,
    data: null,
    autopilot: null,
    autopilotBusy: false,
    rosterExpanded: false,
    recent: [],
    rangeId: readChoice(RANGE_KEY) ?? "1d",
    onlyMine: readChoice(ONLY_MINE_KEY) === "true",
    // How the home shows what is open: "timeline" or "board".
    homeView: readChoice(HOME_VIEW_KEY) === "board" ? "board" : "timeline",
    // What is on the timeline, in its order, kept up while the Hub is hidden too.
    lanes: [],
    // Canonical unified item ID (`issue:...`, `pr:...`, `plan:...`, `thread:...`, `open-notes`).
    selectedId: null,
    // GitHub item key (`repoPath::kind::number`) when a GitHub item is selected.
    selectedKey: null,
    // The item the lane, mode and gate below were chosen for.
    choicesFor: null,
    // Manual timeline stage override per unified item ID (`unifiedId -> stageId`).
    manualStageByItem: new Map(),
    // Sub-view overrides for `plan` ("gate"|"plan"), `review_ci` ("embedded"|"ci"), and `merge`.
    planSubModeByItem: new Map(),
    reviewSubModeByItem: new Map(),
    mergeSubModeByItem: new Map(),
    // Why the last merge asked from an item's Merge stage was refused, by item ID.
    mergeRefusedByItem: new Map(),
    // The records of threads of repositories not open that a Merge stage merges from, read
    // there while the merge is under way or once it failed (issue #311), by `elsewhereAt`.
    elsewhereThreads: new Map(),
    // Whether each issue had a pull request when last drawn (`prArrivals`).
    hadPrByItem: new Map(),
    // The thread whose commits wait to be pushed, of each item (`commitsSettled`).
    unpushedByItem: new Map(),
    // The item whose review was asked for and has not started yet.
    reviewStarting: null,
    pendingSelectIssue: null,
    pendingSelectPlan: null,
    pendingSelectWork: null,
    pinnedWorkKey: null,
    selectedSynthesizedPipeId: null,
    // The lane the item on screen was opened from, to come back to.
    openedLane: null,
    // The item whose buttons may be armed; undefined before the first draw.
    armedFor: undefined,
    chosenLane: null,
    baseLane: null,
    laneCustomized: false,
    baseLaneCustomized: false,
    laneEditSeq: 0,
    prMode: "review",
    prModeChosen: false,
    customStages: null,
    humanGate: true,
    stagePreview: null,
    stagePreviewKey: null,
    stagePreviewSeq: 0,
    stagePreviewError: null,
    evaluatingKey: null,
    // Item keys with an automatic `force: false` staleness check currently in flight.
    autoEvaluating: new Set(),
    launching: false,
    pollTimer: null,
    // Background loads failed in a row: the poll waits longer after each.
    pollFailures: 0,
    lastAutoSyncMs: 0,
    loadSeq: 0,
    // Bumped by a pause or resume: a load that started before it does not put the old state back.
    autopilotSeq: 0,
    // Pull requests marked ready here, by item key, until a snapshot reads them back ready.
    markedReady: new Map(),
    // Pipelines whose Plan Gate is being discarded ("repo\npipeline"): their button stays off
    // through a redraw.
    discarding: new Set(),
    dom: null,
    modelsSeq: 0,
    topBarDigest: null,
    headDigest: null,
    wbDigest: null,
    // What the last load could not read, by what it is ("hub", "autopilot", "projects"), each
    // with the reason: what is drawn of it is from an earlier read, and it is read again.
    failedReads: new Map(),
    // The loads in a row that could not read something: `pollFailures` counts the Hub's alone.
    failedLoads: 0,
    // What triage has open under its icons; the item's own words, until the engineer closes it.
    triagePeek: "about",
    // Pull requests whose long description the engineer unfolded, and the issues they opened on
    // a pull request's page ("repo\nnumber").
    briefUnfolded: new Set(),
    doneCount: 0,
    // The item whose stage was just picked: its embedded work opens at the stage's own view, not
    // at a run opened under it before.
    stagePickedFor: null,
    // The item on screen, its lane and the stage it shows, for the dock's main action
    // (`ownLane`, hub-home.js).
    shownStage: null,
    // Whether a pull request's page shows the fix that is not pushed in place of the
    // pipeline it stands for, where the engineer chose, by item: `{ pipelineId, shown }` of
    // the fix chosen of (`fixNoticeOf`).
    fixShownByItem: new Map(),
    noticeDigest: null,
    lastStageKey: null,
    // The minute the inspector's ages were drawn in: see `renderItem`, hub-item-page.js.
    inspMinute: null,
    liveRaf: null,
    timelineClock: null,
    // What GitHub's list held of the open page's item as last drawn, `{ id, item }`, told of once
    // the list holds it no more (`tellIfGone`).
    listedItem: null,
    // The item of the open page as last drawn, and the one kept so that its page stays, though
    // nothing lists it any more: the engineer was writing in it, and has not left it since
    // (`keptWhileWriting`, hub-view.js).
    drawnItem: null,
    keptItem: null,
    // The item the clock runs for, as last drawn, and the minute it was drawn in.
    clockItem: null,
    drawnMinute: null,
  };
}
