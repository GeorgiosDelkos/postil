// The Hub, the app's first view: the timeline of everything open (line-view.js), and, once one
// item is picked, that item alone: its stages in a row (spine-view.js) and under them what the
// stage shown needs, drawn here or by the Work and Plan views mounted in it. The dock at the
// bottom holds the actions of what is on screen, the main one at its right end.

import { answerSheet } from "./hub-answer.js";
import { openCloseIssueModal } from "./hub-dialogs.js";
import { openNewSheet } from "./new-sheet.js";
import { hero, holdButton, iconButton, peekRow, pill } from "./cockpit-parts.js";
import { blockerOf } from "./blocked.js";
import { buildUnifiedHubModel, openProjectOffHub, staleText, unifiedItemId } from "./hub-model.js";
import {
  autopilotDockLabel,
  autopilotWaiting,
  fillAutopilot,
  fillEvents,
  fillRepos,
} from "./hub-sheets.js";
import {
  availableEmbeddedKeyForStage,
  buildMergeChecklistStage,
  buildPlanBridgeStage,
  buildRunsElsewhereCard,
  stopElsewhereActs,
  buildPrReadiness,
  buildReviewStage,
  buildStageFallbackCard,
  buildEndedBeforeCard,
  buildEndedElsewhereCard,
  buildWaitsElsewhereCard,
  endedBeforeElsewhere,
  endedElsewhere,
  elsewhereMergeId,
  fixNoticeOf,
  hasDualPlanModes,
  itemHasPr,
  lastRunSummary,
  planGateOf,
  prArrivals,
  resolveEmbeddedTarget,
  reviewEmbedsBuild,
  reviewStageOf,
  reviewStandingOf,
  reviewSubModeFor,
} from "./hub-stages.js";
import { fillInlineMarkdown, fillMarkdown } from "./markdown-view.js";
import { el, keepFocus, webUrl } from "./dom.js";
import { actOnSecondClick, forgetArmed } from "./second-click.js";
import { agentLogoIcon, uiIcon } from "./ui-icons.js";
import { confirmOf } from "./confirm-keys.js";
import {
  filesLabel,
  LANES,
  PRIORITY_META,
  checksRanOn,
  conflictRequest,
  duplicateNote,
  editCustomStage,
  formatAge,
  initialLaneState,
  isConflictingPr,
  issueHasOpenPr,
  issueHasReadyPr,
  issueLinkedPrNumbers,
  itemKey,
  keepMarkedReady,
  laneLabel,
  laneSummary,
  openPrInfo,
  prQuickFixAction,
  reEvaluatedLaneState,
  repoRoute,
  resetCustomLane,
  reviewAuthorNote,
  selectLaneOption,
  switchPrMode,
  syncRecommendedLane,
} from "./hub.js";
import { canRetryPipeline, isPipelineActive, prNumberOf } from "./runs-overview.js";
import {
  effortSelect,
  modelReports,
  modelSelect,
  picker,
  selectBox,
  toggleSwitch,
} from "./settings-controls.js";
import { effortAsk, settleEfforts, stageWord } from "./effort.js";
import { laneOf, laneTag, lanesOf, nextLabel, nextLanes, plainTitle } from "./line-model.js";
import { byRepository } from "./line-groups.js";
import { lineView } from "./line-view.js";
import { sheet } from "./sheet.js";
import { spineView } from "./spine-view.js";
import {
  buildItemTimeline,
  issueStageOfPipeline,
  resolveInspectedStage,
  summarizePostFixReview,
  isItemLaneDiscarded,
} from "./timeline-model.js";

const POLL_SYNC_MS = 1000;
// How often the Hub looks again while only Autopilot launches wait to start.
const POLL_DEFERRED_MS = 10_000;
// How long Review stays "Starting…" after its request returned, for the review to show as
// running: after that it can be asked for again.
const REVIEW_START_WAIT_MS = 8000;
const LANE_SAYS = {
  issue: {
    easy: "One agent",
    middle: "One builds, one reviews",
    hard: "Plan first, two reviews",
    custom: "Your own team",
  },
  pullRequest: {
    easy: "One reviewer",
    middle: "A second opinion",
    hard: "Two audits and a judge",
    custom: "Your own team",
  },
};
const PIPE_TONE = { completed: "done", failed: "fail", needsDecision: "you" };
const RANGE_KEY = "postil.lineRange";
const ONLY_MINE_KEY = "postil.lineOnlyMine";

function readChoice(key) {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function saveChoice(key, value) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // A choice not kept is asked for again; nothing else depends on it.
  }
}

// Runs `change`, which redraws the page, easing from what was on screen to what comes.
function eased(change) {
  const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (still || !document.startViewTransition) {
    change();

    return;
  }

  // A newer one takes over from one under way, whose promises then reject.
  const transition = document.startViewTransition(change);
  for (const step of [transition.ready, transition.finished]) step.catch(() => {});
}

function hubItemToUnifiedId(item) {
  if (!item) return null;
  return unifiedItemId(item.kind === "pullRequest" ? "pr" : "issue", item.repoPath, item.number);
}

// Whether `lane`, run with `stages` (falling back to `baseLane` while custom stages load), has a
// Plan Judge stage, which the Plan Gate follows.
function hasPlanJudge(lane, stages, baseLane = null) {
  if (lane === "hard") return true;
  if (lane !== "custom") return false;
  if (stages) return stages.some((s) => s.kind === "planJudge");

  return baseLane === "hard";
}

function sentenceCase(text) {
  return text ? text[0].toUpperCase() + text.slice(1) : "";
}

export function hubView({
  hubEl,
  issueDialogEl,
  reposDialogEl,
  autopilotDialogEl,
  eventsDialogEl,
  // The sheet that answers over the Hub what waits in another repository (issue #302).
  answerDialogEl = null,
  // Where the top bar keeps the bell.
  activityEl,
  openMenu,
  openPalette,
  // Brings the Hub in view.
  showSelf,
  clearDone = null,
  getSettingsView,
  setAutopilotEnabled,
  openSettings,
  openRepo,
  openPipeline,
  chooseFolderForHub,
  launchLane,
  // `startInRepo(repoPath, route, body)`: work on a pipeline of another repository in its
  // runner, the open project left as it is (issue #301), such as a retry.
  startInRepo = null,
  onPlanIssue,
  findPlanForIssue,
  getActiveRepoPath = () => null,
  // The open project, as `api/repo` gives it, or null with none open.
  getActiveRepo = () => null,
  getPipelines = () => [],
  // Why the open project's pipelines could not be read again, or null.
  getPipelinesFailure = () => null,
  getThreads = () => ({}),
  getRuns = () => [],
  getRunIndex = () => [],
  // Reads run `id` in full, so that it is among `getRuns()` once it is there.
  requestRun = null,
  getPlans = () => [],
  getDraftPlanIds = () => [],
  getNotes = () => [],
  requestThread = null,
  getRunsMain = () => null,
  getPlanView = () => null,
  onOpenPlanSession = null,
  onCreatePlan = null,
  onBadgeChange,
  // The Hub (`{ repos, items }`) as each read of it, or a change made here, draws it.
  onItems = null,
  // What waits may have changed while the Hub is hidden: `nextKey` and `nextButton` say it.
  onHiddenChange = null,
  onNotice,
  onError,
}) {
  const ui = {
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
    // The item whose review was asked for and has not started yet.
    reviewStarting: null,
    pendingSelectIssue: null,
    pendingSelectPlan: null,
    pendingSelectWork: null,
    pinnedWorkKey: null,
    selectedSynthesizedPipeId: null,
    chosenLane: null,
    baseLane: null,
    laneCustomized: false,
    baseLaneCustomized: false,
    laneEditSeq: 0,
    prMode: "review",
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
    doneCount: 0,
    embeddedSelectionKey: null,
    // The item whose stage was just picked: its embedded work opens at the stage's own view, not
    // at a run opened under it before.
    stagePickedFor: null,
    // The item on screen, its lane and the stage it shows, for the dock's main action (`ownLane`).
    shownStage: null,
    // Whether a pull request's page shows the fix that is not pushed in place of the
    // pipeline it stands for, where the engineer chose, by item: `{ pipelineId, shown }` of
    // the fix chosen of (`fixNoticeOf`).
    fixShownByItem: new Map(),
    noticeDigest: null,
    lastStageKey: null,
    // The minute the inspector's ages were drawn in: see `render`.
    inspMinute: null,
    liveRaf: null,
    timelineClock: null,
    // The item the clock runs for, as last drawn, and the minute it was drawn in.
    clockItem: null,
    drawnMinute: null,
  };

  const models = modelReports({
    onChange: () => {
      ui.modelsSeq += 1;
      if (ui.customStages) ui.customStages = settleEfforts(ui.customStages, models.models);
      if (ui.shown) render();
    },
    onError: () => {},
  });

  // Opens active pipeline `pipe` of `item`: at its Plan Gate, or at the run under way.
  function goToActive(item, pipe) {
    const runId = pipe.status === "awaitingGate" ? null : (pipe.activeRunId ?? pipe.id);
    goToPipeline(item.repoPath, pipe.id, runId);
  }

  function goToPipeline(repoPath, pipelineId, runId) {
    if (!openPipeline) return;
    void Promise.resolve(openPipeline({ repoPath, pipelineId, runId })).catch((error) =>
      onError(String(error?.message ?? error)),
    );
  }

  // Answers in place what waits in another repository (issue #302): a sheet over the Hub,
  // whose answer goes to the runner that holds the run. Closed, it gives the focus back to
  // the button that opened it, or to the item's main button drawn again in its place.
  const answers = answerDialogEl
    ? answerSheet({
        dialogEl: answerDialogEl,
        onSwitch: goToPipeline,
        onAnswered: (text) => {
          onNotice?.(text);
          refreshInBackground();
        },
        onError: (text) => onError(text),
        focusBack: () => hubEl.querySelector(".hub-stage-workbench > .dock .dock-main")?.focus(),
      })
    : null;
  const answerElsewhere = (what) =>
    answers ? (event) => void answers.open(what, event?.currentTarget ?? null) : null;

  // Retries a failed or stopped pipeline of another repository in its runner (issue #301).
  async function retryElsewhere(item, pipe) {
    try {
      await startInRepo(item.repoPath, "api/lane/retry", { pipeline: pipe.id });
    } catch (error) {
      onError(String(error?.message ?? error));
    }
  }

  // Stops run `runId` of another repository's pipeline in its runner, the open project left
  // as it is (issue #340); the Hub reads itself again once it has.
  async function stopElsewhere(item, runId) {
    try {
      await fetchText(repoRoute("api/run/cancel", item.repoPath), {
        method: "POST",
        body: JSON.stringify({ run: runId }),
      });
      onNotice?.(`Stopping ${runId} in ${item.repoName}`);
      refreshInBackground();
    } catch (error) {
      onError(String(error?.message ?? error));
    }
  }

  // An item's text for the draw's digest, kept per item object: a keystroke in the search
  // box draws the same objects again, and would otherwise serialize every body and check.
  const itemDigests = new WeakMap();
  function itemDigest(item) {
    let digest = itemDigests.get(item);
    if (digest === undefined) {
      digest = JSON.stringify(item);
      itemDigests.set(item, digest);
    }
    return digest;
  }

  async function fetchText(route, init) {
    const response = await fetch(route, init);
    const text = await response.text();
    if (!response.ok) throw new Error(text);

    return text;
  }

  async function fetchJson(route, init) {
    return JSON.parse(await fetchText(route, init));
  }

  const BG_REFRESH_COOLDOWN_MS = 750;

  // How often, and for how long at most, the record of a thread of a repository not open is
  // read while the merge asked from its Merge stage is under way.
  const ELSEWHERE_POLL_MS = 400;
  const ELSEWHERE_FOLLOW_MS = 120_000;

  async function load({ sync = false, background = false } = {}) {
    const seq = ++ui.loadSeq;
    const autopilotSeq = ui.autopilotSeq;

    // Kept only if this load ends as the latest: one a newer load or a change replaced says
    // nothing of what is drawn. A read that failed answers null.
    const failed = new Map(ui.failedReads);
    const tryRead = async (what, reading) => {
      try {
        const answer = await reading;
        failed.delete(what);

        return answer;
      } catch (error) {
        failed.set(what, String(error?.message ?? error));

        return null;
      }
    };
    if (sync) ui.lastAutoSyncMs = Date.now();
    try {
      const hubPromise = tryRead(
        "hub",
        fetchText(sync ? "api/hub/sync" : "api/hub", sync ? { method: "POST" } : undefined),
      );
      // Null for the projects read before, taken once this load ends: a change made meanwhile
      // may have dropped one, which a copy taken now would bring back.
      const recentPromise =
        background && ui.recent.length > 0 && !failed.has("projects")
          ? null
          : tryRead("projects", fetchJson("api/recent"));
      const autopilotPromise = tryRead("autopilot", fetchText("api/autopilot"));
      const [hubText, recent, autopilotText] = await Promise.all([
        hubPromise,
        recentPromise,
        autopilotPromise,
      ]);
      if (hubText === null) throw new Error(failed.get("hub"));
      if (seq !== ui.loadSeq) return;

      ui.pollFailures = 0;
      const hubUnchanged =
        background && ui.data !== null && hubText === ui.lastHubText && ui.markedReady.size === 0;
      const autopilotUnchanged =
        background &&
        ui.autopilot !== null &&
        (autopilotText === null || autopilotText === ui.lastAutopilotText);
      if (hubUnchanged && autopilotUnchanged) {
        const drawn = JSON.stringify([...ui.failedReads]);
        setFailedReads(failed, autopilotSeq);
        ui.recent = recent ?? ui.recent;
        onBadgeChange?.(ui.data?.items?.length ?? 0);
        syncPoll();
        if (JSON.stringify([...ui.failedReads]) !== drawn) render();

        return;
      }

      const hub = JSON.parse(hubText);
      // The Hub follows the projects: with other repositories on it, the projects kept from an
      // earlier read are old, and would offer one just removed.
      const paths = (repos) => JSON.stringify((repos ?? []).map((repo) => repo.path));
      let projects = recent ?? ui.recent;
      if (!recent && ui.data && paths(hub.repos) !== paths(ui.data.repos)) {
        projects = (await tryRead("projects", fetchJson("api/recent"))) ?? ui.recent;
        if (seq !== ui.loadSeq) return;
      }

      setHub(hub, hubText);
      setFailedReads(failed, autopilotSeq);
      flushPendingSelections();
      ui.recent = projects;
      // The text is kept only with the state it was parsed into: kept for a state a pause or
      // resume made older, the same text read again would pass for what is drawn.
      if (autopilotText !== null && autopilotSeq === ui.autopilotSeq) {
        ui.lastAutopilotText = autopilotText;
        ui.autopilot = JSON.parse(autopilotText);
      }

      const latestRepoSync = (hub.repos ?? []).reduce(
        (max, r) => Math.max(max, r.lastSynced ? r.lastSynced * 1000 : 0),
        0,
      );
      if (latestRepoSync > ui.lastAutoSyncMs) {
        ui.lastAutoSyncMs = latestRepoSync;
      } else if (ui.lastAutoSyncMs === 0) {
        ui.lastAutoSyncMs = Date.now();
      }

      syncPoll();
      render();
    } catch (error) {
      // A sync the engineer asked for says why it failed, even once newer state is drawn.
      if (!background) onError(String(error.message ?? error));
      // A newer load replaced this one: its own end schedules the next poll.
      if (seq !== ui.loadSeq) return;

      // Polling goes on while the last state read says there is something to wait for, less
      // often each time it fails, or one failure would leave "Syncing…" up for good.
      ui.pollFailures += 1;
      failed.set("hub", String(error?.message ?? error));
      setFailedReads(failed, autopilotSeq);
      syncPoll();
      render();
    }
  }

  // Takes over what a load could not read, `failed`. After a pause or resume made since
  // `autopilotSeq`, what the load found of Autopilot is old, and what is known of it stands.
  function setFailedReads(failed, autopilotSeq) {
    if (autopilotSeq !== ui.autopilotSeq) {
      const known = ui.failedReads.get("autopilot");
      if (known === undefined) failed.delete("autopilot");
      else failed.set("autopilot", known);
    }

    ui.failedReads = failed;
    ui.failedLoads = failed.size > 0 ? ui.failedLoads + 1 : 0;
  }

  /**
   * Reloads the Hub quietly after it changed (`changed`): throttled to at most once per
   * `BG_REFRESH_COOLDOWN_MS` with a single trailing reload, so the repositories of one Sync
   * all, each ending with a change of its own, do not reload the Hub one after another. While
   * it is hidden too: the dock of Code and Map says what waits, and the bell what happened.
   */
  function refreshInBackground() {
    if (ui.refreshing) {
      ui.refreshAgain = true;

      return;
    }

    const elapsedMs = Date.now() - ui.lastBgRefreshMs;
    if (elapsedMs < BG_REFRESH_COOLDOWN_MS) {
      if (!ui.refreshTimer) {
        ui.refreshTimer = setTimeout(() => {
          ui.refreshTimer = null;
          void runBackgroundRefresh();
        }, BG_REFRESH_COOLDOWN_MS - elapsedMs);
      }

      return;
    }

    void runBackgroundRefresh();
  }

  async function runBackgroundRefresh() {
    if (ui.refreshing) return;

    ui.refreshing = true;
    ui.refreshAgain = false;
    ui.lastBgRefreshMs = Date.now();
    try {
      await load({ background: true });
    } finally {
      ui.refreshing = false;
      if (ui.refreshAgain) {
        ui.refreshAgain = false;
        refreshInBackground();
      }
    }
  }

  // Puts `hub`, a reply of the server's, on screen, with each pull request marked ready here
  // still drawn ready until a snapshot reads it back (`keepMarkedReady`). `text` is the reply
  // it was parsed from, when a load read it: a background load that reads the same text again
  // draws nothing. A reply to a change has none, so the next load is drawn whatever it reads.
  // `read` is false for the Hub on screen changed here, which is as old as it was.
  function setHub(hub, text = null, { read = true } = {}) {
    ui.lastHubText = text;
    if (read) ui.failedReads.delete("hub");

    // Pipelines that begin not to be saved are said once in whichever view is open; the Hub's
    // banner says so until they are.
    const told = ui.data?.pipelinesNotSaved ?? [];
    const unsaved = (hub?.pipelinesNotSaved ?? []).filter((why) => !told.includes(why));
    if (unsaved.length) onError(unsaved.join(" "));

    ui.data = keepMarkedReady(hub, ui.markedReady);
    onItems?.(ui.data);
    onBadgeChange?.(ui.data?.items?.length ?? 0);
    drawBell((ui.data?.events ?? []).filter((event) => !event.read).length);

    // What waits under an open answer sheet may have been answered elsewhere meanwhile.
    answers?.sync(ui.data?.items ?? []);
  }

  async function markEventsRead(id = null) {
    try {
      const updated = await fetchJson("api/hub/events/read", {
        method: "POST",
        body: JSON.stringify({ id }),
      });

      // Newer than any load under way: one landing after would put the old state back. That
      // load's end would have polled again, so this does.
      ++ui.loadSeq;
      setHub(updated);
      syncPoll();
      render();
    } catch (error) {
      onError(String(error?.message ?? error));
    }
  }

  // Background sync is owned by the Rust Hub scheduler; keep a throttled focus refresh so
  // returning to the window shows updates without spamming requests on quick app switches.
  const FOCUS_REFRESH_COOLDOWN_MS = 30_000;
  function maybeRefreshOnFocus() {
    if (!ui.shown || document.hidden || ui.refreshing) return;
    if (Date.now() - ui.lastBgRefreshMs < FOCUS_REFRESH_COOLDOWN_MS) return;
    refreshInBackground();
  }

  document.addEventListener("visibilitychange", maybeRefreshOnFocus);
  window.addEventListener("focus", maybeRefreshOnFocus);

  function syncPoll() {
    clearTimeout(ui.pollTimer);

    // A pipeline this app runs tells of its every change (`hubChanged`); one another Postil
    // runs tells this one nothing, so the Hub is read again for it.
    const runsElsewhere = Boolean(ui.data?.items?.some((item) => item.pipeline?.runsElsewhere));
    const aiEvaluating = Boolean(ui.data?.items?.some((item) => item.aiEvaluating));
    const scanning = Boolean(ui.data?.ghScanning);

    // Launches Autopilot put off (no free slot, or a quota window) start on the server's own
    // clock: a slow poll shows them start.
    // Not while the window is hidden: coming back to it loads anyway.
    const deferred =
      !document.hidden &&
      ui.autopilot?.enabled &&
      !ui.autopilot.paused &&
      ui.autopilot.pendingCount > 0;
    // Hidden, only the search for `gh` is waited for: nothing tells of its end, and a sync's end
    // is told (`changed`).
    const waits = ui.data?.syncing || runsElsewhere || aiEvaluating || deferred;
    const delays = [];
    const later = (base, failures) => Math.min(base * 2 ** Math.min(failures, 5), 15000);
    if (scanning || (ui.shown && waits)) {
      const base = scanning
        ? 400
        : ui.data?.syncing
          ? POLL_SYNC_MS
          : runsElsewhere || aiEvaluating
            ? 1500
            : POLL_DEFERRED_MS;
      delays.push(later(base, ui.pollFailures));
    }

    // What could not be read is read again, hidden too: the bell and the dock say what it holds.
    if (ui.failedReads.size > 0) delays.push(later(POLL_SYNC_MS, ui.failedLoads - 1));

    if (delays.length > 0) {
      ui.pollTimer = setTimeout(
        () => {
          void load({ background: true });
        },
        Math.min(...delays),
      );
    }
  }

  function findPrItem(repoPath, number) {
    if (!repoPath || !number) return null;

    const norm = (p) => (p ? p.replace(/^\/private(?=\/)/, "") : "");
    const target = norm(repoPath);

    return (
      (ui.data?.items ?? []).find(
        (it) => it.kind === "pullRequest" && norm(it.repoPath) === target && it.number === number,
      ) ?? null
    );
  }

  // What the Review stage says of the open draft pull request `number` of `repoPath`, and the
  // way to mark it ready, for the dock of its read-only review (runs-view.js): `{ standing,
  // next, checksRan, markReady(button) }`, or null when it is no open draft. The stage is read
  // from the item on screen when that is the pull request or links it, as its Checks side reads
  // it; else from the pull request's own item. The model is built only for an open draft: the
  // Runs view asks on each of its redraws.
  function draftReviewStep(repoPath, number) {
    const prHub = findPrItem(repoPath, number);
    if (!prHub?.isDraft) return null;

    const model = buildModel();
    const selected = activeUnifiedItem(model);
    const ownId = hubItemToUnifiedId(prHub);
    const linkedPr = selected?.kind === "issue" ? selected.linkedPrItem : null;
    const linked = linkedPr?.number === number && linkedPr.repoPath === prHub.repoPath;
    const item = selected?.id === ownId || linked ? selected : model.byId.get(ownId);
    const stage = reviewStageOf(item);
    if (stage?.prState && stage.prState !== "open") return null;

    return {
      standing: stage?.review ?? reviewStandingOf(null),
      next: stage?.next ?? null,
      checksRan: checksRanOn(prHub),
      markReady: (button) => markHubPrReady(prHub, button),
    };
  }

  /** Discards a pipeline's Plan Gate. Resolves to whether it was discarded. */
  async function discardGate(item, pipe) {
    try {
      const updatedHub = await fetchJson("api/lane/gate/discard", {
        method: "POST",
        body: JSON.stringify({ repo: item.repoPath, pipeline: pipe.id }),
      });
      ++ui.loadSeq;
      setHub(updatedHub);
      syncPoll();
      render();

      return true;
    } catch (error) {
      onError(String(error?.message ?? error));
      return false;
    }
  }

  /**
   * Adds, removes or selects repositories. A load started meanwhile wins the data, as it is
   * newer; an error is reported all the same, as nothing else will. A load this change made
   * older draws nothing and schedules no poll, so this change does, failed or not. Resolves to
   * the Hub the server replied with, or null when the change failed.
   */
  async function mutateRepo(payload) {
    const seq = ++ui.loadSeq;
    try {
      const next = await fetchJson("api/hub/repos", {
        method: "POST",
        body: JSON.stringify(payload),
      });
      // Off the Hub, it is no project either: the sheet must not offer it as one.
      if (payload.action === "remove") {
        ui.recent = ui.recent.filter((project) => project.path !== payload.path);
      }

      if (seq === ui.loadSeq) {
        setHub(next);
        syncPoll();
        render();
      }
      return next;
    } catch (error) {
      onError(String(error.message ?? error));
      if (seq === ui.loadSeq) syncPoll();
      return null;
    }
  }

  /**
   * Opens the item `ev` is about, selecting its repository first when it is not (the Hub sends
   * only selected repositories' items), and marks the event read. An item gone since (closed,
   * merged) is said so, and its event is read all the same: nothing more is to come of it.
   */
  async function openEvent(ev) {
    if (await openItemOf(ev)) void markEventsRead(ev.id);
  }

  /**
   * Opens the issue or pull request `about` names by its repository, kind and number (an
   * event, or an entry of what Autopilot did), as `openEvent` says. Returns whether there is
   * nothing more to try: false only when its repository could not be selected.
   */
  async function openItemOf(about) {
    const find = (hub) =>
      (hub?.items ?? []).find(
        (it) =>
          it.repoPath === about.repoPath && it.kind === about.kind && it.number === about.number,
      );
    let match = find(ui.data);
    const repo = (ui.data?.repos ?? []).find((r) => r.path === about.repoPath);
    if (!match && repo && !repo.selected) {
      // The reply, not `ui.data`: a load started meanwhile may hold the data, from before.
      const next = await mutateRepo({ action: "select", path: repo.path, selected: true });
      if (!next) return false;
      match = find(next);
    }

    if (!match) {
      onError(`#${about.number} is no longer in ${about.repoName}'s list.`);

      return true;
    }

    revealItem(match);

    return true;
  }

  function gatherRunsForModel() {
    const known = getRuns?.() ?? [];
    const idx = getRunIndex?.() ?? [];
    if (idx.length === 0) return known;

    const seen = new Set(known.map((r) => r?.id).filter(Boolean));
    const merged = [...known];
    for (const entry of idx) {
      if (entry?.id && !seen.has(entry.id)) merged.push(entry);
    }

    return merged;
  }

  function collectPinnedWorkKeys(threads) {
    // A finished plan with unsaved text stays: the text holds Quit, and is cleared on its page.
    const pinned = new Set(getDraftPlanIds().map((id) => `plan:${id}`));
    const runsMain = getRunsMain?.();
    if (runsMain?.hasDraft?.()) {
      const holder = runsMain.draftHolderInfo?.();
      if (holder?.key) pinned.add(holder.key);
    }

    if (ui.pinnedWorkKey) pinned.add(ui.pinnedWorkKey);
    // Keep the currently selected synthesized pipeline across transient `forgetThreads()`
    // re-fetches so background thread reloads never unmount an active follow-up box mid-edit.
    if (ui.selectedSynthesizedPipeId && threads?.[ui.selectedSynthesizedPipeId] === undefined) {
      pinned.add(`pipeline:${ui.selectedSynthesizedPipeId}`);
    }

    return pinned;
  }

  // `opened` are work keys whose items are in the model though they are finished.
  function buildModel(nowMs = Date.now(), opened = []) {
    const threads = getThreads?.() ?? {};
    return buildUnifiedHubModel({
      hubView: ui.data,
      activeRepoPath: getActiveRepoPath?.() ?? null,
      pipelines: getPipelines?.() ?? [],
      threads,
      runs: gatherRunsForModel(),
      plans: getPlans?.() ?? [],
      notes: getNotes?.() ?? [],
      pinnedWorkKeys: [...collectPinnedWorkKeys(threads), ...opened],
      nowMs,
    });
  }

  function activeUnifiedItem(model) {
    if (!model || model.flatItems.length === 0) return null;
    if (!ui.selectedId) return null;

    if (model.flatItems.some((it) => it.id === ui.selectedId)) {
      return model.byId.get(ui.selectedId) ?? null;
    }

    // A local thread whose pull request the Hub has read since is that pull request's item now,
    // and a plan just published its issue's (`buildUnifiedHubModel`): its page stays open.
    return (
      model.flatItems.find(
        (it) =>
          (it.thread?.id && unifiedItemId("thread", it.thread.id) === ui.selectedId) ||
          (it.plan?.id && unifiedItemId("plan", it.plan.id) === ui.selectedId),
      ) ?? null
    );
  }

  function getLocalPipelineIds() {
    return new Set((getPipelines?.() ?? []).map((p) => p?.id).filter(Boolean));
  }

  function requestThreadsForItem(item, localPipelineIds = null) {
    if (!item || !item.isActiveRepo || !requestThread) return;

    const ids = localPipelineIds ?? getLocalPipelineIds();
    if (item.pipeline?.id && !item.pipeline.runsElsewhere && ids.has(item.pipeline.id)) {
      requestThread(item.pipeline.id);
    }

    if (
      item.prReviewPipeline?.id &&
      !item.prReviewPipeline.runsElsewhere &&
      ids.has(item.prReviewPipeline.id)
    ) {
      requestThread(item.prReviewPipeline.id);
    }

    if (item.threadId) requestThread(item.threadId);
    // A review known only by its runs' summaries says nothing of what it found: its runs are
    // read, and until then it does not count as done (timeline-model.js, `reviewStanding`).
    for (const review of [item.postFixReview, item.prPostFixReview]) {
      for (const stage of review?.stages ?? []) {
        if (stage?.id && !Array.isArray(stage.entries)) requestRun?.(stage.id);
      }
    }
  }

  function pruneItemMaps(model) {
    if (!ui.data || !model?.byId) return;
    for (const map of [
      ui.manualStageByItem,
      ui.planSubModeByItem,
      ui.reviewSubModeByItem,
      ui.mergeSubModeByItem,
      ui.mergeRefusedByItem,
    ]) {
      for (const id of map.keys()) {
        if (!model.byId.has(id)) map.delete(id);
      }
    }
  }

  // A pull request that opens for an issue takes it to its Review stage: a stage the engineer
  // held it at, and the side of Review they chose, are of before there was one.
  function followNewPrs(model, localPipelineIds) {
    if (!ui.data || !model?.byId) return;

    const threads = getThreads?.() ?? {};
    // A thread forgotten to be read again says nothing of its pull request meanwhile.
    const reading = ({ pipeline }) =>
      Boolean(
        pipeline?.id && localPipelineIds?.has(pipeline.id) && threads[pipeline.id] === undefined,
      );
    for (const id of prArrivals(ui.hadPrByItem, model.byId.values(), reading)) {
      ui.manualStageByItem.delete(id);
      ui.reviewSubModeByItem.delete(id);
    }
  }

  function selectUnifiedItem(unified, { resetStage = true, fromUser = false } = {}) {
    if (!unified) return;

    if (fromUser) {
      ui.pendingSelectIssue = null;
      ui.pendingSelectPlan = null;
      ui.pendingSelectWork = null;
      ui.pinnedWorkKey = null;
    }

    const prevId = ui.selectedId;
    ui.selectedId = unified.id;
    if (resetStage && prevId !== unified.id) {
      ui.manualStageByItem.delete(unified.id);
    }

    if (unified.hubItem) {
      const key = itemKey(unified.hubItem);
      if (ui.selectedKey !== key) {
        choose(unified.hubItem, getSettingsView?.() ?? null);
      }

      retryFailedPreview();
      void autoEvaluateIfStale(unified.hubItem);
    } else {
      ui.selectedKey = null;
    }

    requestThreadsForItem(unified);
    render();
  }

  function linkedOpenIssuesForPr(prItem) {
    if (!prItem || prItem.kind !== "pullRequest") return [];

    const closingNums = new Set(prItem.linkedIssues ?? []);
    const out = [];
    for (const each of ui.data?.items ?? []) {
      if (each.kind !== "issue" || each.repoPath !== prItem.repoPath) continue;
      const closes = closingNums.has(each.number);
      if (closes || issueLinkedPrNumbers(each).includes(prItem.number)) {
        out.push({ issue: each, closes });
      }
    }

    return out;
  }

  function applyLaneState(next, { userEdit = false } = {}) {
    ui.chosenLane = next.chosenLane;
    ui.baseLane = next.baseLane;
    ui.laneCustomized = next.laneCustomized;
    ui.baseLaneCustomized = next.baseLaneCustomized;
    ui.customStages = next.customStages;
    ui.prMode = next.prMode;
    if (userEdit) ui.laneEditSeq += 1;
  }

  // Makes `item` the one inspected, with its recommended lane and the settings' gate, or with
  // what was chosen for it when it is the one shown last: a look at the timeline undoes no
  // choice. The stage preview is kept: it is read by lane and kind (`fetchStagePreview`), and by
  // item only for a pull request's review, whose agents depend on who wrote it.
  function choose(item, settingsView) {
    const key = itemKey(item);
    ui.selectedKey = key;
    if (ui.choicesFor === key) {
      applyLaneState(syncRecommendedLane(ui, item.recommendedLane));

      return;
    }

    ui.choicesFor = key;
    const needsFix = Boolean(prQuickFixAction(item));
    applyLaneState(initialLaneState(item.recommendedLane, { needsFix }), { userEdit: true });
    ui.humanGate = settingsView?.settings?.lanes?.hardHumanGate ?? true;
  }

  // A stage preview that failed is asked for again by the next draw: called when the engineer
  // picks an item or a lane, not on every draw, which would ask without end.
  function retryFailedPreview() {
    if (ui.stagePreviewError) ui.stagePreviewKey = null;
  }

  // Opens `item`, on its stage `stageId` when one is named, else where its timeline is.
  function selectItem(item, stageId = null) {
    const key = itemKey(item);
    const nextId = hubItemToUnifiedId(item);
    if (ui.selectedId !== nextId) {
      ui.manualStageByItem.delete(nextId);
    }

    if (stageId) {
      ui.manualStageByItem.set(nextId, stageId);
      ui.headDigest = null;
      ui.wbDigest = null;
    }

    ui.selectedId = nextId;
    if (ui.selectedKey !== key) {
      choose(item, getSettingsView?.() ?? null);
    }

    retryFailedPreview();
    render();
    void autoEvaluateIfStale(item);
  }

  /**
   * Asks the backend to queue a read-only background AI evaluation when the opened issue's
   * cached evaluation is missing or past the freshness timer (independent of Autopilot).
   */
  async function autoEvaluateIfStale(item) {
    if (
      !item ||
      item.kind !== "issue" ||
      item.synthetic ||
      item.aiEvaluating ||
      issueHasReadyPr(item)
    ) {
      return;
    }

    const key = itemKey(item);
    if (ui.autoEvaluating.has(key)) return;

    ui.autoEvaluating.add(key);
    const seq = ui.loadSeq;
    try {
      const updated = await fetchJson("api/hub/evaluate", {
        method: "POST",
        body: JSON.stringify({
          repo: item.repoPath,
          kind: item.kind,
          number: item.number,
          force: false,
        }),
      });
      if (ui.data?.items) {
        const idx = ui.data.items.findIndex((each) => itemKey(each) === key);
        if (idx >= 0) {
          if (seq === ui.loadSeq) {
            ui.data.items[idx] = updated;
          } else if (updated.aiEvaluating) {
            ui.data.items[idx] = { ...ui.data.items[idx], aiEvaluating: true };
          }
          // Invalidate cached raw Hub JSON so a subsequent background poll sees state changes
          // (including when an evaluation fails without mutating the cached issue fields).
          ui.lastHubText = null;
        }
      }

      syncPoll();
      render();
    } catch {
      // Background auto-evaluation is best-effort; never interrupt opening an issue.
    } finally {
      ui.autoEvaluating.delete(key);
    }
  }

  async function fetchStagePreview(lane, kind, writablePr = false, item = null) {
    const previewLane = lane === "custom" ? (ui.baseLane ?? "middle") : lane;
    const modeTag = kind === "pullRequest" && writablePr ? "fix" : "review";

    // A review of a pull request Postil opened prefers agents other than those that wrote it:
    // the server says which, by the pull request's number and address, in its repository.
    const reviewOf = kind === "pullRequest" && !writablePr && item?.number != null ? item : null;
    const reviewKey = reviewOf ? `${reviewOf.repoPath ?? ""}#${reviewOf.number}` : "";
    const key = `${previewLane}:${kind}:${modeTag}:${reviewKey}`;
    // Asked already, answered or not: a draw while the answer is on its way asks nothing more.
    // Another lane, kind or mode is another key, which asks again; an item of the same three
    // keeps the answer, and one that failed is asked for again once its key is cleared
    // (`retryFailedPreview`, `invalidateStages`).
    if (ui.stagePreviewKey === key) return;

    const seq = ++ui.stagePreviewSeq;
    ui.stagePreviewKey = key;
    ui.stagePreview = null;
    ui.stagePreviewError = null;
    try {
      const extra =
        kind === "pullRequest" && writablePr
          ? "&writablePr=true"
          : reviewOf != null
            ? `&number=${encodeURIComponent(reviewOf.number)}&url=${encodeURIComponent(reviewOf.url ?? "")}`
            : "";
      const reply = await fetchJson(
        `api/lanes/preview?lane=${encodeURIComponent(previewLane)}&kind=${encodeURIComponent(kind)}${extra}`,
      );
      if (seq !== ui.stagePreviewSeq || ui.stagePreviewKey !== key) return;

      ui.stagePreview = reply;
      render();
    } catch (error) {
      if (seq !== ui.stagePreviewSeq || ui.stagePreviewKey !== key) return;
      ui.stagePreviewError = String(error.message ?? error);
      render();
    }
  }

  function activeStages() {
    if (ui.chosenLane === "custom" && ui.customStages) return ui.customStages;
    return ui.stagePreview?.stages ?? null;
  }

  // Who runs a stage, in the words of a tooltip: its agent, model, and effort when one is named.
  const stageWho = (stage, level) =>
    [stage.agent, stage.model || "default model", level].filter(Boolean).join(", ");

  function editStage(index, patch, recommendedLane = null) {
    const current = activeStages();
    if (!current || index < 0 || index >= current.length) return;

    applyLaneState(editCustomStage(ui, current, index, patch, recommendedLane, models.models), {
      userEdit: true,
    });
    render();
  }

  async function reEvaluate(item) {
    const targetKey = itemKey(item);
    if (ui.evaluatingKey === targetKey) return;

    const editSeq = ui.laneEditSeq;
    ui.evaluatingKey = targetKey;
    render();
    try {
      const updated = await fetchJson("api/hub/evaluate", {
        method: "POST",
        body: JSON.stringify({
          repo: item.repoPath,
          kind: item.kind,
          number: item.number,
          force: true,
        }),
      });
      if (ui.data?.items) {
        const idx = ui.data.items.findIndex((each) => itemKey(each) === itemKey(updated));
        if (idx >= 0) {
          ui.data.items[idx] = updated;
          ui.lastHubText = null;
        }
      }

      // A load asked before this answer may hold the item as it was scored before: it draws
      // nothing now, and the poll it would have scheduled is scheduled here.
      ui.loadSeq += 1;
      syncPoll();
      if (ui.selectedKey === targetKey && ui.laneEditSeq === editSeq) {
        applyLaneState(reEvaluatedLaneState(ui, updated.recommendedLane));
        retryFailedPreview();
      }
    } catch (error) {
      onError(String(error.message ?? error));
    } finally {
      if (ui.evaluatingKey === targetKey) ui.evaluatingKey = null;
      render();
    }
  }

  /**
   * Starts `lane` on `item`. A writable PR run is told its failing CI by the server, as the Hub
   * read it, apart from `extraInstructions`, which are the engineer's.
   */
  async function startSelected(
    item,
    lane,
    extraInstructions = null,
    { writablePr = null, resolveConflicts = null } = {},
  ) {
    if (ui.launching) return;

    ui.launching = true;
    render();
    try {
      const stages = activeStages();
      const isWritablePr = writablePr ?? (item.kind === "pullRequest" && ui.prMode === "fix");
      const shouldResolveConflicts = isWritablePr && (resolveConflicts ?? isConflictingPr(item));
      const payload = {
        repoPath: item.repoPath,
        lane,
        kind: item.kind,
        number: item.number,
        title: item.title,
        body: item.body,
        url: item.url,
        labels: item.labels,
        baseBranch: item.baseRef,
        headBranch: item.headRef,
        headOid: item.headOid ?? null,
        humanGate: hasPlanJudge(lane, stages, ui.baseLane) ? ui.humanGate : false,
        memories: item.memories ?? [],
        writablePr: isWritablePr,
        resolveConflicts: shouldResolveConflicts,
        isDraft: item.kind === "pullRequest" ? Boolean(item.isDraft) : null,
      };
      if (extraInstructions) {
        payload.extraInstructions = extraInstructions;
      }

      if (lane === "custom") {
        payload.baseLane = ui.baseLane ?? "middle";
        if (ui.customStages?.length) {
          payload.stageOverrides = ui.customStages.map((st) => ({
            agent: st.agent,
            model: st.model ?? null,
            effort: st.effort ?? null,
          }));
        }
      }

      await launchLane(payload);
    } catch (error) {
      onError(String(error.message ?? error));
    } finally {
      ui.launching = false;
      render();
    }
  }

  /**
   * Resolves the merge conflicts of the pull request `item`: the server asks the thread that
   * holds it, or starts one run of one stage. `lane` is never started.
   */
  async function resolveConflictsOf(item, lane) {
    if (ui.launching) return;

    ui.launching = true;
    render();
    try {
      await launchLane(conflictRequest(item, lane));
    } catch (error) {
      onError(String(error.message ?? error));
    } finally {
      ui.launching = false;
      render();
    }
  }

  async function markHubPrReady(item, button) {
    button.disabled = true;
    const labelEl = button.querySelector("span") ?? button;
    const prev = labelEl.textContent;
    labelEl.textContent = "Marking ready…";
    try {
      await fetchJson("api/pr/ready", {
        method: "POST",
        body: JSON.stringify({
          target: item.url || String(item.number),
          repo: item.repoPath,
        }),
      });

      // Ready now, though the sync that reads it back is still to come: drawn so at once, so
      // the button does not come back to mark it ready again. A new object, as each item's
      // redraw check is kept by object.
      ui.markedReady.set(itemKey(item), Math.floor(Date.now() / 1000));
      if (ui.data) {
        ui.data = keepMarkedReady(ui.data, ui.markedReady);
        onItems?.(ui.data);
        render();
      }

      void load({ sync: true });
    } catch (error) {
      onError(String(error?.message ?? error));
      button.disabled = false;
      labelEl.textContent = prev;
    }
  }

  const newPlan = (typed) => onCreatePlan(typed);

  // `typed` is what the new plan's sheet held, when the engineer changed their mind there.
  // Without it the sheet holds what an issue that was not opened was written from, once.
  function openCreateIssueDialog(given = null) {
    const dialog = issueDialogEl;
    if (!dialog) return;

    const repos = (ui.data?.repos ?? []).filter((r) => r.exists);
    if (repos.length === 0) return;

    const typed = given ?? ui.unwritten ?? {};
    if (!given) ui.unwritten = null;

    const currentSelected = activeUnifiedItem(buildModel());
    const defaultRepo =
      repos.find((r) => r.path === typed.repo)?.path ||
      (currentSelected?.repoPath && repos.find((r) => r.path === currentSelected.repoPath)?.path) ||
      repos.find((r) => r.selected)?.path ||
      repos[0].path;

    openNewSheet({
      dialog,
      kind: "issue",
      repos,
      ...typed,
      repo: defaultRepo,
      switchKind: onCreatePlan && newPlan,
      create: ({ repo, body, labels }) => writeIssue({ repo, context: body, labels }),
    });
  }

  // ---- A new issue, written by an agent (src/site/issue_routes.rs) --------------------------
  //
  // What the engineer said goes to an agent that reads the code and writes the title and the
  // text; Postil opens the issue from its reply. Meanwhile it has a lane among what is worked
  // on, and what was said is kept: a failure opens the sheet again with it.

  // Starts one, and resolves once its run is started: the rest goes on behind.
  async function writeIssue({ repo, context, labels = [] }) {
    const said = context.trim();
    const { id } = await fetchJson("api/hub/issues", {
      method: "POST",
      body: JSON.stringify({ repo, context: said, labels }),
    });
    ui.writing.set(id, { id, repo, context: said, labels, activity: "", since: Date.now() / 1000 });
    render();
    void followIssue(id);
  }

  // The issues on their way that this page does not follow: those asked for before it was
  // loaded, which would otherwise open with nothing saying so.
  async function resumeIssues() {
    let drafts;
    try {
      ({ drafts } = await fetchJson("api/hub/issues/drafts"));
    } catch {
      return;
    }

    for (const draft of drafts ?? []) {
      if (ui.writing.has(draft.id)) continue;
      ui.writing.set(draft.id, {
        id: draft.id,
        repo: draft.repo,
        context: draft.said,
        labels: [],
        activity: "",
        since: draft.since,
      });
      void followIssue(draft.id);
    }

    if (ui.shown && !ui.selectedId) render();
  }

  // Stops or forgets an issue on the server; the reply says whether `gh` is opening it already.
  const forgetIssue = (id) =>
    fetchJson("api/hub/issues/draft/stop", { method: "POST", body: JSON.stringify({ id }) });

  // The lane's button: the run is stopped and nothing is opened, unless GitHub already has it.
  async function stopIssue(id) {
    const writing = ui.writing.get(id);
    if (!writing) return;

    try {
      const { opening } = await forgetIssue(id);
      if (opening) {
        onNotice?.("The issue is written and is being opened on GitHub.");

        return;
      }
    } catch (error) {
      onError(String(error?.message ?? error));

      return;
    }

    ui.writing.delete(id);
    ui.unwritten = { repo: writing.repo, body: writing.context, labels: writing.labels };
    render();
    onNotice?.("Stopped. No issue was opened; what you wrote is kept for the next one.");
  }

  const ISSUE_POLL_MS = 1200;

  async function followIssue(id) {
    const writing = ui.writing.get(id);
    let misses = 0;
    while (ui.writing.has(id)) {
      await new Promise((resolve) => setTimeout(resolve, ISSUE_POLL_MS));
      let reply;
      try {
        reply = await fetchJson(`api/hub/issues/draft?id=${encodeURIComponent(id)}`);
        misses = 0;
      } catch (error) {
        // One answer lost is not the end; the server no longer knowing it is.
        misses += 1;
        if (misses < 3) continue;
        reply = { state: "failed", error: String(error?.message ?? error) };
      }

      // Stopped from its lane while this was asked.
      if (!ui.writing.has(id)) return;

      if (reply.state === "writing") {
        if (writing.activity !== reply.activity) {
          writing.activity = reply.activity ?? "";
          if (ui.shown && !ui.selectedId) render();
        }
        continue;
      }

      ui.writing.delete(id);

      // The end was seen: the server may forget it. Until then it tells it again.
      forgetIssue(id).catch(() => {});
      if (reply.state === "done") {
        ++ui.loadSeq;
        setHub(reply.hub);
        ui.lastAutoSyncMs = Date.now();
        syncPoll();
        render();
        const opened = `Opened issue #${reply.item.number}: ${reply.item.title}`;
        onNotice?.(reply.unlabelled ? `${opened} (GitHub refused its labels)` : opened);
      } else {
        render();
        // What was said is not lost: the sheet opens with it, to be sent again.
        ui.unwritten = { repo: writing.repo, body: writing.context, labels: writing.labels };
        onError(`The issue was not opened: ${reply.error}`);
      }

      return;
    }
  }

  // A lane for each issue being written, among what is worked on.
  function writingLanes() {
    return [...ui.writing.values()].map((writing) => ({
      id: `writing:${writing.id}`,
      item: null,
      writing: writing.id,
      // Not an item: it has nothing to open, to pick in the palette or to clear.
      source: true,
      kind: "issue",
      tag: "New",
      number: null,
      title: plainTitle(writing.context.split("\n")[0]),
      repoName: ui.data?.repos?.find((repo) => repo.path === writing.repo)?.name ?? "",
      group: "work",
      tone: "work",
      stage: "triage",
      stageTitle: "Writing the issue",
      why: writing.activity || "An agent is writing the issue",
      ask: "Open",
      agent: "",
      past: [],
      born: writing.since,
      since: writing.since,
      liveFrom: writing.since,
      next: [],
      score: 0,
      ended: null,
    }));
  }

  function openCloseIssueDialog(item) {
    const dialog = issueDialogEl;
    if (!dialog || !item || item.kind !== "issue") return;

    const closedKey = itemKey(item);
    const closedId = hubItemToUnifiedId(item);
    openCloseIssueModal({
      dialog,
      item,
      fetchJson,
      onClosed(reply, { postedComment }) {
        ++ui.loadSeq;
        if (reply?.hub) setHub(reply.hub);
        ui.manualStageByItem.delete(closedId);
        ui.reviewSubModeByItem.delete(closedId);
        ui.mergeSubModeByItem.delete(closedId);
        if (ui.selectedKey === closedKey) ui.selectedKey = null;
        if (ui.choicesFor === closedKey) ui.choicesFor = null;
        if (ui.selectedId === closedId) ui.selectedId = null;
        ui.lastAutoSyncMs = Date.now();
        syncPoll();
        render();
        if (reply?.commentError) {
          onError(
            `Closed #${item.number} on GitHub, but posting the closing comment failed: ${reply.commentError}`,
          );
        } else if (postedComment) {
          onNotice?.(`Closed #${item.number} and posted closing comment.`);
        } else {
          onNotice?.(`Closed #${item.number} on GitHub.`);
        }
      },
    });
  }

  function clearEmbeddedWork({ keepKind = null } = {}) {
    const runsMain = getRunsMain?.();
    if (keepKind !== "runs" && runsMain?.isEmbedded?.()) {
      runsMain.unmountEmbedded();
    }

    const planMain = getPlanView?.();
    if (keepKind !== "plan" && planMain?.isEmbedded?.()) {
      planMain.unmountEmbedded();
    }

    if (!keepKind) {
      ui.embeddedSelectionKey = null;
      if (ui.dom) {
        ui.dom.wbEmbedded.hidden = true;
        ui.dom.wbScroll.hidden = false;
      }
    }
  }

  function ensureShell() {
    if (ui.dom) return ui.dom;

    const shell = el("div", "hub-shell");
    shell.id = "hub-inspector";
    const ghBanner = el("div", "hub-banner hub-main-banner");
    ghBanner.hidden = true;
    // Its place is always there: a screen reader tells only of what changes within one.
    const stalePlace = el("div");
    stalePlace.setAttribute("role", "status");
    const staleBanner = el("div", "hub-banner hub-main-banner hub-stale");
    staleBanner.hidden = true;
    stalePlace.append(staleBanner);

    const home = el("div", "hub-home");
    const line = lineView({
      host: home,
      onOpen: openLane,
      onClear: clearDone ? wireClear : null,
      onStop: (lane) => stopIssue(lane.writing),
      onRange(rangeId) {
        ui.rangeId = rangeId;
        saveChoice(RANGE_KEY, rangeId);
        render();
      },
    });
    const syncBtn = iconButton("refresh", "Sync", () => void load({ sync: true }));
    syncBtn.classList.add("hub-sync-btn");
    const reposBtn = iconButton("layers", "Repositories", () => openSheet("repos"));
    reposBtn.classList.add("hub-repos-btn");
    const reposDot = el("span", "top-dot is-critical");
    reposDot.hidden = true;
    reposBtn.append(reposDot);
    line.toolsEl.append(syncBtn, reposBtn);
    const homeDock = el("footer", "dock");
    home.append(homeDock);

    const itemView = el("div", "hub-item");
    itemView.hidden = true;
    const head = el("header", "item-head");
    const spineHost = el("div", "item-stages");
    const spine = spineView({
      host: spineHost,
      onSelect: (stageId) => selectStageForItem(ui.selectedId, stageId),
    });
    const workbenchCol = el("section", "hub-stage-workbench");
    workbenchCol.setAttribute("aria-label", "Stage");
    const wbScroll = el("div", "hub-stage-wb-body");
    const wbEmbedded = el("div", "hub-stage-wb-embedded");
    wbEmbedded.hidden = true;
    const wbFooter = el("footer", "dock");
    wbFooter.hidden = true;
    workbenchCol.append(wbScroll, wbEmbedded, wbFooter);

    // Always there, and empty unless a fix waits to be pushed: the item's rows count on it.
    const notice = el("div", "item-notice");
    itemView.append(head, spineHost, notice, workbenchCol);

    shell.append(stalePlace, ghBanner, home, itemView);
    hubEl.replaceChildren(shell);

    ui.dom = {
      shell,
      ghBanner,
      staleBanner,
      home,
      line,
      homeDock,
      syncBtn,
      reposBtn,
      reposDot,
      itemView,
      notice,
      head,
      spine,
      workbenchCol,
      wbScroll,
      wbEmbedded,
      wbFooter,
    };

    return ui.dom;
  }

  // Keeps the time a running item says it has run up to date. Its words alone are written: the
  // Hub is drawn again only as the minute turns, for the ages it shows.
  function tickTimeline() {
    if (!ui.shown || document.hidden) return;

    const nowMs = Date.now();
    if (Math.floor(nowMs / 60_000) !== ui.drawnMinute) {
      render();

      return;
    }

    const { stages } = buildItemTimeline(ui.clockItem, { nowMs });
    ui.dom.spine.tell(stages.find((stage) => stage.id === ui.shownStage?.stageId));
  }

  function syncTimelineClock(item) {
    ui.clockItem = item?.timeline?.isActive ? item : null;
    if (!ui.clockItem || !ui.shown) {
      clearInterval(ui.timelineClock);
      ui.timelineClock = null;
      return;
    }
    if (!ui.timelineClock) {
      ui.timelineClock = setInterval(tickTimeline, 1000);
    }
  }

  function scheduleLiveRefresh() {
    if (ui.liveRaf !== null) return;
    ui.liveRaf = requestAnimationFrame(() => {
      ui.liveRaf = null;
      render();
    });
  }

  function render() {
    const localPipelineIds = getLocalPipelineIds();
    if (requestThread) {
      for (const pid of localPipelineIds) requestThread(pid);
    }

    const nowMs = Date.now();
    const model = buildModel(nowMs);
    followNewPrs(model, localPipelineIds);
    if (!ui.shown) {
      ui.lanes = currentLanes(model, nowMs);
      onHiddenChange?.();

      return;
    }

    const dom = ensureShell();
    const settingsView = getSettingsView?.() ?? null;
    if (settingsView?.settings) {
      // The effort of the roster's models, while it is open to be changed.
      const open = ui.chosenLane === "custom" || ui.rosterExpanded;
      const roster = open ? (activeStages() ?? []) : [];
      const slots = roster.map((stage) => ({ name: stage.agent, model: stage.model ?? null }));
      models.request(settingsView.settings, effortAsk(slots));
    }

    pruneItemMaps(model);
    const selected = activeUnifiedItem(model);
    if (selected) {
      const prevId = ui.selectedId;
      if (prevId !== selected.id) {
        ui.selectedId = selected.id;
        ui.manualStageByItem.delete(selected.id);
      }
    }

    // Another item, or none: what was armed in the one left is not armed here.
    const shownItem = selected?.id ?? null;
    if (shownItem !== ui.armedFor) {
      ui.armedFor = shownItem;
      forgetArmed();
    }

    if (selected) {
      ui.selectedSynthesizedPipeId =
        selected.hubItem?.synthetic && selected.pipeline?.id ? selected.pipeline.id : null;
      requestThreadsForItem(selected, localPipelineIds);
      if (selected.hubItem) {
        const key = itemKey(selected.hubItem);
        if (ui.selectedKey !== key) {
          choose(selected.hubItem, settingsView);
          void autoEvaluateIfStale(selected.hubItem);
        } else {
          // Follow updated backend recommendation (e.g. after background AI evaluation finishes)
          // only when the engineer has not manually overridden the lane.
          applyLaneState(syncRecommendedLane(ui, selected.hubItem.recommendedLane));
        }

        const lane = ui.chosenLane ?? selected.hubItem.recommendedLane;
        if (!isPipelineActive(selected.hubItem.pipeline)) {
          void fetchStagePreview(
            lane,
            selected.hubItem.kind,
            selected.hubItem.kind === "pullRequest" && ui.prMode === "fix",
            selected.hubItem,
          );
        }
      } else {
        ui.selectedKey = null;
      }
    } else {
      ui.selectedId = null;
      ui.selectedKey = null;
      ui.selectedSynthesizedPipeId = null;
    }

    syncTimelineClock(selected);

    const minuteBucket = Math.floor(nowMs / 60_000);
    ui.drawnMinute = minuteBucket;
    ui.lanes = currentLanes(model, nowMs);
    renderTopBar(dom);

    // The item on screen went away under the focus, as one merged from its Merge stage leaves
    // the Hub: the focus is not left on the page's body.
    const focused = document.activeElement;
    const orphaned =
      !selected &&
      !dom.itemView.hidden &&
      (!focused || focused === document.body || dom.itemView.contains(focused));
    dom.home.hidden = Boolean(selected);
    dom.itemView.hidden = !selected;
    if (selected) {
      dom.line.stop();
      renderItem(dom, selected, settingsView, minuteBucket, localPipelineIds);
    } else {
      clearEmbeddedWork();
      renderHome(dom);
      if (orphaned) focusHome(dom);
    }
  }

  // Gives the focus to the home's Next, else its first lane, else its New.
  function focusHome(dom) {
    const target =
      dom.homeDock.querySelector(".dock-main:not(:disabled)") ??
      dom.home.querySelector("[data-unified-id]") ??
      dom.homeDock.querySelector('[data-focus-key="dock-new"]');
    target?.focus({ preventScroll: true });
  }

  async function mutateAutopilot({ enabled = null, paused = null } = {}) {
    if (ui.autopilotBusy) return;
    if (enabled === null && !ui.autopilot) return;

    ui.autopilotBusy = true;
    ui.autopilotSeq += 1;
    ui.lastAutopilotText = null;
    if (ui.dom) renderTopBar(ui.dom);
    try {
      if (enabled !== null) {
        if (!setAutopilotEnabled) {
          openSettings?.("autopilot");

          return;
        }
        const saved = await setAutopilotEnabled(enabled);
        if (!saved) {
          onError("Could not update Autopilot in Settings.");
          openSettings?.("autopilot");

          return;
        }
      }

      const next = await fetchJson("api/autopilot/pause", {
        method: "POST",
        body: JSON.stringify({ paused: Boolean(paused) }),
      });
      ui.autopilotSeq += 1;
      ui.lastAutopilotText = null;
      ui.autopilot = next;
      ui.failedReads.delete("autopilot");
      syncPoll();
      render();
    } catch (error) {
      onError(String(error?.message ?? error));
      void load({ background: true });
    } finally {
      ui.autopilotBusy = false;
      if (ui.dom) renderTopBar(ui.dom);
    }
  }

  // ---- The sheets and the bell ---------------------------------------------------------------

  // A sheet that closes gives the focus back to the button that opened it, as a dialog should
  // (the engine does so as it closes; where it did not and the focus was lost, it is done here).
  // That button then leaves Space to the Hub, whose key it is for the next lane, until the focus
  // leaves it: else a bell that got the focus back would open Activity again. Enter still presses
  // it. A row that moved the focus on (opening an item) keeps it there.
  let sheetOpener = null;
  let givenBackTo = null;
  const giveFocusBack = () => {
    const opener = sheetOpener;
    sheetOpener = null;
    if (!opener?.isConnected) return;

    const active = document.activeElement;
    if (active !== opener && active && active !== document.body) return;
    if (active !== opener) opener.focus();
    if (document.activeElement !== opener) return;

    givenBackTo = opener;
    opener.addEventListener(
      "blur",
      () => {
        if (givenBackTo === opener) givenBackTo = null;
      },
      { once: true },
    );
  };
  const sheets = {
    repos: sheet({ dialogEl: reposDialogEl, title: "Repositories", onClose: giveFocusBack }),
    autopilot: sheet({ dialogEl: autopilotDialogEl, title: "Autopilot", onClose: giveFocusBack }),
    events: sheet({ dialogEl: eventsDialogEl, title: "Activity", onClose: giveFocusBack }),
  };

  const bell = iconButton("bell", "Activity", () => {
    if (!ui.shown) showSelf();
    openSheet("events");
  });
  bell.classList.add("hub-activity-btn");
  const bellDot = el("span", "top-dot");
  bellDot.hidden = true;
  bell.append(bellDot);
  activityEl.append(bell);

  function drawBell(unread) {
    bellDot.hidden = unread === 0;
    const label = unread > 0 ? `Activity (${unread} new)` : "Activity";
    bell.title = label;
    bell.setAttribute("aria-label", label);
  }

  function openSheet(name) {
    fillSheet(name);
    if (!sheets[name].isOpen()) {
      const active = document.activeElement;
      sheetOpener = active && active !== document.body ? active : null;
    }
    sheets[name].open();
  }

  function fillSheet(name) {
    const panel = sheets[name];
    const scroll = panel.body.scrollTop;
    keepFocus(panel.body.parentElement, () => {
      if (name === "repos") {
        fillRepos(panel, {
          repos: ui.data?.repos ?? [],
          recent: ui.recent,
          items: ui.data?.items ?? [],
          openRepo,
          mutate: mutateRepo,
          chooseFolder: () => chooseFolderForHub(),
        });
      } else if (name === "autopilot") {
        fillAutopilot(panel, {
          ap: ui.autopilot,
          rules: getSettingsView?.()?.settings?.autopilot ?? null,
          busy: ui.autopilotBusy,
          change: (change) => void mutateAutopilot(change),
          openRules() {
            panel.close();
            openSettings?.("autopilot");
          },
          openItem: (entry) => void openItemOf(entry),
        });
      } else {
        fillEvents(panel, {
          events: ui.data?.events ?? [],
          openEvent: (event) => void openEvent(event),
          markAllRead: () => void markEventsRead(null),
        });
      }
    });
    panel.body.scrollTop = scroll;
  }

  // The name of the open project when the Hub does not list it (`openProjectOffHub`), else "".
  function offHubName() {
    const open = getActiveRepo?.() ?? null;
    if (!ui.data || !openProjectOffHub(ui.data.repos, open)) return "";
    return open.name || open.root;
  }

  // What is drawn from an earlier read than the last one asked for, with the reasons. Of a Hub
  // never read nothing is drawn, which the timeline says itself (`lineState`).
  function staleReads() {
    const reads = new Map(ui.failedReads);
    if (!ui.data) reads.delete("hub");
    const pipelines = getPipelinesFailure();
    if (pipelines !== null) reads.set("pipelines", pipelines);

    return reads;
  }

  // Draws again what stands around the timeline and the items: the banner, the sync button, and
  // the sheet that is open, when what it shows changed.
  function renderTopBar(dom) {
    const syncing = Boolean(ui.data?.syncing);
    const open = Object.keys(sheets).find((name) => sheets[name].isOpen()) ?? null;
    const stale = staleText(staleReads());
    const digest = JSON.stringify([
      Math.floor(Date.now() / 60_000),
      stale,
      syncing,
      Boolean(ui.data?.ghAvailable),
      Boolean(ui.data?.ghScanning),
      Boolean(ui.data?.listNotSaved),
      ui.data?.pipelinesNotSaved,
      offHubName(),
      open,
      open === "repos" ? [ui.data?.repos, ui.recent, ui.data?.items?.length] : null,
      open === "autopilot" ? [ui.autopilot, ui.autopilotBusy] : null,
      open === "events" ? ui.data?.events : null,
      (ui.data?.repos ?? []).map((repo) => [repo.name, repo.selected, repo.error]),
    ]);
    if (digest === ui.topBarDigest) return;

    ui.topBarDigest = digest;

    dom.syncBtn.closest(".line-ruler")?.classList.toggle("is-reading", syncing);
    const last = ui.lastAutoSyncMs ? formatAge(Math.floor(ui.lastAutoSyncMs / 1000)) : "";
    dom.syncBtn.disabled = syncing || (ui.data?.repos?.length ?? 0) === 0;
    dom.syncBtn.title = syncing ? "Syncing" : last ? `Sync · last ${last}` : "Sync";
    dom.syncBtn.firstElementChild.classList.toggle("spinning", syncing);

    const failed = (ui.data?.repos ?? []).filter((repo) => repo.selected && repo.error);
    const named = failed.map((repo) => repo.name).join(", ");
    dom.reposDot.hidden = failed.length === 0;
    dom.reposBtn.title = named ? `Repositories · could not read ${named}` : "Repositories";
    dom.reposBtn.setAttribute("aria-label", dom.reposBtn.title);

    dom.staleBanner.hidden = !stale;
    dom.staleBanner.textContent = stale;

    const missing = ui.data && !ui.data.ghAvailable && !ui.data.ghScanning;
    const offHub = offHubName();
    const unsaved = ui.data?.pipelinesNotSaved ?? [];
    dom.ghBanner.hidden = unsaved.length === 0 && !ui.data?.listNotSaved && !missing && !offHub;
    dom.ghBanner.textContent = unsaved.length
      ? unsaved.join(" ")
      : ui.data?.listNotSaved
        ? "A newer Postil wrote this list: changes made to it here last only until this window closes."
        : missing
          ? "GitHub CLI (`gh`) was not found. Install it and run `gh auth login` to see issues and pull requests."
          : offHub
            ? `${offHub}, the open project, is not on the Hub, so its issues and pull requests are not listed. Repositories adds it.`
            : "";
    if (open) fillSheet(open);
  }

  // ---- The timeline --------------------------------------------------------------------------

  // Focus goes to the item's name and not to a button, so Space still opens the next one.
  function openLane(lane) {
    // An issue still being written is no item yet.
    if (lane.writing) return;
    // The lane to come back to: two may open one item (the notes, and their pull request).
    ui.openedLane = lane.id;
    eased(() => {
      if (lane.item) selectUnifiedItem(lane.item, { fromUser: true });
      else selectWorkKeyInternal(lane.node.key, { pin: true });
      ui.dom.head.querySelector(".item-title")?.focus({ preventScroll: true });
    });
  }

  function backToLine() {
    const opened = ui.lanes.find((lane) => lane.id === ui.openedLane);
    const shown = ui.selectedId;
    const left = opened?.item?.id === shown ? opened.id : shown;
    eased(() => {
      ui.selectedId = null;
      ui.selectedKey = null;
      ui.pinnedWorkKey = null;
      ui.pendingSelectIssue = null;
      ui.pendingSelectPlan = null;
      ui.pendingSelectWork = null;
      render();

      // The lane it was opened from, or the item's own once that one is gone.
      const lanes = [...hubEl.querySelectorAll("[data-unified-id]")];
      const lane =
        lanes.find((node) => node.dataset.unifiedId === left) ??
        lanes.find((node) => node.dataset.unifiedId === shown);
      lane?.focus({ preventScroll: true });
    });
  }

  // The first lane waiting for the engineer, after the item on screen when that waits too:
  // Space, the dock's Next (here, in Code and on the Map) and a sheet's opener that leaves Space
  // to the Hub all step in nextLanes' order, an answer first in any repository (#321).
  function nextLane() {
    const waiting = nextLanes(ui.lanes);
    const at = waiting.findIndex((lane) => lane.id === ui.selectedId);
    return waiting[(at + 1) % waiting.length] ?? null;
  }

  function wireClear(button, lane) {
    const name = (text) => {
      button.title = text;
      button.setAttribute("aria-label", `${text}: ${lane.title}`);
    };
    const disarm = () => {
      button.classList.remove("armed");
      name("Delete it and its logs from disk (click twice)");
    };
    disarm();
    actOnSecondClick(button, {
      ...confirmOf.laneClear(lane.node.meta?.pipelineId ?? lane.node.meta?.threadId),
      arm() {
        button.classList.add("armed");
        name("Click again to delete");
      },
      disarm,
      async act() {
        disarm();
        button.disabled = true;
        try {
          await clearDone(lane.node.meta?.pipelineId ?? lane.node.meta?.threadId, lane.title);
        } finally {
          // Gone with its lane if it worked; to be tried again if not.
          button.disabled = false;
        }
      },
    });
  }

  function currentLanes(model, nowMs) {
    const runById = new Map(gatherRunsForModel().map((run) => [run?.id, run]));
    const tree = getActiveRepoPath?.() ? getRunsMain?.()?.inboxData?.().tree : null;
    const done = tree?.done ?? [];
    const shown = new Set(
      model.flatItems.flatMap((item) => [item.pipeline?.id, item.threadId]).filter(Boolean),
    );
    const idOf = (node) => node.meta?.pipelineId ?? node.meta?.threadId ?? node.key.split(":")[1];
    let finished = done.filter((node) => !shown.has(idOf(node)));
    if (finished.length > 0) {
      // One that could not be opened has no lane: its project's items are not shown, or a newer
      // try at the same item took its place.
      const all = buildModel(
        nowMs,
        finished.map((node) => node.key),
      );
      const opens = new Set(
        all.flatItems.flatMap((item) => [
          item.pipeline?.id,
          item.prReviewPipeline?.id,
          item.threadId,
        ]),
      );
      finished = finished.filter((node) => opens.has(idOf(node)));
    }

    // What the tree left out of `done` for being older than the latest few.
    ui.doneCount = finished.length + Math.max(0, (tree?.doneCount ?? 0) - done.length);
    const lanes = writingLanes().concat(lanesOf(model, { done: finished, runById, nowMs }));

    // In the order the timeline draws them, which breaks ties in the order Space steps in.
    return manyRepos() ? byRepository(lanes, openRepoName()) : lanes;
  }

  const manyRepos = () => (ui.data?.repos ?? []).filter((repo) => repo.selected).length > 1;
  const openRepoName = () =>
    ui.data?.repos?.find((repo) => repo.path === getActiveRepoPath?.())?.name ?? "";

  // How it is with the timeline when nothing on it waits: only GitHub read without an error
  // says that all is clear. `act` is what helps, or null.
  function lineState() {
    const repos = ui.data?.repos ?? [];
    const broken = repos.find((repo) => repo.selected && repo.error);
    const say = (tone, icon, title, text = "", act = null) => ({ tone, icon, title, text, act });
    const choose = () => openSheet("repos");
    const unread = ui.failedReads.get("hub");
    if (!ui.data && unread !== undefined) {
      const again = { icon: "refresh", label: "Try again", run: () => void load() };

      return say("fail", "alertCircle", "Could not read the Hub", unread, again);
    }

    if (!ui.data || ui.data.syncing) {
      return say("work", "refresh", "Reading GitHub…");
    }

    if (repos.length === 0) {
      const add = { icon: "plus", label: "Add repository", run: () => chooseFolderForHub() };
      const text = "Its issues and pull requests appear here.";

      return say("work", "layers", "Add a repository", text, add);
    }

    if (!repos.some((repo) => repo.selected)) {
      const pick = { icon: "layers", label: "Repositories", run: choose };

      return say("work", "layers", "No repository is shown", "", pick);
    }

    if (broken) {
      const look = { icon: "layers", label: "Repositories", run: choose };

      return say("fail", "alertCircle", `Could not read ${broken.name}`, broken.error, look);
    }

    if (ui.data.ghScanning) return say("work", "refresh", "Reading GitHub…");
    if (!ui.data.ghAvailable) return say("fail", "alertCircle", "GitHub could not be read");

    return say("work", "check", "All clear", "Nothing needs you.");
  }

  // What the timeline shows where what waits would stand, when nothing does.
  function calmNode() {
    const state = lineState();
    const node = el("div", "line-all-clear");
    node.dataset.digest = JSON.stringify([state.title, state.text]);
    const orb = el("span", `orb tone-${state.tone}${state.icon === "refresh" ? " is-busy" : ""}`);
    orb.append(uiIcon(state.icon));
    node.append(orb, el("strong", "", state.title), el("span", "", state.text));
    if (state.act) {
      const button = el("button", "pill is-main");
      button.type = "button";
      button.append(uiIcon(state.act.icon), el("span", "", state.act.label));
      button.addEventListener("click", state.act.run);
      node.append(button);
    }

    return node;
  }

  function renderHome(dom) {
    ui.headDigest = null;
    ui.noticeDigest = null;
    ui.wbDigest = null;
    ui.lastStageKey = null;
    dom.line.render(ui.lanes, {
      rangeId: ui.rangeId,
      onlyMine: ui.onlyMine,
      manyRepos: manyRepos(),
      openRepo: openRepoName(),
      repos: (ui.data?.repos ?? []).filter((repo) => repo.selected).map((repo) => repo.name),
      calm: calmNode(),
      doneCount: ui.doneCount,
    });
    renderHomeDock(dom);
  }

  function newMenu(button) {
    const box = button.getBoundingClientRect();
    const canIssue = Boolean(ui.data?.repos?.some((repo) => repo.exists) && ui.data?.ghAvailable);
    const actions = [
      {
        label: "New issue",
        icon: uiIcon("issue"),
        run: () => openCreateIssueDialog(),
        disabled: !canIssue,
      },
    ];
    if (onCreatePlan) {
      actions.push({ label: "New plan", icon: uiIcon("plan"), run: () => newPlan() });
    }

    // Over the button: the menu is moved up by what it would cross of the window's bottom.
    openMenu(box.left, box.top - 8 - actions.length * 32 - 16, actions);
  }

  function paletteButton() {
    const button = el("button", "dock-find");
    button.type = "button";
    button.title = "Find or do anything (⌘K)";
    button.dataset.focusKey = "dock-find";
    // Too narrow for its words, it says only Find, never a cut "Find …" (#376).
    button.append(
      el("span", "dock-find-long", "Find or do anything"),
      el("span", "dock-find-short", "Find"),
      el("kbd", "", "⌘K"),
    );
    button.addEventListener("click", () => openPalette());

    return button;
  }

  // What the dock's way to the next lane shows of it, for a digest.
  // The lane of the item on screen, while it waits for the engineer somewhere the page does not
  // show: at another stage, or at this one while a part of it is open (`away`, a run opened
  // from the stage's work). The dock's main action then leads back there, never to another item.
  function ownLane(away = false) {
    const shown = ui.shownStage;
    if (!ui.shown || !shown || shown.id !== ui.selectedId) return null;

    const { lane } = shown;
    if (lane.group !== "you") return null;

    return lane.stage !== shown.stageId || away ? lane : null;
  }

  function nextKey({ away = false } = {}) {
    const own = ownLane(away);
    if (own) return ["own", own.id, own.stage, own.ask, own.tone];

    const next = nextLane();

    return next ? [next.id, next.ask, next.tone, next.title] : lineState().title;
  }

  function renderHomeDock(dom) {
    const ap = ui.autopilot;
    const apState = !ap?.enabled ? "off" : ap.paused ? "paused" : "active";
    const label = autopilotDockLabel(ap);
    const waiting = autopilotWaiting(ap);
    const digest = JSON.stringify([ui.onlyMine, apState, label, waiting, nextKey()]);
    if (digest === dom.homeDock.dataset.digest) return;

    dom.homeDock.dataset.digest = digest;

    const tools = el("div", "dock-tools");
    const add = iconButton("plus", "New", () => newMenu(add));
    add.classList.add("hub-new-btn");
    add.dataset.focusKey = "dock-new";
    const mine = iconButton("target", "Only what needs you", () => {
      ui.onlyMine = !ui.onlyMine;
      saveChoice(ONLY_MINE_KEY, String(ui.onlyMine));
      render();
    });
    mine.dataset.focusKey = "dock-mine";
    mine.setAttribute("aria-pressed", String(ui.onlyMine));
    const auto = iconButton("bolt", "", () => openSheet("autopilot"));
    auto.classList.add("hub-autopilot-btn");
    auto.dataset.focusKey = "dock-auto";
    auto.dataset.state = apState;
    // What waits in the queue is counted on the button, as it starts on no click of it.
    if (waiting > 0) auto.append(el("span", "dock-count num", String(waiting)));
    auto.title = label;
    auto.setAttribute("aria-label", label);
    tools.append(add, mine, auto);

    const acts = el("div", "dock-acts");
    acts.append(nextButton());
    keepFocus(dom.homeDock, () => dom.homeDock.replaceChildren(tools, paletteButton(), acts));
  }

  // The dock's main action where nothing on screen has one of its own: the next thing that
  // waits for the engineer.
  function nextButton({ away = false } = {}) {
    const go = el("button", "pill dock-main");
    go.type = "button";
    go.dataset.focusKey = "dock-main";
    const own = ownLane(away);
    if (own) {
      go.classList.add("is-hot", `tone-${own.tone}`);
      go.append(el("span", "", own.ask), uiIcon("arrowRight"));
      go.title = [own.stageTitle, own.why].filter(Boolean).join(": ");
      go.addEventListener("click", () => selectStageForItem(own.id, own.stage));

      return go;
    }

    const next = nextLane();

    // Seen from Code or the Map, what it opens is in the Hub.
    const here = (act) => () => {
      if (!ui.shown) showSelf();
      act();
    };
    if (next && (next.id !== ui.selectedId || !ui.shown)) {
      go.classList.add("is-hot", `tone-${next.tone}`);
      const said = nextLabel(next, { manyRepos: manyRepos() });
      go.append(el("span", "", said), uiIcon("arrowRight"));
      go.title = ui.shown ? `${next.title} (space)` : next.title;
      go.addEventListener(
        "click",
        here(() => openLane(next)),
      );
    } else {
      // The item on screen may be the one thing that waits.
      const state = next ? null : lineState();
      go.classList.add("is-calm");
      go.disabled = !state?.act;
      go.title = state?.text ?? "";
      if (state) go.append(uiIcon(state.act?.icon ?? state.icon));
      go.append(el("span", "", state?.act?.label ?? state?.title ?? "Nothing else"));
      if (state?.act) go.addEventListener("click", here(state.act.run));
    }

    return go;
  }

  // What else a lane is found by.
  function searchWords({ item, repoName }) {
    const words = [repoName, item?.hubItem?.priority, ...(item?.hubItem?.labels ?? [])];
    words.push(item?.hubItem?.headRef, item?.hubItem?.author, item?.plan?.document?.goal);
    for (const note of item?.openNotes ?? []) words.push(note.path, note.text);

    return words.filter((word) => typeof word === "string").join(" ");
  }

  // What the palette finds in the Hub: the work first, then what can be done.
  function paletteEntries() {
    const model = buildModel();
    // Where a lane's work came from is found by that lane.
    const lanes = currentLanes(model, Date.now()).filter((lane) => !lane.source);
    const icons = { pr: "pr", plan: "plan", thread: "terminal", "open-notes": "note" };
    const run = (action) => () => {
      if (!ui.shown) showSelf();
      action();
    };

    // A pull request its issue speaks for has no lane, and is found by its own name.
    const held = new Set(lanes.map((lane) => lane.id));
    for (const item of model.flatItems) if (!held.has(item.id)) lanes.push(laneOf(item));
    const work = lanes.map((lane, index) => ({
      id: lane.id,
      icon: icons[lane.kind] ?? "issue",
      label: lane.title,
      tag: laneTag(lane),
      words: searchWords(lane),
      quiet: index >= 4,
      run: run(() => openLane(lane)),
    }));
    const canIssue = Boolean(ui.data?.repos?.some((repo) => repo.exists) && ui.data?.ghAvailable);
    const acts = [
      canIssue && {
        id: "new-issue",
        icon: "issue",
        label: "New issue",
        run: () => openCreateIssueDialog(),
      },
      onCreatePlan && { id: "new-plan", icon: "plan", label: "New plan", run: () => newPlan() },
      { id: "repos", icon: "layers", label: "Repositories", run: () => openSheet("repos") },
      { id: "autopilot", icon: "bolt", label: "Autopilot", run: () => openSheet("autopilot") },
      {
        id: "activity",
        icon: "bell",
        label: "Activity",
        quiet: true,
        run: () => openSheet("events"),
      },
      { id: "sync", icon: "refresh", label: "Sync", quiet: true, run: () => load({ sync: true }) },
    ];

    return [...work, ...acts.filter(Boolean).map((entry) => ({ ...entry, run: run(entry.run) }))];
  }

  function selectStageForItem(unifiedId, stageId) {
    if (!unifiedId) return;

    if (stageId) ui.manualStageByItem.set(unifiedId, stageId);
    else ui.manualStageByItem.delete(unifiedId);

    ui.stagePickedFor = unifiedId;
    ui.headDigest = null;
    ui.wbDigest = null;
    render();
  }

  // ---- One item ------------------------------------------------------------------------------

  // Draws the stages of `selected` and, under them, the one shown.
  function renderItem(dom, selected, settingsView, minuteBucket, localPipelineIds = null) {
    const timeline = selected.timeline;
    const manualStageId = ui.manualStageByItem.get(selected.id) ?? null;
    const { stage: activeStage } = resolveInspectedStage(timeline, manualStageId);
    dom.spine.render(selected.id, timeline, activeStage);
    ui.shownStage = { id: selected.id, lane: laneOf(selected), stageId: activeStage?.id ?? null };
    const picked = ui.stagePickedFor === selected.id;
    ui.stagePickedFor = null;

    const planSubMode = ui.planSubModeByItem.get(selected.id) ?? "gate";
    const reviewSubMode =
      ui.reviewSubModeByItem.get(selected.id) ??
      reviewSubModeFor(selected, activeStage, { localPipelineIds });
    const mergeSubMode = ui.mergeSubModeByItem.get(selected.id) ?? "checklist";
    const fix = fixNoticeOf(selected, activeStage, ui.fixShownByItem.get(selected.id));
    // Gone, pushed or let go of: a later fix starts from where its push leads again.
    if (!fix) ui.fixShownByItem.delete(selected.id);
    renderFixNotice(dom, selected, fix);
    const embeddedTarget = fix?.shown
      ? { kind: "runs", key: `pipeline:${fix.pipelineId}`, prViewTab: null }
      : resolveEmbeddedTarget(selected, activeStage, {
          planSubMode,
          reviewSubMode,
          mergeSubMode,
          localPipelineIds,
        });
    const availEmbedKey = availableEmbeddedKeyForStage(selected, activeStage, {
      localPipelineIds,
    });
    const showPlanToggle = hasDualPlanModes(selected, activeStage, { localPipelineIds });

    // An issue's own page shows the pull request its thread opened before the Hub has read it.
    const hasPrForSubToggle =
      selected.kind === "pr" ? Boolean(selected.hubItem) : itemHasPr(selected);
    const showReviewToggle =
      activeStage?.id === "review_ci" && Boolean(availEmbedKey) && hasPrForSubToggle;
    const showMergeToggle = activeStage?.id === "merge" && Boolean(availEmbedKey);

    const modes = stageModes(selected, {
      plan: showPlanToggle ? planSubMode : null,
      // The other side of an attached plan: a gate, or a lane that ended while it planned.
      planLane: planGateOf(selected, localPipelineIds) ? "Gate" : "Lane",
      review: showReviewToggle ? reviewSubMode : null,
      reviewOfBuild: reviewEmbedsBuild(selected, { localPipelineIds }),
      merge: showMergeToggle ? mergeSubMode : null,
    });
    renderItemHead(dom, selected, modes);
    dom.itemView.classList.toggle("is-embedded", Boolean(embeddedTarget));

    // The work's own card names the pull request, not what marking it ready does and does not.
    const saysMore = activeStage?.id === "review_ci" && Boolean(activeStage.subline);
    dom.itemView.classList.toggle("keeps-say", saysMore);

    if (embeddedTarget?.kind === "plan") {
      const planMain = getPlanView?.();
      if (planMain?.mountEmbedded) {
        clearEmbeddedWork({ keepKind: "plan" });
        dom.wbScroll.hidden = true;
        dom.wbFooter.hidden = true;
        dom.wbEmbedded.hidden = false;
        ui.embeddedSelectionKey = `plan:${embeddedTarget.key}`;
        ui.wbDigest = null;
        planMain.mountEmbedded(dom.wbEmbedded, embeddedTarget.key);

        return;
      }
    }

    if (embeddedTarget?.kind === "runs") {
      const runsMain = getRunsMain?.();
      if (runsMain?.mountEmbedded) {
        clearEmbeddedWork({ keepKind: "runs" });
        dom.wbScroll.hidden = true;
        dom.wbFooter.hidden = true;
        dom.wbEmbedded.hidden = false;
        ui.embeddedSelectionKey = embeddedTarget.key;
        ui.wbDigest = null;
        runsMain.mountEmbedded(dom.wbEmbedded, embeddedTarget.key, {
          prViewTab: embeddedTarget.prViewTab,
          atRoot: picked,
        });

        return;
      }
    }

    clearEmbeddedWork();
    dom.itemView.classList.remove("is-embedded");

    const item = selected.hubItem;
    const linkedPlanId =
      item?.kind === "issue"
        ? (findPlanForIssue?.(item.repoPath, item.number)?.id ?? selected.plan?.id ?? null)
        : (selected.plan?.id ?? null);
    const linkedPrIssuesKey =
      item?.kind === "pullRequest"
        ? linkedOpenIssuesForPr(item).map(({ issue, closes }) => [
            issue.number,
            issue.title,
            closes,
          ])
        : null;
    const stageKey = `${selected.id}::${activeStage?.id ?? ""}`;
    const wbDigest = JSON.stringify([
      stageKey,
      nextKey(),
      reviewSubMode,
      mergeSubMode,
      ui.chosenLane,
      ui.baseLane,
      ui.prMode,
      ui.rosterExpanded,
      [...ui.discarding],
      ui.customStages,
      getSettingsView?.()?.settings?.effort,
      ui.humanGate,
      ui.stagePreview,
      ui.stagePreviewError,
      ui.evaluatingKey,
      ui.launching,
      ui.modelsSeq,
      linkedPlanId,
      linkedPrIssuesKey,
      Boolean(ui.data?.ghAvailable),
      settingsView?.settings?.enabledAgents ?? [],
      settingsView?.settings?.reviewers?.length ?? 0,
      selected.isActiveRepo,
      selected.plan?.updatedAt ?? null,
      selected.plan?.status ?? null,
      selected.plan?.title ?? null,
      selected.plan?.document?.goal ?? null,
      selected.plan?.document?.steps?.length ?? 0,
      selected.plan?.judge?.verdict ?? null,
      selected.plan?.judge?.summary ?? null,
      selected.plan?.lastError ?? null,
      selected.pipeline?.id ?? null,
      selected.pipeline?.status ?? null,
      selected.pipeline?.currentStage ?? null,
      (selected.pipeline?.stages ?? []).map((s) => [
        s.status,
        s.runId ?? null,
        s.effortRan ?? null,
      ]),
      selected.pipeline?.waiting ?? null,
      selected.prReviewPipeline?.id ?? null,
      selected.prReviewPipeline?.status ?? null,
      selected.prReviewPipeline?.currentStage ?? null,
      (selected.prReviewPipeline?.stages ?? []).map((s) => [
        s.status,
        s.runId ?? null,
        s.effortRan ?? null,
      ]),
      selected.thread?.state ?? null,
      selected.thread?.tip ?? null,
      selected.thread?.pullRequest ?? null,
      activeStage?.headline ?? null,
      activeStage?.state ?? null,
      Boolean(availEmbedKey),
      activeStage?.review ?? null,
      activeStage?.next ?? null,
      activeStage?.prState ?? null,
      reviewStandingOf(selected),
      reviewSayOf(selected),
      ui.reviewStarting,
      // The Merge stage says in place why its merge was refused, or is under way or failed.
      ui.mergeRefusedByItem.get(selected.id) ?? null,
      activeStage?.id === "merge" ? threadOfKey(availEmbedKey)?.pullRequestWork : null,
      activeStage?.id === "merge" ? mergeStandOf(threadOfKey(availEmbedKey)) : null,
      activeStage?.id === "merge" ? (elsewhereRecordOf(selected)?.pullRequestWork ?? null) : null,
      // Hangs on another item: the issue it repeats, which may close.
      item ? duplicateNote(item, ui.data?.items) : null,
    ]).concat(
      "\n",
      item ? itemDigest(item) : "",
      "\n",
      selected.linkedPrItem ? itemDigest(selected.linkedPrItem) : "",
    );

    const wbFocused = dom.workbenchCol.contains(document.activeElement);
    const ageMoved = minuteBucket !== ui.inspMinute && !wbFocused;
    if (wbDigest !== ui.wbDigest || ageMoved) {
      ui.wbDigest = wbDigest;
      ui.inspMinute = minuteBucket;
      const sameStage = stageKey === ui.lastStageKey;
      ui.lastStageKey = stageKey;
      const prevScroll = sameStage ? dom.wbScroll.scrollTop : 0;
      keepFocus(dom.workbenchCol, () =>
        renderNativeStageWorkbench(dom, selected, activeStage, settingsView, localPipelineIds),
      );
      dom.wbScroll.scrollTop = prevScroll;
    }
  }

  // What the review of `selected` by the settings' reviewers came to, for the redraw check.
  function reviewSayOf(selected) {
    const review = summarizePostFixReview(selected.prPostFixReview ?? selected.postFixReview);
    const found = (selected.prPostFixReview ?? selected.postFixReview)?.findings ?? [];
    return [
      review.label,
      review.findings,
      review.failed,
      review.stopped,
      found.map((each) => [each.id, each.verdict?.word ?? null]),
    ];
  }

  // The two ways to look at a stage that has two, `[{ label, on, pick }]`, or an empty list.
  // Each argument is the mode its map holds, or null for a stage without the choice.
  // `reviewOfBuild` is whether Review's embedded side is the work that built the issue: its own
  // page is then the review, and comes first.
  function stageModes(selected, { plan, planLane = "Gate", review, reviewOfBuild = false, merge }) {
    const choice = (map, id, label, on) => ({
      label,
      on,
      pick() {
        map.set(selected.id, id);
        render();
      },
    });
    if (plan) {
      return [
        choice(ui.planSubModeByItem, "gate", planLane, plan !== "plan"),
        choice(ui.planSubModeByItem, "plan", "Plan", plan === "plan"),
      ];
    }

    if (review && reviewOfBuild) {
      return [
        choice(ui.reviewSubModeByItem, "ci", "Review", review === "ci"),
        choice(ui.reviewSubModeByItem, "embedded", "Work", review !== "ci"),
      ];
    }

    if (review) {
      return [
        choice(ui.reviewSubModeByItem, "embedded", "Review", review !== "ci"),
        choice(ui.reviewSubModeByItem, "ci", "Checks", review === "ci"),
      ];
    }

    if (merge) {
      return [
        choice(ui.mergeSubModeByItem, "checklist", "Merge", merge !== "embedded"),
        choice(ui.mergeSubModeByItem, "embedded", "Work", merge === "embedded"),
      ];
    }

    return [];
  }

  // The item's name between the way back and, for a stage with two ways to look at it, the two.
  function renderItemHead(dom, selected, modes) {
    const tag = laneTag({
      number: selected.number ?? null,
      kind: selected.kind,
      item: selected,
    });
    const where = [selected.repoName, tag].filter(Boolean).join(" ");
    const digest = JSON.stringify([selected.id, selected.title, where, modes]);
    if (digest === ui.headDigest) return;

    ui.headDigest = digest;
    const back = iconButton("chevronLeft", "Timeline (esc)", backToLine);
    back.classList.add("item-back");
    back.dataset.focusKey = "item-back";
    const title = el("h1", "item-title", plainTitle(selected.title));
    title.title = title.textContent;
    title.tabIndex = -1;
    title.dataset.focusKey = "item-title";
    const end = el("div", "item-end");
    if (modes.length > 0) {
      const group = el("div", "segmented");
      group.setAttribute("role", "group");
      group.setAttribute("aria-label", "Show");
      for (const mode of modes) {
        const button = el("button", "segment", mode.label);
        button.type = "button";
        button.dataset.focusKey = `mode:${mode.label}`;
        button.setAttribute("aria-pressed", String(mode.on));
        button.addEventListener("click", mode.pick);
        group.append(button);
      }

      end.append(group);
    }

    end.append(el("span", "item-tag num", where));
    keepFocus(dom.head, () => dom.head.replaceChildren(back, title, end));
  }

  // The row over a pull request's page that says a fix of it is not pushed, and leads to the
  // fix's own thread, where Push is, or back to what the page showed.
  function renderFixNotice(dom, selected, fix) {
    const digest = JSON.stringify([selected.id, fix]);
    if (digest === ui.noticeDigest) return;

    ui.noticeDigest = digest;
    if (!fix) {
      dom.notice.replaceChildren();

      return;
    }

    const row = el("button", `sheet-row is-link ${fix.outdated ? "tone-rest" : "tone-you"}`);
    row.type = "button";
    row.dataset.focusKey = "fix-notice";
    row.dataset.shown = String(fix.shown);
    row.dataset.outdated = String(fix.outdated);
    row.append(
      uiIcon(fix.outdated ? "alertCircle" : "cloud"),
      el("span", "sheet-row-text", fix.text),
    );
    row.append(el("span", "sheet-row-say", fix.shown ? "Back" : "Open"));
    row.title = fix.shown
      ? "Back to what this pull request's page showed"
      : fix.outdated
        ? "Open the fix's thread, to read it or drop it"
        : "Open the fix's thread, where its commits are pushed from";
    row.addEventListener("click", () => {
      ui.fixShownByItem.set(selected.id, { pipelineId: fix.pipelineId, shown: !fix.shown });
      render();
    });
    keepFocus(dom.notice, () => dom.notice.replaceChildren(row));
  }

  function renderNativeStageWorkbench(dom, selected, stage, settingsView, localPipelineIds = null) {
    const show = ({ nodes, acts }) => {
      const inner = el("div", "hub-stage-wb-inner");
      inner.append(...nodes);
      dom.wbScroll.replaceChildren(inner);
      fillItemDock(dom.wbFooter, selected, acts.length > 0 ? acts : [nextButton()]);
    };

    const jumpToStage = (stageId) => selectStageForItem(selected.id, stageId);
    const onFixCi = (prItem, ciLane, fixAction) => {
      if (fixAction.resolveConflicts) {
        void resolveConflictsOf(prItem, ciLane);
        return;
      }
      void startSelected(prItem, ciLane, fixAction.extraInstructions, {
        writablePr: true,
        resolveConflicts: fixAction.resolveConflicts,
      });
    };
    // In Fix mode the main button is that fix already.
    const quickFix = ui.prMode === "fix" ? null : onFixCi;
    const onSwitchRepoPipeline = (pipe) => {
      if (!pipe) return;
      goToPipeline(selected.repoPath, pipe.id, pipe.activeRunId ?? null);
    };

    // Draft Plan track (`draft` / `judge` / `publish`)
    if (selected.kind === "plan") {
      show(
        buildPlanBridgeStage(selected, stage, {
          onOpenPlanSession: (planId) => onOpenPlanSession?.(planId),
        }),
      );

      return;
    }

    const item = selected.hubItem;
    if (!item) {
      show(
        buildStageFallbackCard({
          title: stage?.title || selected.title,
          hint: stage?.headline || "No inline details available for this item.",
        }),
      );

      return;
    }

    const pipe = selected.pipeline ?? item.pipeline ?? null;
    const activePipe = isPipelineActive(pipe);
    // Discarded, it left nothing: its issue reads as never started (#336).
    const laneLeft = pipe && !isItemLaneDiscarded({ ...selected, pipeline: pipe });
    const stopHere = (runId) => void stopElsewhere(selected, runId);

    // A run of another repository's pipeline waits for an answer, which only that
    // repository's page can give (issue #270).
    if (!selected.isActiveRepo && pipe?.waiting && stage?.state === "attention") {
      show(
        buildWaitsElsewhereCard(
          { ...selected, pipeline: pipe },
          () => goToPipeline(selected.repoPath, pipe.id, pipe.waiting.runId),
          answerElsewhere({
            kind: "request",
            repoPath: selected.repoPath,
            repoName: selected.repoName,
            pipelineId: pipe.id,
            runId: pipe.waiting.runId,
          }),
          stopHere,
        ),
      );

      return;
    }

    // Another repository's pipeline stopped or failed at this stage: nothing runs there, and it
    // is retried in place (issue #337).
    if (pipe && endedElsewhere({ ...selected, pipeline: pipe }, stage)) {
      show(
        buildEndedElsewhereCard(
          { ...selected, pipeline: pipe },
          {
            onRetry: startInRepo ? () => void retryElsewhere(selected, pipe) : null,
            onSwitchRepo: () => onSwitchRepoPipeline(pipe),
            onTriage: () => jumpToStage("triage"),
          },
        ),
      );

      return;
    }

    const lane = ui.chosenLane ?? item.recommendedLane;
    const prioMeta = PRIORITY_META[item.priority] ?? PRIORITY_META.P2;
    const tone = prioMeta.tone;

    // Issue Plan stage
    if (stage?.id === "plan") {
      const gate = planGateOf(selected, localPipelineIds);
      const planSubMode = ui.planSubModeByItem.get(selected.id) ?? "gate";
      show(
        buildPlanBridgeStage(selected, stage, {
          hasOpenPr: issueHasOpenPr(item),
          gateElsewhere: Boolean(gate && !gate.here) && planSubMode !== "plan",
          onOpenPlanSession: (planId) => onOpenPlanSession?.(planId),
          onPlanIssue: (hubIt) => onPlanIssue?.(hubIt),
          onSwitchRepo: () => onSwitchRepoPipeline(pipe),
          onReviewGate:
            pipe && !selected.isActiveRepo
              ? answerElsewhere({
                  kind: "gate",
                  repoPath: selected.repoPath,
                  repoName: selected.repoName,
                  pipelineId: pipe.id,
                })
              : null,
          onStop: stopHere,
        }),
      );

      return;
    }

    // Another repository's lane stopped or failed at a stage before this one: nothing reached
    // it, and the way back is to that stage, where Retry is (issue #359). An open pull request,
    // which another may have opened, is still what the Open PR stage shows.
    const endedBefore = pipe ? endedBeforeElsewhere({ ...selected, pipeline: pipe }, stage) : null;
    const showEndedBefore = () =>
      show(
        buildEndedBeforeCard({ ...selected, pipeline: pipe }, stage, endedBefore, {
          // Plan opens on the lane's side, where its Retry is, not on an attached plan.
          onJump: (id) => {
            if (id === "plan") ui.planSubModeByItem.set(selected.id, "gate");
            jumpToStage(id);
          },
        }),
      );

    // Issue Implement stage (only reached natively when no active-repo pipeline is mounted)
    if (stage?.id === "implement") {
      if (endedBefore) {
        showEndedBefore();

        return;
      }

      // A lane done there whose pull request is open is said by the pull request, below.
      const hasPr = Boolean(selected.linkedPrItem) || issueHasOpenPr(item);
      const doneInPr = pipe?.status === "completed" && hasPr;
      if (laneLeft && !doneInPr && !selected.isActiveRepo) {
        show(
          buildRunsElsewhereCard(
            { ...selected, pipeline: pipe },
            {
              onSwitchRepo: () => onSwitchRepoPipeline(pipe),
              onStop: stopHere,
              onTriage: () => jumpToStage("triage"),
            },
          ),
        );

        return;
      }

      if (hasPr) {
        const prNum = selected.linkedPrItem?.number ?? openPrInfo(item)?.number;
        show(
          buildStageFallbackCard({
            icon: "pr",
            title: prNum ? `Built in PR #${prNum}` : "A pull request is open",
            hint: "Its checks and its review are in the next stage.",
            primaryLabel: "Review and CI",
            onPrimary: () => jumpToStage("review_ci"),
            secondaryLabel: "Triage",
            onSecondary: () => jumpToStage("triage"),
          }),
        );

        return;
      }

      show(
        buildStageFallbackCard({
          icon: "bolt",
          title: "Nothing built yet",
          hint: "Pick a lane in Triage and start it there.",
          primaryLabel: "Pick a lane",
          onPrimary: () => jumpToStage("triage"),
        }),
      );

      return;
    }

    // PR Fix stage (only reached natively for non-active-repo pipelines). One that stopped or
    // failed there was said above, with its Retry (issue #360).
    if (stage?.id === "fix") {
      const done = pipe?.status === "completed";
      const decides = pipe?.status === "needsDecision";
      const card = buildStageFallbackCard({
        icon: "bolt",
        title: !pipe
          ? "No fix yet"
          : done
            ? `The fix is done in ${selected.repoName}`
            : decides
              ? `The fix needs your decision in ${selected.repoName}`
              : `The fix runs in ${selected.repoName}`,
        hint: !pipe
          ? "Start one from Review and CI."
          : done
            ? `Pipeline ${pipe.id} is done there. Switch to that repository to see its work.`
            : decides
              ? `Pipeline ${pipe.id} stopped there for your decision. Switch to that repository to decide.`
              : `Pipeline ${pipe.id}. Switch to that repository to follow it and push its commits.`,
        primaryLabel: pipe ? `Switch to ${selected.repoName}` : "Review and CI",
        onPrimary: () => (pipe ? onSwitchRepoPipeline(pipe) : jumpToStage("review_ci")),
      });
      // What runs there is stopped in place, as an issue's Implement stage does (issue #340).
      card.acts.unshift(...stopElsewhereActs({ ...selected, pipeline: pipe }, stopHere));
      show(card);

      return;
    }

    // Issue Open PR stage (reached natively when PR is already open, cross-repo, or upcoming)
    if (stage?.id === "open_pr") {
      const prHub = selected.linkedPrItem;
      const prMeta = prHub ?? openPrInfo(item);
      if (prMeta) {
        show(
          buildStageFallbackCard({
            icon: prMeta.isDraft ? "prDraft" : "pr",
            title: prMeta.number
              ? `PR #${prMeta.number} is open${prMeta.isDraft ? ", a draft" : ""}`
              : "A pull request is open",
            hint: prHub
              ? `${prHub.headRef || "branch"} → ${prHub.baseRef || "main"} · +${prHub.additions} −${prHub.deletions} (${filesLabel(prHub.changedFiles)})`
              : "Its checks and its review are in the next stage.",
            primaryLabel: "Review and CI",
            onPrimary: () => jumpToStage("review_ci"),
            secondaryLabel: prHub ? `Open PR #${prHub.number}` : null,
            onSecondary: prHub ? () => revealItem(prHub) : null,
          }),
        );

        return;
      }

      if (endedBefore) {
        showEndedBefore();

        return;
      }

      // Only work done there is ready for its draft; work under way leads to Build below.
      const threadState = pipe?.threadState ?? null;
      if (
        pipe &&
        !selected.isActiveRepo &&
        pipe.status === "completed" &&
        threadState !== "applied" &&
        threadState !== "discarded"
      ) {
        show(
          buildStageFallbackCard({
            icon: "pr",
            title: `Ready for a pull request in ${selected.repoName}`,
            hint: `Pipeline ${pipe.id} is done. Switch to that repository to open its draft.`,
            primaryLabel: `Switch to ${selected.repoName}`,
            onPrimary: () => onSwitchRepoPipeline(pipe),
          }),
        );

        return;
      }

      show(
        buildStageFallbackCard({
          icon: "pr",
          title: "No pull request yet",
          hint: "When the work is done, its draft is opened from here.",
          primaryLabel: laneLeft ? "See the work" : "Pick a lane",
          onPrimary: () => jumpToStage(laneLeft ? "implement" : "triage"),
        }),
      );

      return;
    }

    // Review & CI stage (native PR Readiness + CI Checks + Launch controls when no embedded run)
    if (stage?.id === "review_ci") {
      const prHub = selected.kind === "pr" ? item : selected.linkedPrItem;
      if (selected.kind !== "pr" && itemHasPr(selected)) {
        const canWork = Boolean(
          availableEmbeddedKeyForStage(selected, stage, { localPipelineIds }),
        );
        const can = reviewStageActions(selected, stage, lane, onFixCi, settingsView, canWork);
        show(buildReviewStage(selected, stage, can));

        return;
      }

      if (!prHub) {
        show(
          buildStageFallbackCard({
            icon: "shieldCheck",
            title: "Nothing to review yet",
            hint: "Checks and reviews show here once a pull request is open.",
            primaryLabel: "Pick a lane",
            onPrimary: () => jumpToStage("triage"),
          }),
        );

        return;
      }

      const prPipe = pipe;
      const prActive = isPipelineActive(prPipe);
      const readiness = buildPrReadiness(prHub, {
        activePipe: prActive,
        lane,
        launching: ui.launching,
        onFixCi: quickFix,
        onMarkReady: markHubPrReady,
        standing: stage.review,
        next: stage.next,
      });
      const options = { onJumpToStage: jumpToStage, isActiveRepo: selected.isActiveRepo };
      const launch = launchActs(prHub, prPipe, prActive, lane, options);

      // Mark ready leads when the stage's headline says so: the launch then stands by it.
      const lead = readiness.acts.find(
        (act) => act.classList.contains("mark-ready") && act.classList.contains("dock-main"),
      );
      if (lead) {
        for (const act of launch) act.classList.remove("is-main", "dock-main", "tone-cyan");
      }

      show({
        nodes: [
          ...readiness.nodes,
          ...buildLaunchWorkbenchSections(prHub, prPipe, prActive, lane, settingsView, options),
        ],
        acts: [...readiness.acts.filter((act) => act !== lead), ...launch, ...(lead ? [lead] : [])],
      });

      return;
    }

    // Merge stage (Merge Readiness Checklist)
    if (stage?.id === "merge") {
      const mergeKey = availableEmbeddedKeyForStage(selected, stage, { localPipelineIds });
      show(
        buildMergeChecklistStage(selected, {
          launching: ui.launching,
          canOpenEmbedded: Boolean(mergeKey),
          merge: stageMerge(selected, mergeKey),
          onMarkReady: markHubPrReady,
          onReview: () => jumpToStage("review_ci"),
          onFixConflicts: (prHub) => {
            void resolveConflictsOf(prHub, lane);
          },
          onOpenEmbeddedControls: () => {
            ui.mergeSubModeByItem.set(selected.id, "embedded");
            render();
          },
          onSwitchRepo: () => onSwitchRepoPipeline(pipe),
        }),
      );

      return;
    }

    // Triage: how much care it needs, then what there is to know, behind an icon each.
    const options = { onJumpToStage: jumpToStage, isActiveRepo: selected.isActiveRepo };
    const readiness = buildPrReadiness(item, {
      activePipe,
      lane,
      launching: ui.launching,
      onFixCi: quickFix,
      onMarkReady: markHubPrReady,
      standing: reviewStandingOf(selected),
    });
    const last = buildLastRun(item, pipe, activePipe, { selected, ...options });
    show({
      nodes: [
        ...readiness.nodes.slice(0, 1),
        ...(last ? [last] : []),
        ...buildLaunchWorkbenchSections(item, pipe, activePipe, lane, settingsView, options),
        ...peekRow(triagePeeks(item, pipe, activePipe, tone), ui.triagePeek, (key) => {
          ui.triagePeek = key;
          ui.wbDigest = null;
          render();
        }),
      ],
      acts: [...readiness.acts, ...launchActs(item, pipe, activePipe, lane, options)],
    });
  }

  // The merge of item `selected`'s pull request from its Merge stage, by the work of runs key
  // `key` (`availableEmbeddedKeyForStage`): the thread's own merge (runs-view.js,
  // `mergeThread`), its refusal kept to be shown in place. Null with no such work.
  // A refusal is told only while the thread stands as it did when it was refused: pushed,
  // marked ready or moved on since, its reason may be gone.
  function stageMerge(selected, key) {
    if (!selected.isActiveRepo) return elsewhereMerge(selected);

    const id = threadIdOfKey(key);
    const runsMain = getRunsMain?.() ?? null;
    if (!id || !runsMain?.mergeThread) return null;

    const record = threadOfKey(key);
    const refused = (message) => {
      ui.mergeRefusedByItem.set(selected.id, { message, at: mergeStandOf(threadOfKey(key)) });
      render();
    };
    const kept = ui.mergeRefusedByItem.get(selected.id);
    if (kept && kept.at !== mergeStandOf(record)) ui.mergeRefusedByItem.delete(selected.id);

    return {
      id,
      record,
      failure: ui.mergeRefusedByItem.get(selected.id)?.message ?? "",
      run: () => {
        if (ui.mergeRefusedByItem.delete(selected.id)) render();
        // A run id is its repository's own: another project opened since this was drawn
        // could hold a thread of the same id, and its pull request is not this one.
        const open = getActiveRepoPath?.() ?? null;
        if (selected.repoPath && open && selected.repoPath !== open) {
          refused(`${selected.repoName ?? "Its repository"} is no longer the open project`);

          return Promise.resolve();
        }

        return runsMain.mergeThread(id, refused);
      },
    };
  }

  // Where the record of thread `id` of the repository at `repoPath` is kept in
  // `ui.elsewhereThreads`: ids are each repository's own.
  function elsewhereAt(repoPath, id) {
    return `${repoPath}\n${id}`;
  }

  // The record of the thread that merges item `selected`'s pull request in a repository that
  // is not open, as last read there, or null.
  function elsewhereRecordOf(selected) {
    if (selected?.isActiveRepo) return null;
    const id = elsewhereMergeId(selected);
    return id ? (ui.elsewhereThreads.get(elsewhereAt(selected.repoPath, id)) ?? null) : null;
  }

  // The merge of item `selected`'s pull request when its repository is not the open one (issue
  // #311), as `stageMerge`: sent to that repository's runner by its path and the thread's id
  // (`repoRoute`), the open project left as it is, which refuses it as it refuses the open
  // project's (commits not pushed, the pull request not open, work under way, its head moved).
  // Null when no thread of this Postil there merges it (`elsewhereMergeId`).
  function elsewhereMerge(selected) {
    const id = elsewhereMergeId(selected);
    if (!id) return null;

    const { repoPath } = selected;
    const at = elsewhereAt(repoPath, id);

    // What a refusal hangs on there: the pull request as the pipelines' summaries say it.
    const stand = () =>
      JSON.stringify(
        [selected.pipeline, selected.openedBy, selected.prReviewPipeline].map(
          (pipe) => pipe?.pullRequest ?? null,
        ),
      );
    const kept = ui.mergeRefusedByItem.get(selected.id);
    if (kept && kept.at !== stand()) ui.mergeRefusedByItem.delete(selected.id);

    return {
      id,
      record: ui.elsewhereThreads.get(at) ?? null,
      failure: ui.mergeRefusedByItem.get(selected.id)?.message ?? "",
      run: async () => {
        ui.mergeRefusedByItem.delete(selected.id);
        // Under way from the click: the stage's Merge waits, as the thread's does.
        ui.elsewhereThreads.set(at, { id, pullRequestWork: { kind: "updating" } });
        render();
        try {
          await fetchText(repoRoute("api/thread/pr/merge", repoPath), {
            method: "POST",
            body: JSON.stringify({ thread: id, method: "merge", cleanup: true }),
          });
        } catch (error) {
          ui.elsewhereThreads.delete(at);
          ui.mergeRefusedByItem.set(selected.id, {
            message: String(error?.message ?? error),
            at: stand(),
          });
          render();

          return;
        }

        await followElsewhereThread(repoPath, id);
        refreshInBackground();
      },
    };
  }

  // Reads the record of thread `id` of the repository at `repoPath` there until its pull
  // request work is done: kept while it is under way, or once it failed, to say so; dropped
  // once done, as the Hub then says how the pull request stands.
  async function followElsewhereThread(repoPath, id) {
    const at = elsewhereAt(repoPath, id);
    const deadline = Date.now() + ELSEWHERE_FOLLOW_MS;
    while (Date.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, ELSEWHERE_POLL_MS));
      let record = null;
      try {
        const route = `api/thread?id=${encodeURIComponent(id)}`;
        record = await fetchJson(repoRoute(route, repoPath));
      } catch {
        break;
      }

      const work = record?.pullRequestWork ?? null;
      if (work && work.kind !== "failed") {
        ui.elsewhereThreads.set(at, record);
        continue;
      }

      if (work) ui.elsewhereThreads.set(at, record);
      else ui.elsewhereThreads.delete(at);
      render();

      return;
    }

    ui.elsewhereThreads.delete(at);
    render();
  }

  // What a merge refused for thread record `record` hangs on: its tip, what its pull request
  // was last pushed at, and whether that is a draft or open.
  function mergeStandOf(record) {
    const pr = record?.pullRequest;
    return JSON.stringify([
      record?.tip ?? null,
      pr?.lastPushed ?? null,
      pr?.isDraft ?? null,
      pr?.state ?? null,
    ]);
  }

  // The thread of runs key `key` (`pipeline:R1` or `thread:R1`, a pipeline's thread being its
  // first run), by its id, and its record as the runs store last read it.
  function threadIdOfKey(key) {
    return /^(?:pipeline|thread):(.+)$/.exec(key ?? "")?.[1] ?? null;
  }

  function threadOfKey(key) {
    const id = threadIdOfKey(key);
    return id ? ((getThreads?.() ?? {})[id] ?? null) : null;
  }

  // What the Review stage `stage` of issue `selected` can do (`buildReviewStage`). The thread
  // that built the issue speaks for the pull request only when that is the one it opened: the
  // Hub links an issue to any pull request that names it. A review by the settings' reviewers
  // needs them, and that work here, done and still at hand; otherwise the review is started
  // from the pull request's own item, in a lane. `canWork` is whether the stage has a Work side.
  function reviewStageActions(selected, stage, lane, onFixCi, settingsView, canWork) {
    const jump = (stageId) => () => selectStageForItem(selected.id, stageId);
    const prHub = selected.linkedPrItem ?? null;
    const pipe = selected.pipeline ?? null;
    const thread = selected.thread ?? null;
    const runsMain = getRunsMain?.() ?? null;
    const opened = Number(prNumberOf(thread?.pullRequest?.url)) || null;
    const ownPr = !prHub || opened === prHub.number;
    const here =
      ownPr && selected.isActiveRepo && pipe?.id && !pipe.runsElsewhere && thread?.id === pipe.id;
    const atHand = here && thread.mode !== "read" && ["open", "evicted"].includes(thread.state);
    const reviewers = settingsView?.settings?.reviewers ?? [];
    const canReview =
      atHand &&
      reviewers.length > 0 &&
      pipe.status === "completed" &&
      pipe.implementRunId &&
      runsMain?.startReview;
    const hasReview = Boolean(selected.postFixReview);
    const showWork = (key) => {
      ui.reviewSubModeByItem.set(selected.id, "embedded");
      render();
      if (key) getRunsMain?.()?.selectKey?.(key);
    };
    const markThreadReady = (button) => {
      button.disabled = true;
      void runsMain.markThreadReady(thread.id).finally(() => {
        ui.wbDigest = null;
        render();
      });
    };

    // Starting holds until the review shows as running: the request returns before its run
    // is known here, and a second click would start a second review.
    if (ui.reviewStarting === selected.id && stage?.review?.state === "live") {
      ui.reviewStarting = null;
    }

    const startedOrNot = () => {
      if (ui.reviewStarting !== selected.id) return;

      ui.reviewStarting = null;
      ui.wbDigest = null;
      render();
    };

    return {
      lane,
      launching: ui.launching,
      starting: ui.reviewStarting === selected.id,
      onFixCi,
      onMarkReady: prHub
        ? (button) => markHubPrReady(prHub, button)
        : atHand && runsMain?.markThreadReady
          ? markThreadReady
          : null,
      onReview: canReview
        ? () => {
            if (ui.reviewStarting) return;

            ui.reviewStarting = selected.id;
            render();
            void Promise.resolve(runsMain.startReview(pipe.id)).then(
              () => setTimeout(startedOrNot, REVIEW_START_WAIT_MS),
              startedOrNot,
            );
          }
        : null,
      onOpenReview: here && hasReview ? () => showWork(`thread:${pipe.id}:review`) : null,
      // Its Review stage is where a review of it starts, whatever stage it is at (#246).
      onReviewPr: prHub ? () => revealItem(prHub, "review_ci") : null,
      onChanges:
        here && pipe.implementRunId && runsMain?.showChangesOf
          ? () => runsMain.showChangesOf(pipe.id)
          : null,
      onOpenPr: prHub ? () => revealItem(prHub) : null,
      onOpenWork: canWork ? () => showWork(null) : null,
      onMerge: stage?.next === "merge" ? jump("merge") : null,
    };
  }

  // What there is to know before the work starts.
  function triagePeeks(item, pipe, activePipe, tone) {
    const peeks = [
      {
        key: "about",
        icon: item.kind === "pullRequest" ? "pr" : "issue",
        label: item.kind === "pullRequest" ? "The pull request" : "The issue",
        draw: () => buildAbout(item),
      },
      {
        key: "why",
        icon: "compass",
        label: "Why this lane and priority",
        draw: () => buildTriageEvalSection(item, pipe, activePipe, tone),
      },
    ];
    if (item.memories?.length) {
      const draw = () => {
        const list = el("div", "hub-mem-list");
        for (const hit of item.memories) {
          const card = el("div", "hub-mem-hit");
          card.append(
            el("span", "hub-mem-id", hit.id),
            fillInlineMarkdown(el("span"), hit.summary, { files: false }),
          );
          list.append(card);
        }
        return list;
      };
      peeks.push({ key: "memory", icon: "database", label: "What the team remembers", draw });
    }

    if (item.affectedComponents?.length) {
      const draw = () => {
        const chips = el("div", "hub-chip-row");
        for (const comp of item.affectedComponents) chips.append(el("span", "hub-map-chip", comp));
        return chips;
      };
      peeks.push({ key: "parts", icon: "layers", label: "Parts it touches", draw });
    }

    return peeks;
  }

  function buildAbout(item) {
    const about = el("div", "about");
    const facts = el("div", "about-facts");
    facts.append(el("span", "hub-label-chip", item.priority));
    for (const label of (item.labels ?? []).slice(0, 4)) {
      facts.append(el("span", "hub-label-chip", label));
    }

    if (item.kind === "pullRequest") {
      if (item.isFork) facts.append(el("span", "hub-label-chip", "Fork"));
      for (const { issue, closes } of linkedOpenIssuesForPr(item)) {
        const label = `${closes ? "Closes" : "Issue"} #${issue.number}`;
        const open = pill(label, () => revealItem(issue), { icon: "issue" });
        open.title = issue.title;
        facts.append(open);
      }

      const size = `+${item.additions} −${item.deletions} · ${filesLabel(item.changedFiles)}`;
      const branches = [item.headRef || "head", item.baseRef || "base"].join(" → ");
      facts.append(el("span", "num", size), el("code", "", branches));
    }

    const by = [item.author ? `@${item.author}` : "", formatAge(item.updatedAt)];
    facts.append(el("span", "about-by", by.filter(Boolean).join(" · ")));
    const body = el("div", "hub-insp-desc hub-prose");
    if (item.body?.trim()) {
      fillMarkdown(body, item.body.trim().slice(0, 12000), { files: false });
    } else {
      body.append(el("p", "hub-doc-empty", "Nothing written."));
    }

    about.append(facts, body);

    return about;
  }

  // The row over the lanes that says how the last try at it ended, or null.
  function buildLastRun(item, pipe, activePipe, { selected, onJumpToStage, isActiveRepo }) {
    const row = (tone, text, detail, act) => {
      const line = el("div", `row-card row-line tone-${tone}`);
      const end = el("span", "row-end");
      end.append(el("span", "num", detail), ...[act ?? []].flat());
      line.append(uiIcon("bolt"), el("span", "row-name", text), end);

      return line;
    };
    if (pipe && !activePipe) {
      const { summaryText, pr, linkedOpenPr, threadState, readyWritablePr, readyForAction } =
        lastRunSummary(item, pipe, selected);
      const needsDecisionCallout = pipe.status === "needsDecision";
      const btnLabel = needsDecisionCallout
        ? "Answer Decision"
        : readyWritablePr
          ? "Review & Push"
          : readyForAction && item.kind === "issue"
            ? "Review & Open PR"
            : readyForAction && item.kind === "pullRequest"
              ? "Review & Submit"
              : "Open Pipeline";
      const view = () => {
        if (isActiveRepo && onJumpToStage) {
          const targetStage =
            item.kind === "pullRequest"
              ? pipe.writablePr
                ? "fix"
                : "review_ci"
              : pr || linkedOpenPr
                ? "review_ci"
                : pipe.status === "completed" && threadState === "open"
                  ? "open_pr"
                  : "implement";
          onJumpToStage(targetStage);
        } else {
          goToPipeline(item.repoPath, pipe.id, null);
        }
      };

      // A failed or stopped pipeline of another repository is retried in its runner, the
      // open project left as it is (issue #301).
      const retryHere =
        !isActiveRepo &&
        startInRepo &&
        (pipe.status === "failed" || pipe.status === "stopped") &&
        canRetryPipeline(pipe, threadState);
      const acts = [pill(btnLabel, view, { key: "last-run" })];
      if (retryHere) {
        acts.unshift(
          pill("Retry", () => void retryElsewhere(item, pipe), {
            key: "last-run-retry",
            icon: "refresh",
          }),
        );
      }

      return row(
        needsDecisionCallout ? "you" : (PIPE_TONE[pipe.status] ?? "rest"),
        summaryText,
        pipe.id,
        acts,
      );
    }

    if (!pipe && item.kind === "issue" && item.linkedPr) {
      const pr = item.linkedPr;
      const linkedItem = (ui.data?.items ?? []).find(
        (each) =>
          each.kind === "pullRequest" &&
          each.repoPath === item.repoPath &&
          each.number === pr.number,
      );

      return row(
        "done",
        `PR #${pr.number} is open`,
        pr.isDraft ? "draft" : "",
        linkedItem ? pill("Open", () => revealItem(linkedItem), { key: "last-run" }) : null,
      );
    }

    return null;
  }

  function buildTriageEvalSection(item, pipe, activePipe, tone) {
    // Compact AI Assessment Brief (score bar + relevance + summary + icon-only re-evaluate)
    const triageSec = el("section", "hub-wb-section hub-eval-brief");
    const evalCard = el("div", `hub-eval-card tone-${tone}`);
    const evalTop = el("div", "hub-eval-top");
    const score = Math.max(0, Math.min(100, item.priorityScore ?? 0));
    const scoreWrap = el("span", `hub-eval-score tone-${tone}`);
    scoreWrap.title = `Priority score: ${score}/100`;
    scoreWrap.setAttribute("aria-label", `Priority score ${score} out of 100`);
    const scoreTrack = el("span", "hub-score-track");
    const scoreFill = el("span", `hub-score-fill tone-${tone}`);
    scoreFill.style.width = `${score}%`;
    scoreTrack.append(scoreFill);
    scoreWrap.append(scoreTrack, el("span", "", `${score}`));

    const evalBtn = el("button", "icon-button hub-eval-icon-btn");
    evalBtn.type = "button";
    evalBtn.dataset.focusKey = "evaluate";
    const evalBusy = ui.evaluatingKey === itemKey(item) || Boolean(item.aiEvaluating);
    const hasReadyPr = issueHasReadyPr(item);
    evalBtn.disabled = evalBusy || activePipe;
    const evalLabel = evalBusy ? "Evaluating…" : "Re-evaluate";
    evalBtn.setAttribute("aria-label", evalLabel);
    evalBtn.title = activePipe
      ? `Locked while ${pipe.id} is in progress`
      : hasReadyPr
        ? "Auto-evaluation paused while a PR is open — click to re-evaluate manually"
        : "Re-evaluate relevance, priority & lane";
    evalBtn.append(uiIcon("refresh", evalBusy ? "spinning" : ""));
    evalBtn.addEventListener("click", () => void reEvaluate(item));

    const evalRight = el("div", "hub-eval-top-right");
    evalRight.append(scoreWrap, evalBtn);
    evalTop.append(el("span", "hub-insp-text", sentenceCase(item.priorityReason)), evalRight);
    evalCard.append(evalTop);
    if (item.laneReason) evalCard.append(el("p", "hub-insp-hint", item.laneReason));

    const aiEval = item.aiEvaluation ?? null;
    if (aiEval) {
      const relMeta = {
        relevant: ["Relevant", "tone-done"],
        possiblyFixed: ["Possibly fixed", "tone-attention"],
        irrelevant: ["Irrelevant", "tone-muted"],
        needsRescoping: ["Needs rescoping", "tone-note"],
      }[aiEval.relevance] ?? [aiEval.relevance, "tone-muted"];
      const aiRow = el("div", "hub-ai-eval-head");
      const metaParts = [
        aiEval.agent ? `Evaluated by ${aiEval.agent}` : null,
        formatAge(aiEval.evaluatedAt) || null,
      ].filter(Boolean);
      aiRow.append(
        el("span", `hub-ai-rel ${relMeta[1]}`, relMeta[0]),
        el("span", "hub-ai-eval-meta", metaParts.join(" · ")),
      );
      evalCard.append(aiRow);
      if (aiEval.summary) {
        evalCard.append(el("p", "hub-ai-eval-summary", aiEval.summary));
      }

      const repeats = duplicateNote(item, ui.data?.items);
      if (repeats) evalCard.append(el("p", "hub-insp-hint hub-ai-duplicate", repeats));
      if (aiEval.considerations?.length) {
        const list = el("ul", "hub-ai-considerations");
        for (const note of aiEval.considerations) {
          list.append(el("li", "", note));
        }
        evalCard.append(list);
      }

      if (
        item.kind === "issue" &&
        (aiEval.relevance === "possiblyFixed" || aiEval.relevance === "irrelevant")
      ) {
        const closeBar = el("div", "hub-ai-close-bar");
        const closePrompt =
          aiEval.relevance === "possiblyFixed"
            ? "Already fixed in the repository?"
            : "No longer applicable?";
        closeBar.append(el("span", "hub-ai-close-label", closePrompt));
        const closeIssueBtn = el("button", "button hub-ai-close-btn", "Close Issue & Comment…");
        closeIssueBtn.type = "button";
        closeIssueBtn.dataset.focusKey = "close-issue";
        closeIssueBtn.disabled = activePipe || ui.launching || !ui.data?.ghAvailable;
        closeIssueBtn.title = activePipe
          ? `Locked while ${pipe.id} is in progress`
          : ui.launching
            ? "Locked while a lane launch is in progress"
            : !ui.data?.ghAvailable
              ? "Install and sign in to GitHub CLI (`gh`) to close issues"
              : `Close #${item.number} on GitHub with an explanatory comment`;
        closeIssueBtn.addEventListener("click", () => openCloseIssueDialog(item));
        closeBar.append(closeIssueBtn);
        evalCard.append(closeBar);
      }
    }

    if (item.aiEvaluating) {
      const progress = el("div", "hub-ai-eval-progress");
      progress.append(
        uiIcon("refresh", "hub-meta-icon spinning"),
        el(
          "span",
          "",
          aiEval
            ? "Re-evaluating relevance & priority against the repository…"
            : "Evaluating relevance & priority against the repository…",
        ),
      );
      evalCard.append(progress);
    } else if (item.aiEvalError) {
      const errRow = el("p", "hub-ai-eval-error", `Last AI evaluation failed: ${item.aiEvalError}`);
      evalCard.append(errRow);
    }

    triageSec.append(evalCard);

    return triageSec;
  }

  // The steps of a lane as icons, for its card.
  function lanePath(lane, kind) {
    if (lane === "custom") return ["sliders"];

    const check = "shieldCheck";
    if (kind === "pullRequest") {
      return { easy: [check], middle: [check, check], hard: [check, check, "scale"] }[lane];
    }

    const hard = ["plan", "scale", "bolt", check, check, "scale"];

    return { easy: ["bolt"], middle: ["bolt", check, "scale"], hard }[lane];
  }

  function buildLaunchWorkbenchSections(
    item,
    pipe,
    activePipe,
    lane,
    settingsView,
    { onJumpToStage, isActiveRepo },
  ) {
    const sections = [];
    const wbBody = {
      append: (...nodes) => sections.push(...nodes),
    };

    const issuePr = !activePipe && issueHasOpenPr(item) ? openPrInfo(item) : null;

    if (activePipe) {
      const current = pipe.stages?.[pipe.currentStage];
      const waits = pipe.status === "awaitingGate";
      const end = [];
      if (waits) {
        const discardKey = `${item.repoPath}\n${pipe.id}`;
        const discard = () => {
          ui.discarding.add(discardKey);
          render();
          void discardGate(item, pipe).then((ok) => {
            ui.discarding.delete(discardKey);
            if (!ok) render();
          });
        };
        end.push(
          holdButton("trash", "Discard the plan", discard, {
            key: `discard-gate:${pipe.id}`,
            disabled: ui.discarding.has(discardKey),
            // Armed by the repository and the plan, and a double click is not two, as at the
            // open project's gate.
            ...confirmOf.gateDiscard(item.repoPath, pipe.id, {
              plan: pipe.stages?.find((stage) => stage.kind === "plan")?.runId,
            }),
          }),
        );
      }

      const jump = (kind) => {
        if (item.kind === "pullRequest") return pipe.writablePr ? "fix" : "review_ci";
        return kind === "plan" || kind === "planJudge" ? "plan" : "implement";
      };
      const stages = el("div", "runs-stage-stepper");
      for (const stage of pipe.stages ?? []) {
        const toneName = { completed: "done", running: "work", failed: "fail" }[stage.status];
        const button = pill(stage.label, () => {
          if (isActiveRepo && onJumpToStage) onJumpToStage(jump(stage.kind));
          else goToPipeline(item.repoPath, pipe.id, stage.runId);
        });
        button.classList.add(`tone-${toneName ?? "rest"}`);
        button.disabled = !stage.runId;
        button.title = `${stage.label}: ${stageWho(stage, stage.effortRan?.level)}, ${stage.status}`;
        button.setAttribute("aria-label", `${stage.label}, ${stage.status}`);
        const logo = agentLogoIcon(stage.agent);
        if (logo) button.prepend(logo);
        stages.append(button);
      }

      return [
        hero({
          tone: waits ? "you" : "work",
          icon: waits ? "plan" : "bolt",
          agent: current?.agent,
          title: waits ? "The plan waits for you" : (current?.label ?? "Starting"),
          sub: [`${laneLabel(pipe.lane)} lane`, pipe.id],
          end,
          busy: !waits,
        }),
        stages,
      ];
    }

    if (issuePr) {
      const name = issuePr.number ? `PR #${issuePr.number}` : "A pull request";

      return [
        hero({
          tone: "done",
          icon: issuePr.isDraft ? "prDraft" : "pr",
          title: `${name} is ${issuePr.state === "merged" ? "merged" : "open"}`,
          sub: issuePr.isDraft ? "Draft" : [],
        }),
      ];
    }

    {
      // Compact Factory Execution Strip: PR Mode (if PR) + 1-row icon Lane Bar + inline Stages.
      const factorySec = el("section", "lanes");
      const controlsRowTop = el("div", "lane-controls");

      if (item.kind === "pullRequest") {
        const modeGroup = el("div", "mode-pills");
        const prModes = [
          { id: "review", label: "Review", icon: "shieldCheck" },
          { id: "fix", label: "Fix", icon: "bolt", disabled: Boolean(item.isFork) },
        ];
        for (const m of prModes) {
          const active = ui.prMode === m.id;
          const opt = el("button", "pill");
          opt.type = "button";
          opt.disabled = Boolean(m.disabled);
          if (m.disabled) opt.title = "Fork PRs can only be reviewed read-only";
          opt.dataset.focusKey = `pr-mode:${m.id}`;
          opt.setAttribute("aria-pressed", String(active));
          opt.append(uiIcon(m.icon), el("span", "", m.label));
          opt.addEventListener("click", () => {
            if (ui.prMode === m.id) return;

            applyLaneState(switchPrMode(ui, m.id, item.recommendedLane), { userEdit: true });
            retryFailedPreview();
            render();
          });
          modeGroup.append(opt);
        }

        controlsRowTop.append(modeGroup);
      }

      const laneBar = el("div", "lane-cards");
      laneBar.setAttribute("role", "group");
      laneBar.setAttribute("aria-label", "Execution lane");
      const summaryKind = item.kind === "pullRequest" && ui.prMode === "fix" ? "issue" : item.kind;
      for (const candidate of LANES) {
        const active = lane === candidate;
        const rec = item.recommendedLane === candidate;
        const opt = el("button", "lane-card");
        opt.type = "button";
        opt.dataset.focusKey = `lane:${candidate}`;
        opt.setAttribute("aria-pressed", String(active));
        const desc = laneSummary(candidate, summaryKind);
        opt.title = rec
          ? `${laneLabel(candidate)} Lane (Recommended) — ${desc}`
          : `${laneLabel(candidate)} Lane — ${desc}`;
        const path = el("span", "lane-path");
        path.setAttribute("aria-hidden", "true");
        for (const icon of lanePath(candidate, summaryKind)) {
          const step = el("span", "lane-step");
          step.append(uiIcon(icon));
          path.append(step);
        }

        const name = el("strong", "lane-name", laneLabel(candidate));
        if (rec) name.append(uiIcon("sparkles", "lane-rec"));
        opt.append(path, name, el("span", "lane-says", LANE_SAYS[summaryKind]?.[candidate] ?? ""));
        opt.addEventListener("click", () => {
          applyLaneState(
            selectLaneOption(ui, candidate, item.recommendedLane, ui.stagePreview?.stages ?? null),
            { userEdit: true },
          );
          if (candidate !== "custom") retryFailedPreview();
          render();
        });
        laneBar.append(opt);
      }

      controlsRowTop.append(laneBar);
      factorySec.append(controlsRowTop);

      // Compact 1-line Stage Preview + inline Gate switch + Customize icon button.
      const stages = activeStages();
      const enabledAgents = settingsView?.settings?.enabledAgents ?? [];
      if (ui.stagePreviewError && !ui.customStages) {
        const errWrap = el("div", "row-card team-row");
        errWrap.append(el("span", "hub-roster-error", ui.stagePreviewError));
        const cfg = el("button", "button", "Models…");
        cfg.type = "button";
        cfg.addEventListener("click", () => openSettings("models"));
        errWrap.append(cfg);
        factorySec.append(errWrap);
      } else if (stages) {
        const showCards = lane === "custom" || ui.rosterExpanded;
        const inlineBar = el("div", "row-card team-row");
        const customize = () => {
          if (lane === "custom") return;
          ui.rosterExpanded = !ui.rosterExpanded;
          render();
        };
        const chain = el("div", "beads");
        chain.setAttribute("role", "group");
        chain.setAttribute("aria-label", "Who does what");
        for (const [index, st] of stages.entries()) {
          const bead = el("button", "bead");
          bead.type = "button";
          bead.title = `${st.label}: ${stageWho(st, st.effort)}`;
          bead.setAttribute("aria-label", bead.title);
          bead.dataset.focusKey = `team:${index}`;
          bead.append(agentLogoIcon(st.agent) ?? uiIcon("bolt"));
          bead.addEventListener("click", customize);
          chain.append(bead);
        }

        inlineBar.append(chain);
        const author = reviewAuthorNote(item, lane, ui.prMode, ui.stagePreview, ui.customStages);
        if (author) inlineBar.append(el("span", "team-author", author));

        const inlineRight = el("div", "row-end");
        if (
          hasPlanJudge(lane, stages, ui.baseLane) &&
          (item.kind === "issue" || ui.prMode === "fix")
        ) {
          const gateWrap = el("span", "team-gate");
          gateWrap.title = "Pause for plan approval before implementing";
          const gateSwitch = toggleSwitch(
            "hub-hard-human-gate",
            ui.humanGate,
            () => {
              ui.humanGate = !ui.humanGate;
              render();
            },
            { label: "Pause for plan approval before implementing" },
          );
          gateWrap.append(el("span", "", "Plan Gate"), gateSwitch);
          inlineRight.append(gateWrap);
        }

        if (lane === "custom") {
          const resetBtn = el("button", "icon-button");
          resetBtn.type = "button";
          resetBtn.dataset.focusKey = "roster-reset";
          resetBtn.setAttribute("aria-label", "Reset custom stages");
          resetBtn.title = `Reset to ${laneLabel(ui.baseLane ?? item.recommendedLane)} Lane defaults`;
          resetBtn.append(uiIcon("refresh"));
          resetBtn.addEventListener("click", () => {
            applyLaneState(resetCustomLane(ui, item.recommendedLane), { userEdit: true });
            render();
          });
          inlineRight.append(resetBtn);
        } else {
          const toggleRosterBtn = iconButton("sliders", "Agents and models", customize, {
            key: "roster-toggle",
          });
          toggleRosterBtn.setAttribute("aria-expanded", String(showCards));
          inlineRight.append(toggleRosterBtn);
        }

        inlineBar.append(inlineRight);
        factorySec.append(inlineBar);

        if (showCards) {
          const stageList = el("div", "row-card team-roster");
          for (const [idx, st] of stages.entries()) {
            const card = el("div", "row-line team-member");
            const name = el("span", "row-name", st.label);
            name.title = st.label;
            const controlsRow = el("div", "row-end hub-wb-stage-controls");
            const agentChoices = enabledAgents.includes(st.agent)
              ? enabledAgents
              : [st.agent, ...enabledAgents];
            const agentSelect = selectBox(
              `hub-stage-${idx}-agent`,
              `Agent for ${st.label}`,
              agentChoices.map((name) => [name, name]),
              st.agent,
              (chosen) => editStage(idx, { agent: chosen, model: null }, item.recommendedLane),
            );
            const agentCell = el("span", "slot-agent hub-stage-agent");
            const logo = agentLogoIcon(st.agent);
            if (logo) agentCell.append(logo);
            agentCell.append(picker(agentSelect));

            const modelCell = modelSelect(
              `hub-stage-${idx}-model`,
              { name: st.agent, model: st.model ?? null },
              models.models[st.agent],
              (chosen) => editStage(idx, { model: chosen }, item.recommendedLane),
              { of: `stage ${idx + 1}` },
            );

            const effortCell = effortSelect(
              `hub-stage-${idx}-effort`,
              { name: st.agent, model: st.model ?? null, effort: st.effort ?? null },
              models.models[st.agent],
              stageWord(settingsView?.settings, st),
              (effort) => editStage(idx, { effort }, item.recommendedLane),
              { of: `stage ${idx + 1}` },
            );

            controlsRow.append(agentCell, modelCell, effortCell);
            card.append(el("span", "row-number num", `${idx + 1}`), name, controlsRow);
            stageList.append(card);
          }
          factorySec.append(stageList);
        }
      } else {
        factorySec.append(el("div", "hub-insp-hint", "Loading stages…"));
      }

      wbBody.append(factorySec);
    }

    return sections;
  }

  // The dock's actions for starting work on `item`, the main one last.
  function launchActs(item, pipe, activePipe, lane, { onJumpToStage, isActiveRepo }) {
    const issuePr = !activePipe && issueHasOpenPr(item) ? openPrInfo(item) : null;
    const linkedPrHubItem =
      issuePr?.number != null
        ? (ui.data?.items ?? []).find(
            (each) =>
              each.kind === "pullRequest" &&
              each.repoPath === item.repoPath &&
              each.number === issuePr.number,
          )
        : null;
    const acts = [];
    if (activePipe) {
      const goBtn = el("button", "pill dock-main is-main");
      goBtn.type = "button";
      goBtn.append(
        uiIcon(pipe.status === "awaitingGate" ? "plan" : "activity"),
        el(
          "span",
          "",
          pipe.status === "awaitingGate"
            ? `Review Plan Gate (${pipe.id})`
            : `Open Run (${pipe.id})`,
        ),
      );
      goBtn.addEventListener("click", () => {
        if (isActiveRepo && onJumpToStage) {
          const targetStage =
            item.kind === "pullRequest"
              ? pipe.writablePr
                ? "fix"
                : "review_ci"
              : issueStageOfPipeline(pipe);
          onJumpToStage(targetStage);
        } else {
          goToActive(item, pipe);
        }
      });

      // Another repository's run is stopped in place, as on its Implement stage (issue #340).
      const there = { repoPath: item.repoPath, isActiveRepo, pipeline: pipe };
      acts.push(...stopElsewhereActs(there, (runId) => void stopElsewhere(item, runId)), goBtn);
    } else if (issuePr) {
      const prLabel = issuePr.number ? `PR #${issuePr.number}` : "Pull Request";
      if (pipe) {
        const pipeBtn = el("button", "pill");
        pipeBtn.type = "button";
        pipeBtn.append(uiIcon("terminal"), el("span", "", pipe.id));
        pipeBtn.title = `Open pipeline ${pipe.id}`;
        pipeBtn.addEventListener("click", () => {
          if (isActiveRepo && onJumpToStage) onJumpToStage("implement");
          else goToPipeline(item.repoPath, pipe.id, null);
        });
        acts.push(pipeBtn);
      }
      if (linkedPrHubItem) {
        const openPrBtn = el("button", "pill dock-main is-main tone-cyan");
        openPrBtn.type = "button";
        openPrBtn.append(uiIcon("pr"), el("span", "", `Open ${prLabel}`));
        openPrBtn.addEventListener("click", () => revealItem(linkedPrHubItem));
        acts.push(openPrBtn);
      } else if (webUrl(issuePr.url)) {
        const ghPrLink = el("a", "pill dock-main is-main tone-cyan");
        ghPrLink.href = webUrl(issuePr.url);
        ghPrLink.rel = "noopener noreferrer";
        ghPrLink.append(uiIcon("externalLink"), el("span", "", `View ${prLabel}`));
        acts.push(ghPrLink);
      }
    } else {
      if (item.kind === "issue" && onPlanIssue) {
        const existingPlan = findPlanForIssue?.(item.repoPath, item.number);
        const planBtn = el("button", "pill");
        planBtn.type = "button";
        planBtn.title = existingPlan
          ? `Open planning session ${existingPlan.id} for #${item.number}`
          : `Collaborate on an architecture plan before implementing #${item.number}`;
        planBtn.append(uiIcon("plan"), el("span", "", existingPlan ? "Open Plan" : "Plan"));
        planBtn.addEventListener("click", () => onPlanIssue(item));
        acts.push(planBtn);
      }

      // A blocked issue is not recommended to start: its button is no main one, and says it
      // starts anyway, beside a link to what blocks it (#296).
      const blocked = blockerOf(item);
      if (blocked) acts.push(blockedLink(blocked));
      const verb =
        item.kind === "pullRequest"
          ? ui.prMode === "fix"
            ? "Fix PR"
            : "Review PR"
          : blocked
            ? "Start anyway"
            : "Implement";
      const startBtn = el("button", blocked ? "pill" : "pill dock-main is-main");
      if (blocked) startBtn.title = `${blocked.title}: not recommended to start`;
      startBtn.type = "button";
      startBtn.disabled = ui.launching || (Boolean(ui.stagePreviewError) && !ui.customStages);

      // What is red is named in the prompt, as the quick Fix of the review mode names it.
      const fix = ui.prMode === "fix" ? prQuickFixAction(item) : null;
      // Conflicts alone are never a lane's work: one turn of the pull request's own agent,
      // and the button says so rather than naming a lane it does not start.
      const conflictsOnly = fix?.kind === "conflicts";
      const startLabel = conflictsOnly ? fix.labelBase : `${verb} · ${laneLabel(lane)}`;
      startBtn.append(
        uiIcon(item.kind === "pullRequest" && ui.prMode !== "fix" ? "shieldCheck" : "play"),
        el("span", "", ui.launching ? "Starting…" : startLabel),
      );
      if (fix) {
        startBtn.title =
          fix.kind === "conflicts_and_ci" ? "Resolve Conflicts & Fix CI" : fix.labelBase;
      }

      startBtn.addEventListener(
        "click",
        () =>
          void (conflictsOnly
            ? resolveConflictsOf(item, lane)
            : startSelected(item, lane, fix?.extraInstructions ?? null)),
      );
      acts.push(startBtn);
    }

    return acts;
  }

  // "Blocked by api#4" in an item's dock, linked to the blocking issue's page when it has one.
  function blockedLink(blocked) {
    const href = webUrl(blocked.url);
    const link = el(href ? "a" : "span", "pill hub-blocked tone-you");
    if (href) {
      link.href = href;
      link.rel = "noopener noreferrer";
    }

    link.title = blocked.title;
    link.append(uiIcon("alertCircle"), el("span", "", blocked.text));

    return link;
  }

  // The dock under one item: where else it is, the way to anything, and `acts`, the stage's own
  // actions, the main one last.
  function fillItemDock(dock, selected, acts) {
    const tools = el("div", "dock-tools");
    tools.append(...itemLinks(selected));
    const right = el("div", "dock-acts");
    right.append(...acts);
    dock.replaceChildren(tools, paletteButton(), right);
    dock.hidden = false;
  }

  // Where else an item is: its repository in Code, and itself on GitHub.
  function itemLinks(selected) {
    const links = [];
    const item = selected.hubItem;
    if (selected.repoPath && openRepo) {
      const repo = (ui.data?.repos ?? []).find((each) => each.path === selected.repoPath);
      const label = `Open ${selected.repoName || "the project"} in Code`;
      const code = iconButton("code", label, () => openRepo(selected.repoPath));
      code.disabled = repo ? !repo.exists : false;
      links.push(code);
    }

    const url = webUrl(item?.url);
    if (url) {
      const link = el("a", "icon-button");
      link.href = url;
      link.rel = "noopener noreferrer";
      link.title = "Open on GitHub";
      link.setAttribute("aria-label", "Open on GitHub");
      link.append(uiIcon("externalLink"));
      links.push(link);
    }

    return links;
  }

  function revealItem(target, stageId = null) {
    selectItem(target, stageId);
  }

  function resolveRunIdToWorkKey(rawKey) {
    if (!rawKey?.startsWith("thread:")) return { key: rawKey, runId: null };

    const parts = rawKey.split(":");
    const id = parts[1];
    if (!id) return { key: rawKey, runId: null };

    const pipelines = getPipelines?.() ?? [];
    for (const pipe of pipelines) {
      if (!pipe?.id) continue;
      if (pipe.id === id) return { key: `pipeline:${pipe.id}`, runId: null };
      if ((pipe.stages ?? []).some((s) => s.runId === id)) {
        return { key: `pipeline:${pipe.id}`, runId: id };
      }
    }

    const allRuns = gatherRunsForModel();
    const byId = new Map(allRuns.filter((r) => r?.id).map((r) => [r.id, r]));
    let cur = byId.get(id);
    const seen = new Set([id]);
    let rootId = id;
    while (cur) {
      const parentId =
        cur.followUpOf ??
        cur.parent ??
        cur.entries?.find((e) => e.kind === "prompt")?.followUpOf ??
        null;
      if (!parentId || seen.has(parentId)) break;

      seen.add(parentId);
      rootId = parentId;
      cur = byId.get(parentId);
    }

    if (rootId !== id) {
      for (const pipe of pipelines) {
        if (!pipe?.id) continue;
        if (pipe.id === rootId || (pipe.stages ?? []).some((s) => s.runId === rootId)) {
          return { key: `pipeline:${pipe.id}`, runId: id };
        }
      }

      return { key: `thread:${rootId}`, runId: id };
    }

    return { key: rawKey, runId: null };
  }

  function selectPlanInternal(planId, { fromPending = false } = {}) {
    if (!planId) return false;

    const model = buildModel();
    // Prefer an attached GitHub Issue item if Hub data has already linked this plan.
    for (const item of model.byId.values()) {
      if (item.kind !== "plan" && item.plan?.id === planId) {
        ui.pendingSelectPlan = null;
        ui.planSubModeByItem.set(item.id, "plan");
        selectUnifiedItem(item, { resetStage: false });
        selectStageForItem(item.id, "plan");

        return true;
      }
    }

    const draftId = unifiedItemId("plan", planId);
    const draft = model.byId.get(draftId);
    if (draft) {
      // If `ui.data` hasn't loaded yet, keep pending so an issue-linked plan re-resolves on load.
      ui.pendingSelectPlan = ui.data ? null : planId;
      selectUnifiedItem(draft);

      return true;
    }

    if (!fromPending) {
      ui.pendingSelectPlan = planId;
      ui.selectedId = draftId;
      render();
    }

    return false;
  }

  function selectWorkKeyInternal(
    key,
    { prViewTab = null, runId = null, pin = false, fromPending = false } = {},
  ) {
    if (!key) return false;

    const resolved = resolveRunIdToWorkKey(key);
    const effectiveKey = resolved.key;
    const effectiveRunId = runId ?? resolved.runId;
    if (pin) ui.pinnedWorkKey = effectiveKey;

    // Ensure thread data is requested for local pipelines/threads so they synthesize cleanly.
    if (
      requestThread &&
      (effectiveKey.startsWith("pipeline:") || effectiveKey.startsWith("thread:"))
    ) {
      const id = effectiveKey.split(":")[1];
      if (id) requestThread(id);
    }

    const model = buildModel();
    let targetItem = null;
    let targetStageId = null;

    if (effectiveKey === "open-notes" || effectiveKey.startsWith("note:")) {
      targetItem = model.byId.get("open-notes") ?? null;
      targetStageId = "notes";
    } else if (effectiveKey.startsWith("pipeline:")) {
      const parts = effectiveKey.split(":");
      const pipeId = parts[1];
      for (const item of model.byId.values()) {
        if (item.pipeline?.id === pipeId) {
          targetItem = item;
          if (item.kind === "pr") {
            targetStageId =
              item.pipeline.writablePr && prViewTab !== "review" ? "fix" : "review_ci";
          } else {
            targetStageId = issueStageOfPipeline(item.pipeline);
          }
          break;
        }
        if (item.prReviewPipeline?.id === pipeId) {
          targetItem = item;
          targetStageId = "review_ci";
          break;
        }
      }
    } else if (effectiveKey.startsWith("thread:")) {
      const parts = effectiveKey.split(":");
      const threadId = parts[1];
      targetItem = model.byId.get(unifiedItemId("thread", threadId)) ?? null;
      if (targetItem) {
        targetStageId = parts[2] === "review" ? "peer_review" : "run";
      } else {
        // Prefer the actual PR item over a parent Issue that inherited `primaryPr.thread`.
        for (const item of model.byId.values()) {
          if (item.kind === "pr" && item.thread?.id === threadId) {
            targetItem = item;
            targetStageId = "review_ci";
            break;
          }
        }
        if (!targetItem) {
          for (const item of model.byId.values()) {
            if (item.thread?.id === threadId) {
              targetItem = item;
              targetStageId = "review_ci";
              break;
            }
          }
        }
      }
    }

    if (targetItem) {
      ui.pendingSelectWork = null;
      if (targetStageId === "review_ci") ui.reviewSubModeByItem.set(targetItem.id, "embedded");
      if (targetStageId === "plan" && effectiveKey.startsWith("pipeline:")) {
        ui.planSubModeByItem.set(targetItem.id, "gate");
      }

      selectUnifiedItem(targetItem, { resetStage: false });
      if (targetStageId) selectStageForItem(targetItem.id, targetStageId);
      // Forward deep sub-node selection (`note:N1`, `pipeline:R10:stage:0`, or `runId`).
      const runsMain = getRunsMain?.();
      if (runsMain?.isEmbedded?.()) {
        if (effectiveRunId) {
          runsMain.selectRun(effectiveRunId);
        } else if (prViewTab && effectiveKey.startsWith("pipeline:")) {
          runsMain.selectPrReview(effectiveKey.split(":")[1]);
        } else {
          runsMain.selectKey(effectiveKey);
        }
      }

      return true;
    }

    if (!fromPending) {
      ui.pendingSelectWork = { key: effectiveKey, prViewTab, runId: effectiveRunId, pin };
      render();
    }

    return false;
  }

  function flushPendingSelections() {
    if (ui.pendingSelectIssue && ui.data) {
      const target = ui.pendingSelectIssue;
      const found = (ui.data.items ?? []).find(
        (it) =>
          it.kind === "issue" && it.repoPath === target.repoPath && it.number === target.number,
      );
      if (found) {
        ui.pendingSelectIssue = null;
        revealItem(found);
        if (target.stageId) {
          selectStageForItem(hubItemToUnifiedId(found), target.stageId);
        }
      }
    }
    if (ui.pendingSelectPlan) {
      selectPlanInternal(ui.pendingSelectPlan, { fromPending: true });
    }
    if (ui.pendingSelectWork) {
      const pending = ui.pendingSelectWork;
      selectWorkKeyInternal(pending.key, {
        prViewTab: pending.prViewTab,
        runId: pending.runId,
        pin: pending.pin,
        fromPending: true,
      });
    }
  }

  return {
    openCreateIssue: openCreateIssueDialog,
    writeIssue,
    show() {
      ui.shown = true;
      document.body.classList.add("hub-mode");
      hubEl.hidden = false;
      render();
      void resumeIssues();

      // What is known shows at once and is read again: while the Hub was hidden nothing told of
      // what another Postil's runs did.
      void load({ background: ui.data !== null });
    },
    hide() {
      ui.shown = false;
      syncPoll();
      clearInterval(ui.timelineClock);
      ui.timelineClock = null;
      ui.dom?.line.stop();
      clearEmbeddedWork();
      document.body.classList.remove("hub-mode");
      hubEl.hidden = true;
    },
    isShown: () => ui.shown,
    // True for a button a closed sheet gave the focus back to, while it keeps it: Space there is
    // the Hub's next-lane key, not a press of the button.
    leavesSpace: (target) => target !== null && target === givenBackTo,
    onLiveWorkChange() {
      if (ui.pendingSelectPlan || ui.pendingSelectWork) {
        flushPendingSelections();
      }
      scheduleLiveRefresh();
    },
    // Back to the timeline from an item. False when the timeline is what shows.
    back() {
      if (!ui.selectedId) return false;
      backToLine();
      return true;
    },
    // Opens the first thing that waits for the engineer, after the one on screen.
    openNext() {
      const next = nextLane();
      if (next) openLane(next);
    },
    paletteEntries,
    findButton: paletteButton,
    nextButton,
    nextKey,
    dockLinks() {
      const selected = activeUnifiedItem(buildModel());
      return selected ? itemLinks(selected) : [];
    },
    preferredRepoPath() {
      const selected = activeUnifiedItem(buildModel());
      const repos = ui.data?.repos ?? [];
      if (selected?.repoPath) {
        const match = repos.find((r) => r.path === selected.repoPath && r.exists);
        if (match) return match.path;
      }

      const firstSelected = repos.find((r) => r.selected && r.exists);
      if (firstSelected) return firstSelected.path;

      return repos.find((r) => r.exists)?.path ?? null;
    },
    monitoredRepos() {
      return ui.data?.repos ?? [];
    },
    async ensureLoaded() {
      if (!ui.data) await load({ background: true });
    },
    selectIssue(repoPath, number, stageId = null) {
      if (!ui.data) {
        ui.pendingSelectIssue = { repoPath, number, stageId };

        return;
      }

      const items = ui.data.items ?? [];
      const found = items.find(
        (it) => it.kind === "issue" && it.repoPath === repoPath && it.number === number,
      );
      if (found) {
        ui.pendingSelectIssue = null;
        revealItem(found);
        if (stageId) {
          selectStageForItem(hubItemToUnifiedId(found), stageId);
        }
      } else {
        // Hub data may be stale (e.g. a newly published issue): remember target for next reload.
        ui.pendingSelectIssue = { repoPath, number, stageId };
      }
    },
    selectPlan(planId) {
      selectPlanInternal(planId);
    },
    selectWorkKey(key, opts) {
      selectWorkKeyInternal(key, opts);
    },
    // Shows stage `id` of the item on screen.
    pickStage(id) {
      if (ui.selectedId) selectStageForItem(ui.selectedId, id);
    },
    // The Hub changed on the server: it is read again, shown or not.
    changed: refreshInBackground,
    // A recent project was removed on the welcome screen: drop it from the cached list and
    // current Hub view immediately, then force a fresh load so any pre-DELETE in-flight
    // `GET /api/hub` is superseded instead of re-introducing the removed repository.
    recentRemoved(path) {
      const same = (a, b) =>
        Boolean(a && b) &&
        (a === b ||
          a.replace(/^\/private(?=\/)/, "").replace(/\/+$/, "") ===
            b.replace(/^\/private(?=\/)/, "").replace(/\/+$/, ""));
      ui.recent = ui.recent.filter((project) => !same(project.path, path));
      if (ui.data) {
        const events = (ui.data.events ?? []).filter((ev) => !same(ev.repoPath, path));
        setHub(
          {
            ...ui.data,
            repos: (ui.data.repos ?? []).filter((repo) => !same(repo.path, path)),
            items: (ui.data.items ?? []).filter((item) => !same(item.repoPath, path)),
            events,
            unreadEvents: events.filter((ev) => !ev.read).length,
          },
          null,
          { read: false },
        );
        render();
      }

      clearTimeout(ui.refreshTimer);
      ui.refreshTimer = null;
      ui.refreshAgain = false;
      ui.lastBgRefreshMs = Date.now();
      void load({ background: true });
    },
    findPrItem,
    draftReviewStep,
    async addMonitoredRepo(path) {
      await mutateRepo({ action: "add", path });
    },
    invalidateStages() {
      ui.stagePreviewSeq += 1;
      ui.stagePreviewKey = null;
      models.reset();
      if (ui.shown) {
        render();
        void load({ background: true });
      }
    },
  };
}
