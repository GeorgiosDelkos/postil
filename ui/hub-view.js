// The Hub, the app's first view: the timeline of everything open (line-view.js), and, once one
// item is picked, that item alone: its stages in a row (spine-view.js) and under them what the
// stage shown needs, drawn here or by the Work and Plan views mounted in it. The dock at the
// bottom holds the actions of what is on screen, the main one at its right end.

import { openCloseIssueModal, openCreateIssueModal } from "./hub-dialogs.js";
import { buildUnifiedHubModel, unifiedItemId } from "./hub-model.js";
import { fillAutopilot, fillEvents, fillRepos } from "./hub-sheets.js";
import {
  availableEmbeddedKeyForStage,
  buildMergeChecklistStage,
  buildPlanBridgeStage,
  buildPrReadinessSections,
  buildStageFallbackCard,
  effectiveStagePr,
  hasDualPlanModes,
  hasUnpushedStageCommits,
  resolveEmbeddedTarget,
} from "./hub-stages.js";
import { fillInlineMarkdown, fillMarkdown } from "./markdown-view.js";
import { actOnSecondClick, agentLogoIcon, el, keepFocus, uiIcon, webUrl } from "./dom.js";
import {
  LANES,
  PRIORITY_META,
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
  reEvaluatedLaneState,
  resetCustomLane,
  selectLaneOption,
  switchPrMode,
  syncRecommendedLane,
} from "./hub.js";
import { isPipelineActive, pipelineStatusLabel, prNumberOf } from "./runs-overview.js";
import { modelReports, modelSelect, picker, selectBox, toggleSwitch } from "./settings-controls.js";
import { laneOf, laneTag, lanesOf } from "./line-model.js";
import { lineView } from "./line-view.js";
import { sheet } from "./sheet.js";
import { spineView } from "./spine-view.js";
import { resolveInspectedStage } from "./timeline-model.js";

const POLL_SYNC_MS = 1000;
// How often the Hub looks again while only Autopilot launches wait to start.
const POLL_DEFERRED_MS = 10_000;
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

// "gate" or "running": how an active pipeline `pipe` is toned.
const activeTone = (pipe) => (pipe.status === "awaitingGate" ? "gate" : "running");

function sentenceCase(text) {
  return text ? text[0].toUpperCase() + text.slice(1) : "";
}

export function hubView({
  hubEl,
  issueDialogEl,
  reposDialogEl,
  autopilotDialogEl,
  eventsDialogEl,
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
  onPlanIssue,
  findPlanForIssue,
  getActiveRepoPath = () => null,
  getPipelines = () => [],
  getThreads = () => ({}),
  getRuns = () => [],
  getRunIndex = () => [],
  getPlans = () => [],
  getNotes = () => [],
  requestThread = null,
  getRunsMain = () => null,
  getPlanView = () => null,
  onOpenPlanSession = null,
  onCreatePlan = null,
  onBadgeChange,
  onNotice,
  onError,
}) {
  const ui = {
    shown: false,
    dirtyWhenHidden: false,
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
    // What the last draw of the timeline put on it, in its order.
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
    // The badge's count is being read, and whether it was asked for again meanwhile.
    badgeInFlight: false,
    badgeAgain: false,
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
    // Why the Hub could not be read, while nothing of it is drawn yet.
    loadError: null,
    doneCount: 0,
    embeddedSelectionKey: null,
    lastStageKey: null,
    // The minute the inspector's ages were drawn in: see `render`.
    inspMinute: null,
    liveRaf: null,
    timelineClock: null,
  };

  const models = modelReports({
    onChange: () => {
      ui.modelsSeq += 1;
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

  async function load({ sync = false, background = false } = {}) {
    const seq = ++ui.loadSeq;
    const autopilotSeq = ui.autopilotSeq;
    if (sync) ui.lastAutoSyncMs = Date.now();
    try {
      const hubPromise = fetchText(
        sync ? "api/hub/sync" : "api/hub",
        sync ? { method: "POST" } : undefined,
      );
      const recentPromise =
        background && ui.recent.length > 0
          ? Promise.resolve(ui.recent)
          : fetchJson("api/recent").catch(() => []);
      const autopilotPromise = fetchText("api/autopilot").catch(() => null);
      const [hubText, recent, autopilotText] = await Promise.all([
        hubPromise,
        recentPromise,
        autopilotPromise,
      ]);
      if (seq !== ui.loadSeq) return;
      ui.pollFailures = 0;
      const hubUnchanged =
        background && ui.data !== null && hubText === ui.lastHubText && ui.markedReady.size === 0;
      const autopilotUnchanged =
        background &&
        ui.autopilot !== null &&
        (autopilotText === null || autopilotText === ui.lastAutopilotText);
      if (hubUnchanged && autopilotUnchanged) {
        ui.recent = recent;
        onBadgeChange?.(ui.data?.items?.length ?? 0);
        syncPoll();
        return;
      }
      const hub = JSON.parse(hubText);
      setHub(hub, hubText);
      ui.loadError = null;
      flushPendingSelections();
      ui.recent = recent;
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
      ui.loadError = String(error?.message ?? error);
      // A sync the engineer asked for says why it failed, even once newer state is drawn.
      if (!background) onError(String(error.message ?? error));
      // A newer load replaced this one: its own end schedules the next poll.
      if (seq !== ui.loadSeq) return;
      // Polling goes on while the last state read says there is something to wait for, less
      // often each time it fails, or one failure would leave "Syncing…" up for good.
      ui.pollFailures += 1;
      syncPoll();
      if (!ui.data) render();
    }
  }

  /**
   * Reloads the Hub quietly after it changed (`changed`): throttled to at most once per
   * `BG_REFRESH_COOLDOWN_MS` with a single trailing reload, so the repositories of one Sync
   * all, each ending with a change of its own, do not reload the Hub one after another.
   */
  function refreshInBackground() {
    if (!ui.shown) return;
    if (ui.refreshing) {
      ui.refreshAgain = true;
      return;
    }
    const elapsedMs = Date.now() - ui.lastBgRefreshMs;
    if (elapsedMs < BG_REFRESH_COOLDOWN_MS) {
      if (!ui.refreshTimer) {
        ui.refreshTimer = setTimeout(() => {
          ui.refreshTimer = null;
          if (ui.shown) void runBackgroundRefresh();
        }, BG_REFRESH_COOLDOWN_MS - elapsedMs);
      }
      return;
    }
    void runBackgroundRefresh();
  }

  async function runBackgroundRefresh() {
    if (ui.refreshing || !ui.shown) return;
    ui.refreshing = true;
    ui.refreshAgain = false;
    ui.lastBgRefreshMs = Date.now();
    try {
      await load({ background: true });
    } finally {
      ui.refreshing = false;
      if (ui.refreshAgain && ui.shown) {
        ui.refreshAgain = false;
        refreshInBackground();
      }
    }
  }

  // Puts `hub`, a reply of the server's, on screen, with each pull request marked ready here
  // still drawn ready until a snapshot reads it back (`keepMarkedReady`). `text` is the reply
  // it was parsed from, when a load read it: a background load that reads the same text again
  // draws nothing. A reply to a change has none, so the next load is drawn whatever it reads.
  function setHub(hub, text = null) {
    ui.lastHubText = text;
    ui.data = keepMarkedReady(hub, ui.markedReady);
    onBadgeChange?.(ui.data?.items?.length ?? 0);
    drawBell((ui.data?.events ?? []).filter((event) => !event.read).length);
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

  // Reads the open-item count for the rail's Triage badge while the Hub is hidden: shown, its
  // own loads bring the count. One read at a time: asked for during one, the count is read once
  // more after it, as the one under way may be older than the change that asked. The Hub's
  // changes are few (app.js, `hubChanged`), so the reads are not spaced out.
  async function syncBadge() {
    if (ui.badgeInFlight) {
      ui.badgeAgain = true;
      return;
    }
    ui.badgeInFlight = true;
    try {
      do {
        ui.badgeAgain = false;
        if (ui.shown) break;
        const badge = await fetchJson("api/hub/badge");
        // Shown meanwhile, the Hub's load is the newer read.
        if (!ui.shown) {
          onBadgeChange?.(badge.openItems ?? 0);
          drawBell(badge.unreadEvents ?? 0);
        }
      } while (ui.badgeAgain);
    } catch {
      // Non-critical background badge update.
    } finally {
      ui.badgeInFlight = false;
    }
  }

  // Background sync is owned by the Rust Hub scheduler; keep a throttled focus refresh so
  // returning to the window shows updates without spamming requests on quick app switches.
  const FOCUS_REFRESH_COOLDOWN_MS = 30_000;
  function maybeRefreshOnFocus() {
    if (!ui.shown || document.hidden || ui.refreshing) return;
    if (!ui.dirtyWhenHidden && Date.now() - ui.lastBgRefreshMs < FOCUS_REFRESH_COOLDOWN_MS) return;
    ui.dirtyWhenHidden = false;
    void refreshInBackground();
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
    if (ui.shown && (ui.data?.syncing || runsElsewhere || aiEvaluating || scanning || deferred)) {
      const base = scanning
        ? 400
        : ui.data?.syncing
          ? POLL_SYNC_MS
          : runsElsewhere || aiEvaluating
            ? 1500
            : POLL_DEFERRED_MS;
      const delay = Math.min(base * 2 ** Math.min(ui.pollFailures, 5), 15000);
      ui.pollTimer = setTimeout(() => {
        void load({ background: true });
      }, delay);
    }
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
    const find = (hub) =>
      (hub?.items ?? []).find(
        (it) => it.repoPath === ev.repoPath && it.kind === ev.kind && it.number === ev.number,
      );
    let match = find(ui.data);
    const repo = (ui.data?.repos ?? []).find((r) => r.path === ev.repoPath);
    if (!match && repo && !repo.selected) {
      // The reply, not `ui.data`: a load started meanwhile may hold the data, from before.
      const next = await mutateRepo({ action: "select", path: repo.path, selected: true });
      if (!next) return;
      match = find(next);
    }
    if (!match) {
      onError(`#${ev.number} is no longer in ${ev.repoName}'s list.`);
      void markEventsRead(ev.id);
      return;
    }
    revealItem(match);
    void markEventsRead(ev.id);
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
    const pinned = new Set();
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
    if (ui.selectedId && model.flatItems.some((it) => it.id === ui.selectedId)) {
      return model.byId.get(ui.selectedId) ?? null;
    }
    return null;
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
  }

  function pruneItemMaps(model) {
    if (!ui.data || !model?.byId) return;
    for (const map of [
      ui.manualStageByItem,
      ui.planSubModeByItem,
      ui.reviewSubModeByItem,
      ui.mergeSubModeByItem,
    ]) {
      for (const id of map.keys()) {
        if (!model.byId.has(id)) map.delete(id);
      }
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
  // choice. The stage preview is kept: it is read by lane and kind (`fetchStagePreview`), not
  // by item.
  function choose(item, settingsView) {
    const key = itemKey(item);
    ui.selectedKey = key;
    if (ui.choicesFor === key) {
      applyLaneState(syncRecommendedLane(ui, item.recommendedLane));
      return;
    }
    ui.choicesFor = key;
    applyLaneState(initialLaneState(item.recommendedLane), { userEdit: true });
    ui.humanGate = settingsView?.settings?.lanes?.hardHumanGate ?? true;
  }

  // A stage preview that failed is asked for again by the next draw: called when the engineer
  // picks an item or a lane, not on every draw, which would ask without end.
  function retryFailedPreview() {
    if (ui.stagePreviewError) ui.stagePreviewKey = null;
  }

  function selectItem(item) {
    const key = itemKey(item);
    const nextId = hubItemToUnifiedId(item);
    if (ui.selectedId !== nextId) {
      ui.manualStageByItem.delete(nextId);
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

  async function fetchStagePreview(lane, kind, writablePr = false) {
    const previewLane = lane === "custom" ? (ui.baseLane ?? "middle") : lane;
    const modeTag = kind === "pullRequest" && writablePr ? "fix" : "review";
    const key = `${previewLane}:${kind}:${modeTag}`;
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
      const extra = kind === "pullRequest" && writablePr ? "&writablePr=true" : "";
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

  function editStage(index, patch, recommendedLane = null) {
    const current = activeStages();
    if (!current || index < 0 || index >= current.length) return;
    applyLaneState(editCustomStage(ui, current, index, patch, recommendedLane), { userEdit: true });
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
        render();
      }
      void load({ sync: true });
    } catch (error) {
      onError(String(error?.message ?? error));
      button.disabled = false;
      labelEl.textContent = prev;
    }
  }

  function openCreateIssueDialog() {
    const dialog = issueDialogEl;
    if (!dialog) return;
    const repos = (ui.data?.repos ?? []).filter((r) => r.exists);
    if (repos.length === 0) return;

    const currentSelected = activeUnifiedItem(buildModel());
    const defaultRepo =
      (currentSelected?.repoPath && repos.find((r) => r.path === currentSelected.repoPath)?.path) ||
      repos.find((r) => r.selected)?.path ||
      repos[0].path;

    openCreateIssueModal({
      dialog,
      repos,
      defaultRepo,
      fetchJson,
      onCreated(reply) {
        ++ui.loadSeq;
        setHub(reply.hub);
        ui.lastAutoSyncMs = Date.now();
        syncPoll();
        if (reply.item) {
          selectItem(reply.item);
        } else {
          render();
        }
      },
    });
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

    const home = el("div", "hub-home");
    const line = lineView({
      host: home,
      onOpen: openLane,
      onClear: clearDone ? wireClear : null,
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
    itemView.append(head, spineHost, workbenchCol);

    shell.append(ghBanner, home, itemView);
    hubEl.replaceChildren(shell);

    ui.dom = {
      shell,
      ghBanner,
      home,
      line,
      homeDock,
      syncBtn,
      reposBtn,
      reposDot,
      itemView,
      head,
      spine,
      workbenchCol,
      wbScroll,
      wbEmbedded,
      wbFooter,
    };
    return ui.dom;
  }

  function iconButton(icon, label, run) {
    const button = el("button", "icon-button");
    button.type = "button";
    button.title = label;
    button.setAttribute("aria-label", label);
    button.append(uiIcon(icon));
    button.addEventListener("click", run);
    return button;
  }

  function syncTimelineClock(isActive) {
    if (!isActive || !ui.shown) {
      clearInterval(ui.timelineClock);
      ui.timelineClock = null;
      return;
    }
    if (!ui.timelineClock) {
      ui.timelineClock = setInterval(() => {
        if (!ui.shown || document.hidden) return;
        render();
      }, 1000);
    }
  }

  function scheduleLiveRefresh() {
    if (!ui.shown || ui.liveRaf !== null) return;
    ui.liveRaf = requestAnimationFrame(() => {
      ui.liveRaf = null;
      if (ui.shown) render();
    });
  }

  function render() {
    if (!ui.shown) return;
    const dom = ensureShell();
    const settingsView = getSettingsView?.() ?? null;
    if (settingsView?.settings) {
      models.request(settingsView.settings);
    }
    const localPipelineIds = getLocalPipelineIds();
    if (requestThread) {
      for (const pid of localPipelineIds) requestThread(pid);
    }
    const nowMs = Date.now();
    const model = buildModel(nowMs);
    pruneItemMaps(model);
    const selected = activeUnifiedItem(model);
    if (selected) {
      const prevId = ui.selectedId;
      if (prevId !== selected.id) {
        ui.selectedId = selected.id;
        ui.manualStageByItem.delete(selected.id);
      }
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

    syncTimelineClock(Boolean(selected?.timeline?.isActive));

    const minuteBucket = Math.floor(nowMs / 60_000);
    ui.lanes = currentLanes(model, nowMs);
    renderTopBar(dom);
    dom.home.hidden = Boolean(selected);
    dom.itemView.hidden = !selected;
    if (selected) {
      dom.line.stop();
      renderItem(dom, selected, settingsView, minuteBucket, localPipelineIds);
    } else {
      clearEmbeddedWork();
      renderHome(dom);
    }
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

  const sheets = {
    repos: sheet({ dialogEl: reposDialogEl, title: "Repositories" }),
    autopilot: sheet({ dialogEl: autopilotDialogEl, title: "Autopilot" }),
    events: sheet({ dialogEl: eventsDialogEl, title: "Activity" }),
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
          busy: ui.autopilotBusy,
          change: (change) => void mutateAutopilot(change),
          openRules() {
            panel.close();
            openSettings?.("autopilot");
          },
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

  // Draws again what stands around the timeline and the items: the banner, the sync button, and
  // the sheet that is open, when what it shows changed.
  function renderTopBar(dom) {
    const syncing = Boolean(ui.data?.syncing);
    const open = Object.keys(sheets).find((name) => sheets[name].isOpen()) ?? null;
    const digest = JSON.stringify([
      Math.floor(Date.now() / 60_000),
      syncing,
      Boolean(ui.data?.ghAvailable),
      Boolean(ui.data?.ghScanning),
      Boolean(ui.data?.listNotSaved),
      open,
      open === "repos" ? [ui.data?.repos, ui.recent, ui.data?.items?.length] : null,
      open === "autopilot" ? [ui.autopilot, ui.autopilotBusy] : null,
      open === "events" ? ui.data?.events : null,
      (ui.data?.repos ?? []).map((repo) => [repo.name, repo.selected, repo.error]),
    ]);
    if (digest === ui.topBarDigest) return;
    ui.topBarDigest = digest;

    const last = ui.lastAutoSyncMs ? formatAge(Math.floor(ui.lastAutoSyncMs / 1000)) : "";
    dom.syncBtn.disabled = syncing || (ui.data?.repos?.length ?? 0) === 0;
    dom.syncBtn.title = syncing ? "Syncing" : last ? `Sync · last ${last}` : "Sync";
    dom.syncBtn.firstElementChild.classList.toggle("spinning", syncing);

    const failed = (ui.data?.repos ?? []).filter((repo) => repo.selected && repo.error);
    const named = failed.map((repo) => repo.name).join(", ");
    dom.reposDot.hidden = failed.length === 0;
    dom.reposBtn.title = named ? `Repositories · could not read ${named}` : "Repositories";
    dom.reposBtn.setAttribute("aria-label", dom.reposBtn.title);

    const missing = ui.data && !ui.data.ghAvailable && !ui.data.ghScanning;
    dom.ghBanner.hidden = !ui.data?.listNotSaved && !missing;
    dom.ghBanner.textContent = ui.data?.listNotSaved
      ? "A newer Postil wrote this list: changes made to it here last only until this window closes."
      : missing
        ? "GitHub CLI (`gh`) was not found. Install it and run `gh auth login` to see issues and pull requests."
        : "";
    if (open) fillSheet(open);
  }

  // ---- The timeline --------------------------------------------------------------------------

  // Focus goes to the item's name and not to a button, so Space still opens the next one.
  function openLane(lane) {
    eased(() => {
      if (lane.item) selectUnifiedItem(lane.item, { fromUser: true });
      else selectWorkKeyInternal(lane.node.key, { pin: true });
      ui.dom.head.querySelector(".item-title")?.focus({ preventScroll: true });
    });
  }

  function backToLine() {
    const left = ui.selectedId;
    eased(() => {
      ui.selectedId = null;
      ui.selectedKey = null;
      ui.pinnedWorkKey = null;
      ui.pendingSelectIssue = null;
      ui.pendingSelectPlan = null;
      ui.pendingSelectWork = null;
      render();
      const lane = [...hubEl.querySelectorAll("[data-unified-id]")].find(
        (node) => node.dataset.unifiedId === left,
      );
      lane?.focus({ preventScroll: true });
    });
  }

  // The first lane waiting for the engineer, after the item on screen when that waits too.
  function nextLane() {
    const waiting = ui.lanes.filter((lane) => lane.group === "you");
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
    return lanesOf(model, { done: finished, runById, nowMs });
  }

  // How it is with the timeline when nothing on it waits: only GitHub read without an error
  // says that all is clear. `act` is what helps, or null.
  function lineState() {
    const repos = ui.data?.repos ?? [];
    const broken = repos.find((repo) => repo.selected && repo.error);
    const say = (tone, icon, title, text = "", act = null) => ({ tone, icon, title, text, act });
    const choose = () => openSheet("repos");
    if (!ui.data && ui.loadError) {
      const again = { icon: "refresh", label: "Try again", run: () => void load() };
      return say("fail", "alertCircle", "Could not read the Hub", ui.loadError, again);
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
    if (!ui.data.ghAvailable && !ui.data.ghScanning) {
      return say("fail", "alertCircle", "GitHub could not be read");
    }
    return say("work", "check", "All clear");
  }

  // What the timeline shows when there is nothing on it, or null.
  function emptyLine(lanes) {
    if (lanes.length > 0) return null;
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
    ui.wbDigest = null;
    ui.lastStageKey = null;
    dom.line.render(ui.lanes, {
      rangeId: ui.rangeId,
      onlyMine: ui.onlyMine,
      manyRepos: (ui.data?.repos ?? []).filter((repo) => repo.selected).length > 1,
      empty: emptyLine(ui.lanes),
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
      actions.push({ label: "New plan", icon: uiIcon("plan"), run: () => onCreatePlan() });
    }
    // Over the button: the menu is moved up by what it would cross of the window's bottom.
    openMenu(box.left, box.top - 8 - actions.length * 32 - 16, actions);
  }

  function paletteButton() {
    const button = el("button", "dock-find");
    button.type = "button";
    button.title = "Find or do anything (⌘K)";
    button.dataset.focusKey = "dock-find";
    button.append(el("span", "", "Find or do anything"), el("kbd", "", "⌘K"));
    button.addEventListener("click", () => openPalette());
    return button;
  }

  // What the dock's way to the next lane shows of it, for a digest.
  function nextKey() {
    const next = nextLane();
    return next ? [next.id, next.ask, next.tone, next.title] : lineState().title;
  }

  function renderHomeDock(dom) {
    const ap = ui.autopilot;
    const apState = !ap?.enabled ? "off" : ap.paused ? "paused" : "active";
    const apCount = (ap?.activeCount ?? 0) + (ap?.pendingCount ?? 0);
    const digest = JSON.stringify([ui.onlyMine, apState, apCount, nextKey()]);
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
    const label =
      apState === "active" && apCount > 0
        ? `Autopilot: ${apCount} in hand`
        : `Autopilot: ${apState}`;
    auto.title = label;
    auto.setAttribute("aria-label", label);
    tools.append(add, mine, auto);

    const acts = el("div", "dock-acts");
    acts.append(nextButton());
    keepFocus(dom.homeDock, () => dom.homeDock.replaceChildren(tools, paletteButton(), acts));
  }

  // The dock's main action where nothing on screen has one of its own: the next thing that
  // waits for the engineer.
  function nextButton() {
    const next = nextLane();
    const go = el("button", "pill dock-main");
    go.type = "button";
    go.dataset.focusKey = "dock-main";
    if (next && next.id !== ui.selectedId) {
      go.classList.add("is-hot", `tone-${next.tone}`);
      go.append(el("span", "", `${next.ask} ${laneTag(next)}`.trim()), uiIcon("arrowRight"));
      go.title = `${next.title} (space)`;
      go.addEventListener("click", () => openLane(next));
    } else {
      // The item on screen may be the one thing that waits.
      const state = next ? null : lineState();
      go.classList.add("is-calm");
      go.disabled = !state?.act;
      go.title = state?.text ?? "";
      if (state) go.append(uiIcon(state.act?.icon ?? state.icon));
      go.append(el("span", "", state?.act?.label ?? state?.title ?? "Nothing else"));
      if (state?.act) go.addEventListener("click", state.act.run);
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
    const lanes = currentLanes(model, Date.now());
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
        run: openCreateIssueDialog,
      },
      onCreatePlan && { id: "new-plan", icon: "plan", label: "New plan", run: onCreatePlan },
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

    const planSubMode = ui.planSubModeByItem.get(selected.id) ?? "gate";
    const reviewSubMode = ui.reviewSubModeByItem.get(selected.id) ?? "embedded";
    const mergeSubMode = ui.mergeSubModeByItem.get(selected.id) ?? "checklist";
    const embeddedTarget = resolveEmbeddedTarget(selected, activeStage, {
      planSubMode,
      reviewSubMode,
      mergeSubMode,
      localPipelineIds,
    });
    const availEmbedKey = availableEmbeddedKeyForStage(selected, activeStage, {
      localPipelineIds,
    });
    const showPlanToggle = hasDualPlanModes(selected, activeStage, { localPipelineIds });
    const hasPrForSubToggle = Boolean(
      selected.kind === "pr" ? selected.hubItem : selected.linkedPrItem,
    );
    const showReviewToggle =
      activeStage?.id === "review_ci" && Boolean(availEmbedKey) && hasPrForSubToggle;
    const showMergeToggle = activeStage?.id === "merge" && Boolean(availEmbedKey);

    const modes = stageModes(selected, {
      plan: showPlanToggle ? planSubMode : null,
      review: showReviewToggle ? reviewSubMode : null,
      merge: showMergeToggle ? mergeSubMode : null,
    });
    renderItemHead(dom, selected, modes);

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
        });
        return;
      }
    }

    clearEmbeddedWork();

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
      (selected.pipeline?.stages ?? []).map((s) => [s.status, s.runId ?? null]),
      selected.prReviewPipeline?.id ?? null,
      selected.prReviewPipeline?.status ?? null,
      selected.prReviewPipeline?.currentStage ?? null,
      (selected.prReviewPipeline?.stages ?? []).map((s) => [s.status, s.runId ?? null]),
      selected.thread?.state ?? null,
      selected.thread?.tip ?? null,
      selected.thread?.pullRequest ?? null,
      activeStage?.headline ?? null,
      Boolean(availEmbedKey),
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

  // The two ways to look at a stage that has two, `[{ label, on, pick }]`, or an empty list.
  // Each argument is the mode its map holds, or null for a stage without the choice.
  function stageModes(selected, { plan, review, merge }) {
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
        choice(ui.planSubModeByItem, "gate", "Gate", plan !== "plan"),
        choice(ui.planSubModeByItem, "plan", "Plan", plan === "plan"),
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
    const title = el("h1", "item-title", selected.title);
    title.title = selected.title;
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

  function renderNativeStageWorkbench(dom, selected, stage, settingsView, localPipelineIds = null) {
    fillItemDock(dom.wbFooter, selected, [nextButton()]);

    const jumpToStage = (stageId) => selectStageForItem(selected.id, stageId);
    const onFixCi = (prItem, ciLane, fixAction) => {
      void startSelected(prItem, ciLane, fixAction.extraInstructions, {
        writablePr: true,
        resolveConflicts: fixAction.resolveConflicts,
      });
    };
    const onSwitchRepoPipeline = (pipe) => {
      if (!pipe) return;
      goToPipeline(selected.repoPath, pipe.id, pipe.activeRunId ?? null);
    };

    // Draft Plan track (`draft` / `judge` / `publish`)
    if (selected.kind === "plan") {
      dom.wbScroll.replaceChildren(
        buildPlanBridgeStage(selected, stage, {
          onOpenPlanSession: (planId) => onOpenPlanSession?.(planId),
        }),
      );
      return;
    }

    const item = selected.hubItem;
    if (!item) {
      dom.wbScroll.replaceChildren(
        buildStageFallbackCard({
          title: stage?.title || selected.title,
          hint: stage?.headline || "No inline details available for this item.",
        }),
      );
      return;
    }

    const pipe = selected.pipeline ?? item.pipeline ?? null;
    const activePipe = isPipelineActive(pipe);
    const lane = ui.chosenLane ?? item.recommendedLane;
    const prioMeta = PRIORITY_META[item.priority] ?? PRIORITY_META.P2;
    const tone = prioMeta.tone;

    // Issue Plan stage
    if (stage?.id === "plan") {
      dom.wbScroll.replaceChildren(
        buildPlanBridgeStage(selected, stage, {
          hasOpenPr: issueHasOpenPr(item),
          onOpenPlanSession: (planId) => onOpenPlanSession?.(planId),
          onPlanIssue: (hubIt) => onPlanIssue?.(hubIt),
          onSwitchRepo: () => onSwitchRepoPipeline(pipe),
        }),
      );
      return;
    }

    // Issue Implement stage (only reached natively when no active-repo pipeline is mounted)
    if (stage?.id === "implement") {
      if (pipe && !selected.isActiveRepo) {
        dom.wbScroll.replaceChildren(
          buildStageFallbackCard({
            title: `${laneLabel(pipe.lane)} Lane running in ${selected.repoName}`,
            hint: `Pipeline ${pipe.id} belongs to ${selected.repoName}. Switch to that repository to stream its live execution and answer permissions inline.`,
            primaryLabel: `Switch to ${selected.repoName}`,
            onPrimary: () => onSwitchRepoPipeline(pipe),
            secondaryLabel: "View Triage",
            onSecondary: () => jumpToStage("triage"),
          }),
        );
        return;
      }
      if (selected.linkedPrItem || issueHasOpenPr(item)) {
        const prNum = selected.linkedPrItem?.number ?? openPrInfo(item)?.number;
        dom.wbScroll.replaceChildren(
          buildStageFallbackCard({
            title: prNum
              ? `Implementation already open in PR #${prNum}`
              : "Pull request already open",
            hint: "A pull request already exists for this issue. Inspect CI checks, run a PR review, or prepare to merge.",
            primaryLabel: "Jump to Review & CI",
            onPrimary: () => jumpToStage("review_ci"),
            secondaryLabel: "View Triage",
            onSecondary: () => jumpToStage("triage"),
          }),
        );
        return;
      }
      dom.wbScroll.replaceChildren(
        buildStageFallbackCard({
          title: "Ready to implement",
          hint: "Review the issue context, pick an Execution Lane, and launch implementation from the Triage stage.",
          primaryLabel: "Go to Triage & Launch",
          onPrimary: () => jumpToStage("triage"),
        }),
      );
      return;
    }

    // PR Fix stage (only reached natively for non-active-repo pipelines)
    if (stage?.id === "fix") {
      dom.wbScroll.replaceChildren(
        buildStageFallbackCard({
          title: pipe ? `Fix PR running in ${selected.repoName}` : "Fix PR",
          hint: pipe
            ? `Pipeline ${pipe.id} belongs to ${selected.repoName}. Switch to that repository to stream fixes and push commits.`
            : "Switch to Review & CI to launch a Fix PR run.",
          primaryLabel: pipe ? `Switch to ${selected.repoName}` : "Go to Review & CI",
          onPrimary: () => (pipe ? onSwitchRepoPipeline(pipe) : jumpToStage("review_ci")),
        }),
      );
      return;
    }

    // Issue Open PR stage (reached natively when PR is already open, cross-repo, or upcoming)
    if (stage?.id === "open_pr") {
      const prHub = selected.linkedPrItem;
      const prMeta = prHub ?? openPrInfo(item);
      if (prMeta) {
        dom.wbScroll.replaceChildren(
          buildStageFallbackCard({
            title: prMeta.number
              ? `PR #${prMeta.number} is open${prMeta.isDraft ? " (Draft)" : ""}`
              : "Pull Request is open",
            hint: prHub
              ? `${prHub.headRef || "branch"} → ${prHub.baseRef || "main"} · +${prHub.additions} −${prHub.deletions} (${prHub.changedFiles} files)`
              : "Review CI checks and code review feedback in the Review & CI stage.",
            primaryLabel: "Jump to Review & CI",
            onPrimary: () => jumpToStage("review_ci"),
            secondaryLabel: prHub ? `Open PR #${prHub.number}` : null,
            onSecondary: prHub ? () => revealItem(prHub) : null,
          }),
        );
        return;
      }
      if (pipe && !selected.isActiveRepo) {
        dom.wbScroll.replaceChildren(
          buildStageFallbackCard({
            title: `Open PR from ${selected.repoName}`,
            hint: `Pipeline ${pipe.id} completed in ${selected.repoName}. Switch to that repository to open its draft Pull Request.`,
            primaryLabel: `Switch to ${selected.repoName}`,
            onPrimary: () => onSwitchRepoPipeline(pipe),
          }),
        );
        return;
      }
      dom.wbScroll.replaceChildren(
        buildStageFallbackCard({
          title: "Pull Request not opened yet",
          hint: "Once implementation finishes, open a structured draft Pull Request directly from this stage.",
          primaryLabel: pipe ? "Inspect Implement" : "Go to Triage & Launch",
          onPrimary: () => jumpToStage(pipe ? "implement" : "triage"),
        }),
      );
      return;
    }

    // Review & CI stage (native PR Readiness + CI Checks + Launch controls when no embedded run)
    if (stage?.id === "review_ci") {
      const prHub = selected.kind === "pr" ? item : selected.linkedPrItem;
      if (!prHub) {
        dom.wbScroll.replaceChildren(
          buildStageFallbackCard({
            title: "No Pull Request to review yet",
            hint: "Open a Pull Request first to inspect CI checks, E2E test status, and run an automated PR review.",
            primaryLabel: "Go to Triage & Launch",
            onPrimary: () => jumpToStage("triage"),
          }),
        );
        return;
      }
      const inner = el("div", "hub-stage-wb-inner");
      const prPipe = selected.kind === "pr" ? pipe : selected.prReviewPipeline;
      const prActive = isPipelineActive(prPipe);
      inner.append(
        ...buildPrReadinessSections(prHub, {
          activePipe: prActive,
          lane,
          launching: ui.launching,
          onFixCi,
          onMarkReady: markHubPrReady,
        }),
      );
      if (selected.kind === "pr") {
        inner.append(
          ...buildLaunchWorkbenchSections(prHub, prPipe, prActive, lane, settingsView, {
            onJumpToStage: jumpToStage,
            isActiveRepo: selected.isActiveRepo,
          }),
        );
        populateLaunchFooter(dom.wbFooter, prHub, prPipe, prActive, lane, {
          onJumpToStage: jumpToStage,
          isActiveRepo: selected.isActiveRepo,
        });
      } else if (prHub) {
        inner.append(
          buildStageFallbackCard({
            title: `PR #${prHub.number} · ${prHub.title}`,
            hint: "Open this pull request directly to configure a Review PR or Fix PR lane.",
            primaryLabel: `Open PR #${prHub.number}`,
            onPrimary: () => revealItem(prHub),
          }),
        );
      }
      dom.wbScroll.replaceChildren(inner);
      return;
    }

    // Merge stage (Merge Readiness Checklist)
    if (stage?.id === "merge") {
      const canEmbedMerge = Boolean(
        availableEmbeddedKeyForStage(selected, stage, { localPipelineIds }),
      );
      dom.wbScroll.replaceChildren(
        buildMergeChecklistStage(selected, {
          launching: ui.launching,
          canOpenEmbedded: canEmbedMerge,
          onMarkReady: markHubPrReady,
          onFixConflicts: (prHub) => {
            const ciLane = lane === "custom" ? "easy" : lane;
            void startSelected(prHub, ciLane, null, {
              writablePr: true,
              resolveConflicts: true,
            });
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

    // Default / Triage stage (Issue or PR): Compact Brief + Decision Signals + Description + Lane.
    const inner = el("div", "hub-stage-wb-inner");
    const triageEvalSection = buildTriageEvalSection(item, pipe, activePipe, tone);
    inner.append(
      ...buildGithubReadingSections(item, pipe, activePipe, lane, {
        selected,
        triageEvalSection,
        onFixCi,
        onJumpToStage: jumpToStage,
        isActiveRepo: selected.isActiveRepo,
      }),
      ...buildLaunchWorkbenchSections(item, pipe, activePipe, lane, settingsView, {
        onJumpToStage: jumpToStage,
        isActiveRepo: selected.isActiveRepo,
      }),
    );
    populateLaunchFooter(dom.wbFooter, item, pipe, activePipe, lane, {
      onJumpToStage: jumpToStage,
      isActiveRepo: selected.isActiveRepo,
    });
    dom.wbScroll.replaceChildren(inner);
  }

  function buildGithubReadingSections(
    item,
    pipe,
    activePipe,
    lane,
    { selected = null, triageEvalSection = null, onFixCi, onJumpToStage, isActiveRepo },
  ) {
    const sections = [];

    // 1. Compact Decision Header (no duplicate repo or GitHub pill — top bar & timeline show them)
    const hero = el("header", "hub-hero");
    const eyebrow = el("div", "hub-hero-eyebrow");
    const badges = el("div", "hub-hero-badges");
    const prioMeta = PRIORITY_META[item.priority] ?? PRIORITY_META.P2;
    badges.append(el("span", `hub-prio-badge tone-${prioMeta.tone}`, item.priority));
    if (item.kind === "pullRequest") {
      if (item.isFork) badges.append(el("span", "hub-label-chip", "Fork"));
      if (isConflictingPr(item)) {
        badges.append(el("span", "hub-prio-badge tone-failed", "Conflicts"));
      }
      badges.append(
        el(
          "span",
          "hub-diff-stat",
          `+${item.additions} −${item.deletions} · ${item.changedFiles}f`,
        ),
      );
      for (const { issue: linkedIssue, closes } of linkedOpenIssuesForPr(item)) {
        const issueChip = el("button", "hub-linked-issue-btn");
        issueChip.type = "button";
        issueChip.title = `Jump to Issue #${linkedIssue.number}: ${linkedIssue.title}`;
        issueChip.append(
          uiIcon("issue", "hub-meta-icon"),
          el("span", "", `${closes ? "Closes" : "Issue"} #${linkedIssue.number}`),
        );
        issueChip.addEventListener("click", () => revealItem(linkedIssue));
        badges.append(issueChip);
      }
    }
    for (const lbl of (item.labels ?? []).slice(0, 4)) {
      badges.append(el("span", "hub-label-chip", lbl));
    }

    const heroRight = el("div", "hub-hero-right");
    const age = formatAge(item.updatedAt);
    const bylineParts = [item.author ? `@${item.author}` : "", age].filter(Boolean);
    if (bylineParts.length) {
      heroRight.append(el("span", "hub-hero-byline", bylineParts.join(" · ")));
    }
    eyebrow.append(badges, heroRight);

    hero.append(eyebrow);

    if (item.kind === "pullRequest" && (item.headRef || item.baseRef)) {
      const branchLine = el("div", "hub-branch-line");
      branchLine.append(
        uiIcon("branch", "hub-meta-icon"),
        el("code", "hub-branch-ref", item.headRef || "head"),
        el("span", "hub-branch-arrow", "→"),
        el("code", "hub-branch-ref", item.baseRef || "base"),
      );
      hero.append(branchLine);
    }
    sections.push(hero);

    // 2. PR Decision Strip & CI Checks (immediately below header for PRs)
    if (item.kind === "pullRequest") {
      sections.push(
        ...buildPrReadinessSections(item, {
          activePipe,
          lane,
          launching: ui.launching,
          onFixCi,
          onMarkReady: markHubPrReady,
        }),
      );
    }

    // 3. AI Assessment Brief right at the top (so decisions need zero scrolling)
    if (triageEvalSection) {
      sections.push(triageEvalSection);
    }

    // 4. Pipeline Status Callout (if a pipeline ran or is running for this item)
    if (pipe && !activePipe) {
      const lastCard = el("div", `hub-last-run status-${pipe.status}`);
      const lastText = el("div", "hub-last-run-info");
      const pr = effectiveStagePr(selected, pipe);
      const threadState =
        selected?.thread?.state ?? pipe.threadState ?? item.pipeline?.threadState ?? null;
      const prSubmitted = Boolean(pipe.prReviewSubmitted ?? item.pipeline?.prReviewSubmitted);
      const prNum = prNumberOf(pr?.url);
      const linkedOpenPr = item.kind === "issue" && !pr ? (item.linkedPr ?? null) : null;
      const readyWritablePr =
        pipe.status === "completed" &&
        item.kind === "pullRequest" &&
        pipe.writablePr &&
        threadState === "open" &&
        pr?.state === "open" &&
        hasUnpushedStageCommits(selected, pr);
      let summaryText = `${laneLabel(pipe.lane)} Lane · ${pipelineStatusLabel(pipe.status)}`;
      if (pipe.status === "needsDecision") {
        summaryText = `${laneLabel(pipe.lane)} Lane · Needs your decision`;
      } else if (readyWritablePr) {
        summaryText = `${laneLabel(pipe.lane)} Lane · Completed — Ready to Review & Push`;
      } else if (pr) {
        const draftSuffix = pr.state === "open" && pr.isDraft ? " · draft" : "";
        summaryText = `${laneLabel(pipe.lane)} Lane · ${prNum ? `PR #${prNum}` : "PR"} (${pr.state}${draftSuffix})`;
      } else if (linkedOpenPr) {
        const suffix = linkedOpenPr.isDraft ? "open · draft" : "open";
        summaryText = `${laneLabel(pipe.lane)} Lane · PR #${linkedOpenPr.number} (${suffix})`;
      } else if (pipe.status === "completed" && item.kind === "issue" && threadState === "open") {
        summaryText = `${laneLabel(pipe.lane)} Lane · Completed — Ready to Open PR`;
      } else if (pipe.status === "completed" && item.kind === "pullRequest" && !pipe.writablePr) {
        summaryText = prSubmitted
          ? `${laneLabel(pipe.lane)} Lane · Review Submitted`
          : `${laneLabel(pipe.lane)} Lane · Completed — Ready to Submit Review`;
      }
      lastText.append(el("span", "hub-last-run-id", pipe.id), el("span", "", summaryText));
      const calloutPrUrl = pr?.url ?? linkedOpenPr?.url ?? null;
      const calloutPrNum = pr ? prNum : (linkedOpenPr?.number ?? null);
      if (webUrl(calloutPrUrl)) {
        const prLink = el("a", "md-link", `${calloutPrNum ? `PR #${calloutPrNum}` : "PR"} ↗`);
        prLink.href = webUrl(calloutPrUrl);
        prLink.rel = "noopener noreferrer";
        lastText.append(prLink);
      }
      const needsDecisionCallout = pipe.status === "needsDecision";
      const readyForAction =
        needsDecisionCallout ||
        readyWritablePr ||
        (pipe.status === "completed" &&
          ((item.kind === "issue" && !pr && !linkedOpenPr && threadState === "open") ||
            (item.kind === "pullRequest" && !pipe.writablePr && !prSubmitted)));
      const viewBtn = el(
        "button",
        readyForAction
          ? "button primary hub-icon-btn hub-eval-refresh"
          : "button hub-icon-btn hub-eval-refresh",
      );
      viewBtn.type = "button";
      const btnLabel = needsDecisionCallout
        ? "Answer Decision"
        : readyWritablePr
          ? "Review & Push"
          : readyForAction && item.kind === "issue"
            ? "Review & Open PR"
            : readyForAction && item.kind === "pullRequest"
              ? "Review & Submit"
              : "Open Pipeline";
      viewBtn.append(el("span", "", btnLabel), uiIcon("arrowRight"));
      viewBtn.addEventListener("click", () => {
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
      });
      lastCard.append(lastText, viewBtn);
      sections.push(lastCard);
    } else if (!pipe && item.kind === "issue" && item.linkedPr) {
      const pr = item.linkedPr;
      const prCard = el("div", "hub-last-run status-completed");
      const prText = el("div", "hub-last-run-info");
      const suffix = pr.isDraft ? "open · draft" : "open";
      prText.append(
        el("span", "hub-last-run-id", `PR #${pr.number}`),
        el("span", "", `Pull request already open (${suffix})`),
      );
      if (webUrl(pr.url)) {
        const prLink = el("a", "md-link", `PR #${pr.number} ↗`);
        prLink.href = webUrl(pr.url);
        prLink.rel = "noopener noreferrer";
        prText.append(prLink);
      }
      const linkedItem = (ui.data?.items ?? []).find(
        (each) =>
          each.kind === "pullRequest" &&
          each.repoPath === item.repoPath &&
          each.number === pr.number,
      );
      prCard.append(prText);
      if (linkedItem) {
        const openPrBtn = el("button", "button hub-icon-btn hub-eval-refresh");
        openPrBtn.type = "button";
        openPrBtn.append(el("span", "", `Open PR #${pr.number}`), uiIcon("arrowRight"));
        openPrBtn.addEventListener("click", () => revealItem(linkedItem));
        prCard.append(openPrBtn);
      }
      sections.push(prCard);
    }

    // 4. Description Document (full natural height, comfortable reading measure, Markdown + HTML)
    const descSec = el("section", "hub-doc-section");
    const descBody = el("div", "hub-insp-desc hub-doc-card hub-prose");
    if (item.body?.trim()) {
      fillMarkdown(descBody, item.body.trim().slice(0, 12000), { files: false });
    } else {
      descBody.append(el("p", "hub-doc-empty", "No description provided."));
    }
    descSec.append(descBody);
    sections.push(descSec);

    // 5. Team Memory & Affected Architecture Context
    if (item.memories?.length) {
      const memSec = el("section", "hub-doc-section");
      memSec.append(el("div", "hub-subhead", `Team Memory (${item.memories.length})`));
      const memList = el("div", "hub-mem-list");
      for (const hit of item.memories) {
        const card = el("div", "hub-mem-hit");
        card.append(
          el("span", "hub-mem-id", hit.id),
          fillInlineMarkdown(el("span"), hit.summary, { files: false }),
        );
        memList.append(card);
      }
      memSec.append(memList);
      sections.push(memSec);
    }

    if (item.affectedComponents?.length) {
      const mapSec = el("section", "hub-doc-section");
      mapSec.append(el("div", "hub-subhead", "Affected Architecture"));
      const chips = el("div", "hub-chip-row");
      for (const comp of item.affectedComponents) {
        chips.append(el("span", "hub-map-chip", comp));
      }
      mapSec.append(chips);
      sections.push(mapSec);
    }

    return sections;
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
      // Active run live progress inside workbench
      const activeSec = el("section", "hub-wb-section");
      const activeHead = el("div", "hub-roster-head");
      activeHead.append(el("div", "hub-subhead", `Active Run · ${pipe.id}`));
      const activeHeadRight = el("span", "hub-card-badges");
      activeHeadRight.append(
        el("span", `hub-lane-chip lane-${pipe.lane}`, `${laneLabel(pipe.lane)} Lane`),
      );
      if (pipe.status === "awaitingGate") {
        const discardKey = `${item.repoPath}\n${pipe.id}`;
        const discardBtn = el("button", "button hub-roster-reset", "Discard Gate");
        discardBtn.type = "button";
        discardBtn.disabled = ui.discarding.has(discardKey);
        discardBtn.title = `Stop ${pipe.id} and unlock launching a new run`;
        actOnSecondClick(discardBtn, {
          arm: () => {
            discardBtn.textContent = "Confirm Discard";
          },
          disarm: () => {
            discardBtn.textContent = "Discard Gate";
          },
          act: () => {
            ui.discarding.add(discardKey);
            render();
            void discardGate(item, pipe).then((ok) => {
              ui.discarding.delete(discardKey);
              if (!ok) render();
            });
          },
        });
        activeHeadRight.append(discardBtn);
      }
      activeHead.append(activeHeadRight);

      const banner = el("div", `hub-active-run-card status-${activeTone(pipe)}`);
      const bannerTop = el("div", "hub-active-run-top");
      bannerTop.append(
        el("span", pipe.status === "running" ? "hub-run-spinner" : "hub-run-dot"),
        el(
          "span",
          "hub-active-run-title",
          pipe.status === "awaitingGate"
            ? "Paused at Plan Gate — awaiting approval"
            : (() => {
                const st = pipe.stages?.[pipe.currentStage];
                return st
                  ? `Stage ${pipe.currentStage + 1}/${pipe.stages.length} · ${st.label}`
                  : "Pipeline is working";
              })(),
        ),
      );
      banner.append(
        bannerTop,
        el(
          "p",
          "hub-insp-hint",
          `Launches are locked while ${pipe.id} runs. Click any stage to inspect live output.`,
        ),
      );

      const liveStages = el("div", "hub-wb-stage-list");
      for (const [idx, st] of (pipe.stages ?? []).entries()) {
        const isCurrent = idx === pipe.currentStage && st.status === "running";
        const clickable = Boolean(st.runId);
        const row = el(
          clickable ? "button" : "div",
          `hub-wb-stage-card hub-live-stage stage-${st.status} lane-${pipe.lane}${isCurrent ? " current" : ""}${clickable ? " clickable" : ""}`,
        );
        if (clickable) {
          row.type = "button";
          row.title = `Open ${st.runId} (${st.label})`;
          row.addEventListener("click", () => {
            if (isActiveRepo && onJumpToStage) {
              const targetStage =
                item.kind === "pullRequest"
                  ? pipe.writablePr
                    ? "fix"
                    : "review_ci"
                  : st.kind === "plan" || st.kind === "planJudge"
                    ? "plan"
                    : "implement";
              onJumpToStage(targetStage);
            } else {
              goToPipeline(item.repoPath, pipe.id, st.runId);
            }
          });
        }
        const top = el("div", "hub-wb-stage-top");
        const indicator = el("span", `hub-stage-num stage-${st.status}`);
        if (st.status === "running") {
          indicator.append(el("span", "hub-run-spinner"));
        } else if (st.status === "completed") {
          indicator.textContent = "✓";
        } else if (st.status === "failed") {
          indicator.textContent = "✕";
        } else {
          indicator.textContent = `${idx + 1}`;
        }
        top.append(indicator, el("span", "hub-stage-name", st.label));
        const sub = el("div", "hub-wb-live-sub");
        const logo = agentLogoIcon(st.agent);
        if (logo) sub.append(logo);
        sub.append(
          el("span", "hub-live-agent-name", st.agent),
          el("span", "hub-wb-sep", "·"),
          el("span", `hub-live-model${st.model ? "" : " muted"}`, st.model || "default"),
        );
        row.append(top, sub);
        liveStages.append(row);
      }

      activeSec.append(activeHead, banner, liveStages);
      wbBody.append(activeSec);
    } else if (issuePr) {
      // Issue already has an open/merged PR: hide Implement, Plan, and Execution Lane controls.
      const prSec = el("section", "hub-wb-section");
      const prHead = el("div", "hub-roster-head");
      const prLabel = issuePr.number ? `PR #${issuePr.number}` : "Pull Request";
      prHead.append(
        el("div", "hub-subhead", "Implementation"),
        el(
          "span",
          "hub-prio-badge tone-done",
          issuePr.isDraft ? `${prLabel} · Draft` : `${prLabel} · ${issuePr.state}`,
        ),
      );
      const prBanner = el("div", "hub-open-pr-card");
      const prVerb = issuePr.state === "merged" ? "merged" : "open";
      prBanner.append(
        el("div", "hub-open-pr-title", `${prLabel} is already ${prVerb} for this issue`),
        el(
          "p",
          "hub-insp-hint",
          "Auto-evaluation, planning, and new implementations are paused while a pull request exists. Review or update the PR directly.",
        ),
      );
      prSec.append(prHead, prBanner);
      wbBody.append(prSec);
    } else {
      // Compact Factory Execution Strip: PR Mode (if PR) + 1-row icon Lane Bar + inline Stages.
      const factorySec = el("section", "hub-wb-section hub-factory-strip");
      const controlsRowTop = el("div", "hub-factory-controls-row");

      if (item.kind === "pullRequest") {
        const modeGroup = el("div", "hub-mode-seg hub-mode-pills");
        const prModes = [
          { id: "review", label: "Review PR", icon: "shieldCheck" },
          { id: "fix", label: "Fix PR", icon: "bolt", disabled: Boolean(item.isFork) },
        ];
        for (const m of prModes) {
          const active = ui.prMode === m.id;
          const opt = el("button", `hub-mode-opt${active ? " active" : ""}`);
          opt.type = "button";
          opt.disabled = Boolean(m.disabled);
          if (m.disabled) opt.title = "Fork PRs can only be reviewed read-only";
          opt.dataset.focusKey = `pr-mode:${m.id}`;
          opt.setAttribute("aria-pressed", String(active));
          opt.append(uiIcon(m.icon, "hub-lane-icon"), el("span", "", m.label));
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

      const LANE_ICON = {
        easy: "bolt",
        middle: "scale",
        hard: "layers",
        custom: "sliders",
      };
      const laneBar = el("div", "hub-lane-bar");
      laneBar.setAttribute("role", "group");
      laneBar.setAttribute("aria-label", "Execution lane");
      const summaryKind = item.kind === "pullRequest" && ui.prMode === "fix" ? "issue" : item.kind;
      for (const candidate of LANES) {
        const active = lane === candidate;
        const rec = item.recommendedLane === candidate;
        const opt = el("button", `hub-lane-pill lane-${candidate}${active ? " active" : ""}`);
        opt.type = "button";
        opt.dataset.focusKey = `lane:${candidate}`;
        opt.setAttribute("aria-pressed", String(active));
        const desc = laneSummary(candidate, summaryKind);
        opt.title = rec
          ? `${laneLabel(candidate)} Lane (Recommended) — ${desc}`
          : `${laneLabel(candidate)} Lane — ${desc}`;
        opt.append(
          uiIcon(LANE_ICON[candidate] ?? "bolt", "hub-lane-icon"),
          el("span", "hub-lane-pill-label", laneLabel(candidate)),
        );
        if (rec) {
          const recDot = el("span", "hub-lane-rec-sparkle");
          recDot.setAttribute("aria-hidden", "true");
          recDot.append(uiIcon("sparkles"));
          opt.append(recDot);
        }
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
        const errWrap = el("div", "hub-stage-inline-bar");
        errWrap.append(el("span", "hub-roster-error", ui.stagePreviewError));
        const cfg = el("button", "button", "Model Tiers…");
        cfg.type = "button";
        cfg.addEventListener("click", () => openSettings("tiers"));
        errWrap.append(cfg);
        factorySec.append(errWrap);
      } else if (stages) {
        const showCards = lane === "custom" || ui.rosterExpanded;
        const inlineBar = el("div", "hub-stage-inline-bar");
        const chain = el("div", "hub-stage-chain");
        const uniqueAgents = [...new Set(stages.map((s) => s.agent).filter(Boolean))];
        for (const agent of uniqueAgents) {
          const logo = agentLogoIcon(agent);
          if (logo) chain.append(logo);
        }
        const stageNames = stages.map((s) => s.label).join(" → ");
        const chainText = el("span", "hub-stage-chain-text", stageNames);
        const agentsSuffix = uniqueAgents.length ? ` · ${uniqueAgents.join(" + ")}` : "";
        chainText.title = `${stageNames} (${stages.length} stages${agentsSuffix})`;
        chain.append(chainText);
        inlineBar.append(chain);

        const inlineRight = el("div", "hub-stage-inline-actions");
        if (
          hasPlanJudge(lane, stages, ui.baseLane) &&
          (item.kind === "issue" || ui.prMode === "fix")
        ) {
          const gateWrap = el("span", "hub-inline-gate");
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
          gateWrap.append(el("span", "hub-inline-gate-label", "Gate"), gateSwitch);
          inlineRight.append(gateWrap);
        }

        if (lane === "custom") {
          const resetBtn = el("button", "icon-button hub-inline-icon-btn");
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
          const toggleRosterBtn = el(
            "button",
            `icon-button hub-inline-icon-btn${showCards ? " is-open" : ""}`,
          );
          toggleRosterBtn.type = "button";
          toggleRosterBtn.dataset.focusKey = "roster-toggle";
          toggleRosterBtn.setAttribute("aria-expanded", String(showCards));
          toggleRosterBtn.setAttribute("aria-label", "Customize stages and models");
          toggleRosterBtn.title = showCards
            ? "Hide stage customization"
            : "Customize stage agents & models";
          toggleRosterBtn.append(uiIcon("sliders"));
          toggleRosterBtn.addEventListener("click", () => {
            ui.rosterExpanded = !ui.rosterExpanded;
            render();
          });
          inlineRight.append(toggleRosterBtn);
        }
        inlineBar.append(inlineRight);
        factorySec.append(inlineBar);

        if (showCards) {
          const stageList = el("div", "hub-wb-stage-list");
          for (const [idx, st] of stages.entries()) {
            const tierClass = st.tier ? ` tier-${st.tier}` : "";
            const card = el("div", `hub-wb-stage-card lane-${lane}${tierClass}`);
            const top = el("div", "hub-wb-stage-top");
            const nameEl = el("span", "hub-stage-name", st.label);
            nameEl.title = st.label;
            top.append(el("span", `hub-stage-num lane-${lane}`, `${idx + 1}`), nameEl);

            const controlsRow = el("div", "hub-wb-stage-controls");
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
            );

            controlsRow.append(agentCell, modelCell);
            card.append(top, controlsRow);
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

  function populateLaunchFooter(
    inspFoot,
    item,
    pipe,
    activePipe,
    lane,
    { onJumpToStage, isActiveRepo },
  ) {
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
              : pipe.status === "awaitingGate"
                ? "plan"
                : "implement";
          onJumpToStage(targetStage);
        } else {
          goToActive(item, pipe);
        }
      });
      acts.push(goBtn);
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
        const openPrBtn = el("button", "pill dock-main is-main");
        openPrBtn.type = "button";
        openPrBtn.append(uiIcon("pr"), el("span", "", `Open ${prLabel}`));
        openPrBtn.addEventListener("click", () => revealItem(linkedPrHubItem));
        acts.push(openPrBtn);
      } else if (webUrl(issuePr.url)) {
        const ghPrLink = el("a", "pill dock-main is-main");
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
      const verb =
        item.kind === "pullRequest" ? (ui.prMode === "fix" ? "Fix PR" : "Review PR") : "Implement";
      const startBtn = el("button", "pill dock-main is-main");
      startBtn.type = "button";
      startBtn.disabled = ui.launching || (Boolean(ui.stagePreviewError) && !ui.customStages);
      startBtn.append(
        uiIcon(item.kind === "pullRequest" && ui.prMode !== "fix" ? "shieldCheck" : "play"),
        el("span", "", ui.launching ? "Starting…" : `${verb} · ${laneLabel(lane)}`),
      );
      startBtn.addEventListener("click", () => void startSelected(item, lane));
      acts.push(startBtn);
    }

    fillItemDock(
      inspFoot,
      { hubItem: item, repoPath: item.repoPath, repoName: item.repoName },
      acts,
    );
  }

  // The dock under one item: where else it is, the way to anything, and `acts`, the stage's own
  // actions, the main one last.
  function fillItemDock(dock, selected, acts) {
    const tools = el("div", "dock-tools");
    const item = selected.hubItem;
    if (selected.repoPath && openRepo) {
      const repo = (ui.data?.repos ?? []).find((each) => each.path === selected.repoPath);
      const label = `Open ${selected.repoName || "the project"} in Code`;
      const code = iconButton("code", label, () => openRepo(selected.repoPath));
      code.disabled = repo ? !repo.exists : false;
      tools.append(code);
    }
    const url = webUrl(item?.url);
    if (url) {
      const link = el("a", "icon-button");
      link.href = url;
      link.rel = "noopener noreferrer";
      link.title = "Open on GitHub";
      link.setAttribute("aria-label", "Open on GitHub");
      link.append(uiIcon("externalLink"));
      tools.append(link);
    }
    const right = el("div", "dock-acts");
    right.append(...acts);
    dock.replaceChildren(tools, paletteButton(), right);
    dock.hidden = false;
  }

  function revealItem(target) {
    selectItem(target);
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
            targetStageId = item.pipeline.status === "awaitingGate" ? "plan" : "implement";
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
    show() {
      ui.shown = true;
      document.body.classList.add("hub-mode");
      hubEl.hidden = false;
      render();
      // Keep already-loaded Hub data, models, and DOM intact across view switches; only fetch
      // on first show or when the server notified us of a change while Hub was hidden.
      if (ui.data === null || ui.dirtyWhenHidden) {
        ui.dirtyWhenHidden = false;
        void load({ background: ui.data !== null });
      } else {
        syncPoll();
      }
    },
    hide() {
      const hadPendingRefresh = ui.refreshTimer !== null || ui.refreshAgain || ui.refreshing;
      ui.shown = false;
      clearTimeout(ui.pollTimer);
      clearTimeout(ui.refreshTimer);
      clearInterval(ui.timelineClock);
      if (ui.liveRaf !== null) {
        cancelAnimationFrame(ui.liveRaf);
        ui.liveRaf = null;
      }
      ui.timelineClock = null;
      ui.dom?.line.stop();
      ui.refreshTimer = null;
      ui.refreshAgain = false;
      clearEmbeddedWork();
      document.body.classList.remove("hub-mode");
      hubEl.hidden = true;
      if (hadPendingRefresh) {
        ui.dirtyWhenHidden = true;
        void syncBadge();
      }
    },
    isShown: () => ui.shown,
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
    // The Hub changed on the server: shown, it is read again, which brings the badge's count
    // too; hidden, mark dirty for next show and update only the badge's count.
    changed() {
      if (ui.shown) refreshInBackground();
      else {
        ui.dirtyWhenHidden = true;
        void syncBadge();
      }
    },
    findPrItem(repoPath, number) {
      if (!repoPath || !number) return null;
      const norm = (p) => (p ? p.replace(/^\/private(?=\/)/, "") : "");
      const target = norm(repoPath);
      const items = ui.data?.items ?? [];
      return (
        items.find(
          (it) => it.kind === "pullRequest" && norm(it.repoPath) === target && it.number === number,
        ) ?? null
      );
    },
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
