// The 3-column Unified Timeline Hub view:
// Left sidebar (#hub-sidebar): unified open work tree — synced repositories with nested
//              Issues & linked Pull Requests, collapsible Draft Plans, and Local Work (Open
//              Margin Notes & standalone threads), plus filter pills and search.
// Main canvas  (#hub):         persistent 3-column split inside the Hub pane:
//              Middle Column (resizable 300–520px or 56px milestone rail): interactive vertical
//              lifecycle timeline with live status, telemetry, chips, and stage selection.
//              Right Column (Contextual Action Workbench): stage-driven workspace hosting Triage
//              & Launch, PR Readiness & CI Checks, Merge Checklist, Plan handoff, and live
//              embedded `runsView` (Plan Gate, live runs, permissions, PR review, margin notes).

import { openCloseIssueModal, openCreateIssueModal } from "./hub-dialogs.js";
import { HUB_FILTERS, buildUnifiedHubModel, unifiedItemId } from "./hub-model.js";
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
import {
  actOnSecondClick,
  agentLogoIcon,
  el,
  keepFocus,
  postilCheckbox,
  radioArrowKeys,
  uiIcon,
  webUrl,
} from "./dom.js";
import {
  AUTO_SYNC_INTERVAL_MS,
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
import {
  TIMELINE_DEFAULT_WIDTH,
  clampTimelineWidth,
  resolveInspectedStage,
  shouldAutoCollapseTimeline,
} from "./timeline-model.js";
import { bindTimelineDivider, renderTimelineColumn } from "./timeline-view.js";

const POLL_SYNC_MS = 1000;
// How often the Hub looks again while only Autopilot launches wait to start.
const POLL_DEFERRED_MS = 10_000;
const TIMELINE_WIDTH_KEY = "postil.hubTimelineWidth.v2";
const TIMELINE_COLLAPSED_KEY = "postil.hubTimelineCollapsed";

function readTimelineWidth() {
  try {
    const raw = Number(localStorage.getItem(TIMELINE_WIDTH_KEY));
    if (Number.isFinite(raw) && raw > 0) return clampTimelineWidth(raw);
  } catch {
    // Ignore storage errors.
  }
  return TIMELINE_DEFAULT_WIDTH;
}

function saveTimelineWidth(width) {
  try {
    localStorage.setItem(TIMELINE_WIDTH_KEY, String(Math.round(width)));
  } catch {
    // Ignore storage errors.
  }
}

function readTimelineCollapsed() {
  try {
    return localStorage.getItem(TIMELINE_COLLAPSED_KEY) === "true";
  } catch {
    return false;
  }
}

function saveTimelineCollapsed(collapsed) {
  try {
    localStorage.setItem(TIMELINE_COLLAPSED_KEY, String(Boolean(collapsed)));
  } catch {
    // Ignore storage errors.
  }
}

function hubItemToUnifiedId(item) {
  if (!item) return null;
  return unifiedItemId(item.kind === "pullRequest" ? "pr" : "issue", item.repoPath, item.number);
}

function sentenceCase(text) {
  if (!text) return "";
  return text[0].toUpperCase() + text.slice(1);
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

// Visual identity for an Issue, open PR, or draft PR (icon glyph, CSS class, and label).
function itemKindMeta(item) {
  if (item.kind === "pullRequest") {
    return item.isDraft
      ? { icon: "prDraft", cls: "kind-pr kind-pr-draft", label: "Draft PR" }
      : { icon: "pr", cls: "kind-pr", label: "PR" };
  }
  return { icon: "issue", cls: "kind-issue", label: "Issue" };
}

export function hubView({
  hubEl,
  sidebarEl,
  issueDialogEl,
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
    autopilotOpen: false,
    eventsOpen: false,
    rosterExpanded: false,
    recent: [],
    // Unified Left Bar filter (`all | attention | active | github | plans | local`).
    filter: "all",
    priority: "all",
    query: "",
    // Paths of monitored repositories explicitly collapsed in the left sidebar tree.
    collapsedRepos: new Set(),
    // Item keys of parent issues whose nested PR children are explicitly collapsed in the tree.
    collapsedIssues: new Set(),
    plansSectionCollapsed: false,
    localSectionCollapsed: false,
    // Canonical unified item ID (`issue:...`, `pr:...`, `plan:...`, `thread:...`, `open-notes`).
    selectedId: null,
    // GitHub item key (`repoPath::kind::number`) when a GitHub item is selected.
    selectedKey: null,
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
    sidebarDigest: null,
    topBarDigest: null,
    topCrumbDigest: null,
    timelineDigest: null,
    wbHeaderDigest: null,
    wbDigest: null,
    embeddedSelectionKey: null,
    lastStageKey: null,
    // The minute the inspector's ages were drawn in: see `render`.
    inspMinute: null,
    timelineWidth: readTimelineWidth(),
    timelineCollapsed: readTimelineCollapsed(),
    autoCollapsed: false,
    autoCollapseOverridden: false,
    liveRaf: null,
    timelineClock: null,
    resizeObserver: null,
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
      // A sync the engineer asked for says why it failed, even once newer state is drawn.
      if (!background) onError(String(error.message ?? error));
      // A newer load replaced this one: its own end schedules the next poll.
      if (seq !== ui.loadSeq) return;
      // Polling goes on while the last state read says there is something to wait for, less
      // often each time it fails, or one failure would leave "Syncing…" up for good.
      ui.pollFailures += 1;
      syncPoll();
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
        if (!ui.shown) onBadgeChange?.(badge.openItems ?? 0);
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

  function buildModel(nowMs = Date.now()) {
    const threads = getThreads?.() ?? {};
    return buildUnifiedHubModel({
      hubView: ui.data,
      activeRepoPath: getActiveRepoPath?.() ?? null,
      pipelines: getPipelines?.() ?? [],
      threads,
      runs: gatherRunsForModel(),
      plans: getPlans?.() ?? [],
      notes: getNotes?.() ?? [],
      pinnedWorkKeys: collectPinnedWorkKeys(threads),
      filter: ui.filter,
      priority: ui.priority,
      query: ui.query,
      nowMs,
    });
  }

  function activeUnifiedItem(model) {
    if (!model || model.flatItems.length === 0) return null;
    if (ui.selectedId && model.flatItems.some((it) => it.id === ui.selectedId)) {
      return model.byId.get(ui.selectedId) ?? null;
    }
    for (const repo of model.repos) {
      for (const entry of repo.entries) {
        if (entry.matchedSelf) return entry.item;
        if (entry.children.length > 0) return entry.children[0];
      }
    }
    return model.flatItems[0] ?? null;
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
      expandParentIssuesForPr(unified.hubItem);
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

  function expandParentIssuesForPr(prItem) {
    for (const { issue } of linkedOpenIssuesForPr(prItem)) {
      ui.collapsedIssues.delete(itemKey(issue));
    }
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

  // Makes `item` the one inspected, with its recommended lane and the settings' gate. The
  // stage preview is kept: it is read by lane and kind (`fetchStagePreview`), not by item.
  function choose(item, settingsView) {
    ui.selectedKey = itemKey(item);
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
    expandParentIssuesForPr(item);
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
      onCreated(reply, repoPath) {
        ++ui.loadSeq;
        setHub(reply.hub);
        ui.filter = "all";
        ui.priority = "all";
        ui.query = "";
        ui.collapsedRepos.delete(repoPath);
        if (ui.dom) ui.dom.searchInput.value = "";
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
        ui.collapsedIssues.delete(closedKey);
        ui.manualStageByItem.delete(closedId);
        ui.reviewSubModeByItem.delete(closedId);
        ui.mergeSubModeByItem.delete(closedId);
        if (ui.selectedKey === closedKey) ui.selectedKey = null;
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

    // ---- Left Rail Sidebar (#hub-sidebar): Search, Priority, Icon Filter Bar & Flat Tree ----
    const sideFilters = el("div", "hub-side-controls");
    const FILTER_ICON = {
      all: "grid",
      attention: "bolt",
      active: "activity",
      github: "pr",
      plans: "plan",
      local: "terminal",
    };
    const filterPills = el("div", "hub-unified-filters");
    filterPills.setAttribute("role", "radiogroup");
    filterPills.setAttribute("aria-label", "Filter open items");
    const filterButtons = new Map();
    const filterCounts = new Map();
    for (const def of HUB_FILTERS) {
      const btn = el("button", `hub-unified-filter-btn filter-${def.id}`);
      btn.type = "button";
      btn.setAttribute("role", "radio");
      btn.setAttribute("aria-checked", String(ui.filter === def.id));
      btn.setAttribute("aria-label", def.label);
      btn.title = def.label;
      btn.dataset.filter = def.id;
      btn.append(uiIcon(FILTER_ICON[def.id] ?? "grid", "hub-filter-icon"));
      if (def.id === "attention" || def.id === "active") {
        const countEl = el("span", "hub-unified-filter-count", "");
        countEl.hidden = true;
        filterCounts.set(def.id, countEl);
        btn.append(countEl);
      }
      btn.addEventListener("click", () => {
        if (ui.filter === def.id) return;
        ui.filter = def.id;
        render();
      });
      filterButtons.set(def.id, btn);
      filterPills.append(btn);
    }
    radioArrowKeys([...filterButtons.values()]);

    const searchRow = el("div", "hub-side-search-row");
    const searchWrap = el("div", "hub-search-wrap");
    searchWrap.append(uiIcon("search", "hub-search-icon"));
    const searchInput = el("input", "field hub-search");
    searchInput.type = "text";
    searchInput.setAttribute("aria-label", "Filter issues and pull requests");
    searchInput.placeholder = "Filter…";
    searchInput.autocomplete = "off";
    searchInput.spellcheck = false;
    searchInput.addEventListener("input", () => {
      ui.query = searchInput.value;
      render();
    });
    // Escape clears what is typed, and in an empty box lets go of it, so the next Escape
    // leaves the Hub (app.js leaves a key typed in a box to the box).
    searchInput.addEventListener("keydown", (event) => {
      if (event.key !== "Escape") return;
      if (searchInput.value) {
        searchInput.value = "";
        ui.query = "";
        render();
      } else {
        searchInput.blur();
      }
    });
    searchWrap.append(searchInput);

    const prioSelect = el("select", "select hub-prio-select");
    prioSelect.setAttribute("aria-label", "Filter by priority");
    prioSelect.title = "Filter by priority";
    for (const [val, label] of [
      ["all", "P"],
      ["P0", "P0"],
      ["P1", "P1"],
      ["P2", "P2"],
      ["P3", "P3"],
    ]) {
      const opt = el("option", "", label);
      opt.value = val;
      prioSelect.append(opt);
    }
    prioSelect.addEventListener("change", () => {
      ui.priority = prioSelect.value;
      render();
    });
    searchRow.append(searchWrap, prioSelect);
    sideFilters.append(searchRow, filterPills);

    const sideTree = el("div", "hub-side-tree");
    const sideFoot = el("div", "hub-side-foot");
    if (sidebarEl) {
      sidebarEl.replaceChildren(sideFilters, sideTree, sideFoot);
    }

    // ---- Main Canvas (#hub): Top Bar + Persistent 3-Column Timeline & Action Workbench ----
    const shell = el("div", "hub-shell");
    const mainPane = el("section", "pane hub-main");
    mainPane.id = "hub-inspector";

    const topBar = el("header", "hub-head hub-top-bar");
    topBar.dataset.drag = "";
    const titleRow = el("div", "hub-head-row");
    const crumbWrap = el("div", "hub-top-left");
    const topCrumb = el("span", "hub-top-crumb");
    topCrumb.hidden = true;

    const autopilotBtn = el("button", "hub-autopilot-pill");
    autopilotBtn.type = "button";
    autopilotBtn.dataset.state = "off";
    autopilotBtn.setAttribute("aria-label", "Autopilot");
    autopilotBtn.setAttribute("aria-haspopup", "dialog");
    autopilotBtn.setAttribute("aria-expanded", "false");
    const autopilotIcon = uiIcon("bolt", "hub-autopilot-icon");
    const autopilotDot = el("span", "hub-autopilot-dot");
    autopilotDot.setAttribute("aria-hidden", "true");
    const autopilotLabel = el("span", "hub-autopilot-label", "");
    autopilotLabel.hidden = true;
    autopilotBtn.append(autopilotIcon, autopilotDot, autopilotLabel);
    autopilotBtn.addEventListener("click", () => {
      ui.autopilotOpen = !ui.autopilotOpen;
      if (ui.autopilotOpen) ui.eventsOpen = false;
      renderTopBar(ui.dom);
    });
    crumbWrap.append(el("h1", "hub-title", "Hub"), topCrumb);

    const controls = el("div", "hub-queue-controls");
    const activityBtn = el("button", "icon-button hub-top-icon-btn hub-activity-btn");
    activityBtn.type = "button";
    activityBtn.title = "Activity";
    activityBtn.setAttribute("aria-label", "Activity");
    activityBtn.setAttribute("aria-haspopup", "dialog");
    activityBtn.setAttribute("aria-expanded", "false");
    const activityBadge = el("span", "hub-activity-count");
    activityBadge.hidden = true;
    activityBtn.append(uiIcon("bell"), activityBadge);
    activityBtn.addEventListener("click", () => {
      ui.eventsOpen = !ui.eventsOpen;
      if (ui.eventsOpen) ui.autopilotOpen = false;
      renderTopBar(ui.dom);
    });

    const syncBtn = el("button", "icon-button hub-top-icon-btn hub-sync-btn");
    syncBtn.type = "button";
    syncBtn.title = "Sync repositories";
    syncBtn.setAttribute("aria-label", "Sync repositories");
    const syncIcon = uiIcon("refresh");
    syncBtn.append(syncIcon);
    syncBtn.addEventListener("click", () => void load({ sync: true }));

    const newIssueBtn = el("button", "button primary hub-top-primary-icon hub-new-issue-btn");
    newIssueBtn.type = "button";
    newIssueBtn.title = "New Issue";
    newIssueBtn.setAttribute("aria-label", "New Issue");
    newIssueBtn.append(uiIcon("plus"));
    newIssueBtn.addEventListener("click", () => openCreateIssueDialog());

    const wbToggleBtn = el("button", "icon-button hub-top-icon-btn");
    wbToggleBtn.id = "hub-toggle-workbench";
    wbToggleBtn.type = "button";
    wbToggleBtn.title = "Toggle timeline rail / expand workbench (⌥⌘B)";
    wbToggleBtn.append(uiIcon("panelRight"));
    wbToggleBtn.addEventListener("click", () => setTimelineCollapsed(!ui.timelineCollapsed));

    controls.append(autopilotBtn, activityBtn, syncBtn, newIssueBtn, wbToggleBtn);
    titleRow.append(crumbWrap, controls);
    topBar.append(titleRow);

    const ghBanner = el("div", "hub-banner hub-main-banner");
    ghBanner.hidden = true;
    const autopilotPanel = el("div", "hub-drawer-panel");
    autopilotPanel.hidden = true;
    const eventsPanel = el("div", "hub-drawer-panel");
    eventsPanel.hidden = true;

    const inspBody = el("div", "hub-detail-stage");
    const emptyStage = el("div", "hub-empty-stage");
    emptyStage.hidden = true;

    const stageGrid = el("div", "hub-stage-grid");
    stageGrid.hidden = true;
    const timelineCol = el("aside", "hub-timeline-col");
    timelineCol.setAttribute("aria-label", "Lifecycle timeline");
    const timelineDivider = el("div", "hub-timeline-divider");
    timelineDivider.setAttribute("role", "separator");
    timelineDivider.setAttribute("aria-orientation", "vertical");
    timelineDivider.setAttribute("aria-label", "Resize timeline column");
    timelineDivider.tabIndex = 0;

    const workbenchCol = el("section", "hub-stage-workbench");
    workbenchCol.setAttribute("aria-label", "Stage action workbench");
    const wbHeader = el("header", "hub-stage-wb-header");
    const wbScroll = el("div", "hub-stage-wb-body");
    const wbEmbedded = el("div", "hub-stage-wb-embedded");
    wbEmbedded.hidden = true;
    const wbFooter = el("footer", "hub-insp-foot");
    wbFooter.hidden = true;
    workbenchCol.append(wbHeader, wbScroll, wbEmbedded, wbFooter);

    stageGrid.append(timelineCol, timelineDivider, workbenchCol);
    inspBody.append(emptyStage, stageGrid);
    mainPane.append(topBar, ghBanner, autopilotPanel, eventsPanel, inspBody);

    shell.append(mainPane);
    hubEl.replaceChildren(shell);

    bindTimelineDivider(timelineDivider, {
      getShellWidth: () => stageGrid.clientWidth || shell.clientWidth || 1200,
      getWidth: () => ui.timelineWidth,
      onChange: (width) => {
        ui.timelineWidth = width;
        saveTimelineWidth(width);
        syncTimelineLayout();
      },
      onReset: (width) => {
        ui.timelineWidth = width;
        saveTimelineWidth(width);
        syncTimelineLayout();
      },
    });

    if (typeof ResizeObserver !== "undefined") {
      ui.resizeObserver = new ResizeObserver((entries) => {
        const width = entries[0]?.contentRect?.width ?? 0;
        if (width <= 0) return;
        const nextAuto = shouldAutoCollapseTimeline(width);
        if (!nextAuto) ui.autoCollapseOverridden = false;
        const autoChanged = nextAuto !== ui.autoCollapsed;
        ui.autoCollapsed = nextAuto;
        // Always schedule a layout clamp on width changes without mutating saved `timelineWidth`.
        if (autoChanged) {
          scheduleLiveRefresh();
        } else if (ui.shown) {
          requestAnimationFrame(() => syncTimelineLayout());
        }
      });
      ui.resizeObserver.observe(shell);
    }

    ui.dom = {
      shell,
      sideTree,
      sideFoot,
      filterButtons,
      filterCounts,
      topCrumb,
      newIssueBtn,
      wbToggleBtn,
      autopilotBtn,
      autopilotLabel,
      autopilotPanel,
      activityBtn,
      activityBadge,
      eventsPanel,
      prioSelect,
      syncBtn,
      syncIcon,
      searchInput,
      ghBanner,
      inspBody,
      emptyStage,
      stageGrid,
      timelineCol,
      timelineDivider,
      workbenchCol,
      wbHeader,
      wbScroll,
      wbEmbedded,
      wbFooter,
    };
    syncTimelineLayout();
    return ui.dom;
  }

  function isTimelineCollapsed() {
    return ui.timelineCollapsed || (ui.autoCollapsed && !ui.autoCollapseOverridden);
  }

  function syncTimelineLayout() {
    if (!ui.dom) return;
    const collapsed = isTimelineCollapsed();
    const expanded = !collapsed;
    const shellWidth = ui.dom.stageGrid.clientWidth || ui.dom.shell.clientWidth || 0;
    const drawnWidth =
      shellWidth > 0 ? clampTimelineWidth(ui.timelineWidth, shellWidth) : ui.timelineWidth;
    ui.dom.wbToggleBtn.setAttribute("aria-pressed", String(expanded));
    ui.dom.wbToggleBtn.setAttribute(
      "aria-label",
      expanded ? "Collapse timeline to expand workbench" : "Expand timeline column",
    );
    ui.dom.stageGrid.style.setProperty("--hub-timeline-width", `${drawnWidth}px`);
    ui.dom.stageGrid.classList.toggle("is-timeline-collapsed", collapsed);
    ui.dom.timelineDivider.tabIndex = collapsed ? -1 : 0;
  }

  function setTimelineCollapsed(collapsed) {
    const currentlyCollapsed = isTimelineCollapsed();
    if (currentlyCollapsed === collapsed) return;
    if (collapsed) {
      ui.timelineCollapsed = true;
      ui.autoCollapseOverridden = false;
    } else {
      ui.timelineCollapsed = false;
      if (ui.autoCollapsed) ui.autoCollapseOverridden = true;
    }
    saveTimelineCollapsed(ui.timelineCollapsed);
    syncTimelineLayout();
    if (ui.shown) render();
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
          expandParentIssuesForPr(selected.hubItem);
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

    syncTimelineLayout();
    syncTimelineClock(Boolean(selected?.timeline?.isActive));

    const minuteBucket = Math.floor(nowMs / 60_000);
    const topBarDigest = JSON.stringify([
      minuteBucket,
      ui.eventsOpen,
      ui.autopilotOpen,
      ui.autopilot !== null,
      ui.autopilot?.enabled ?? false,
      ui.autopilot?.paused ?? false,
      ui.autopilot?.activeCount ?? 0,
      ui.autopilot?.pendingCount ?? 0,
      ui.autopilot?.entries?.length ?? 0,
      ui.autopilot?.entries?.[0]?.id ?? null,
      ui.data?.unreadEvents ?? 0,
      (ui.data?.events ?? []).slice(0, 20).map((e) => [e.id, e.read]),
      Boolean(ui.data?.syncing),
      Boolean(ui.data?.ghAvailable),
      Boolean(ui.data?.ghScanning),
      Boolean(ui.data?.listNotSaved),
      (ui.data?.repos ?? []).length,
      (ui.data?.repos ?? []).some((r) => r.exists),
    ]);
    const sidebarDigest = JSON.stringify([
      ui.filter,
      ui.priority,
      ui.query,
      model.counts,
      [...ui.collapsedRepos],
      [...ui.collapsedIssues],
      ui.plansSectionCollapsed,
      ui.localSectionCollapsed,
      (ui.data?.repos ?? []).map((r) => [r.path, r.name, r.selected, r.syncing, r.error, r.exists]),
      ui.recent,
      Boolean(ui.data?.syncing),
      selected?.id ?? null,
      model.flatItems.map((it) => [
        it.id,
        it.title,
        it.hubItem?.priority ?? null,
        it.hubItem?.isDraft ?? null,
        it.timeline?.microBadge ?? null,
        it.timeline?.tone ?? null,
        Boolean(it.timeline?.needsAttention),
        Boolean(it.timeline?.isActive),
      ]),
    ]);

    if (topBarDigest !== ui.topBarDigest) {
      ui.topBarDigest = topBarDigest;
      renderTopBar(dom);
    }
    if (sidebarDigest !== ui.sidebarDigest) {
      ui.sidebarDigest = sidebarDigest;
      const treeScroll = dom.sideTree.scrollTop;
      const focusedKey = dom.sideTree.contains(document.activeElement)
        ? document.activeElement.closest("[data-key]")?.dataset.key
        : undefined;
      keepFocus(dom.sideTree, () => renderSidebarContent(dom, model, selected));
      dom.sideTree.scrollTop = treeScroll;
      if (focusedKey !== undefined) {
        const card = [...dom.sideTree.querySelectorAll("[data-key]")].find(
          (each) => each.dataset.key === focusedKey,
        );
        card?.focus();
      }
    }

    renderStageContent(dom, model, selected, settingsView, minuteBucket, localPipelineIds);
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

  function renderTopBar(dom) {
    const syncing = Boolean(ui.data?.syncing);
    const hasExistingRepo = Boolean(ui.data?.repos?.some((r) => r.exists));
    const ghAvailable = Boolean(ui.data?.ghAvailable);
    dom.newIssueBtn.disabled = !hasExistingRepo || !ghAvailable;
    dom.newIssueBtn.title = !hasExistingRepo
      ? "Add a repository first to create an issue"
      : !ghAvailable
        ? "Install and authenticate GitHub CLI (`gh`) to create issues"
        : "Create a new GitHub issue";

    const ap = ui.autopilot;
    dom.autopilotBtn.setAttribute("aria-expanded", String(ui.autopilotOpen));
    if (!ap?.enabled) {
      dom.autopilotBtn.dataset.state = "off";
      dom.autopilotLabel.textContent = "";
      dom.autopilotLabel.hidden = true;
      dom.autopilotBtn.title = "Autopilot: Off — click to configure";
      dom.autopilotBtn.setAttribute("aria-label", "Autopilot: Off");
    } else if (ap.paused) {
      dom.autopilotBtn.dataset.state = "paused";
      dom.autopilotLabel.textContent = ap.pendingCount > 0 ? `${ap.pendingCount}` : "Paused";
      dom.autopilotLabel.hidden = false;
      const label =
        ap.pendingCount > 0
          ? `Autopilot: Paused (${ap.pendingCount} waiting)`
          : "Autopilot: Paused";
      dom.autopilotBtn.title = label;
      dom.autopilotBtn.setAttribute("aria-label", label);
    } else {
      dom.autopilotBtn.dataset.state = "active";
      const total = (ap.activeCount ?? 0) + (ap.pendingCount ?? 0);
      dom.autopilotLabel.textContent = total > 0 ? `${total}` : "Auto";
      dom.autopilotLabel.hidden = false;
      const counts = [
        ap.activeCount > 0 ? `${ap.activeCount} active` : "",
        ap.pendingCount > 0 ? `${ap.pendingCount} waiting` : "",
      ].filter(Boolean);
      const label = counts.length > 0 ? `Autopilot (${counts.join(", ")})` : "Autopilot: Active";
      dom.autopilotBtn.title = label;
      dom.autopilotBtn.setAttribute("aria-label", label);
    }

    if (ui.autopilotOpen) {
      dom.autopilotPanel.hidden = false;
      const prevApScroll = dom.autopilotPanel.querySelector(".hub-events-list")?.scrollTop ?? 0;
      const head = el("div", "hub-drawer-head");
      const statusText = !ap
        ? "Loading Autopilot status…"
        : !ap.enabled
          ? "Autopilot is turned off."
          : ap.paused
            ? `Paused · ${ap.pendingCount ?? 0} queued`
            : `Active · ${ap.activeCount ?? 0} running, ${ap.pendingCount ?? 0} queued`;
      head.append(el("span", "hub-drawer-title", `Autopilot — ${statusText}`));
      const apActions = el("div", "hub-drawer-actions");
      if (!ap) {
        // Still loading status; only Rules and Close are shown.
      } else if (ap.enabled) {
        const pauseBtn = el("button", "button primary", ap.paused ? "Resume" : "Pause");
        pauseBtn.type = "button";
        pauseBtn.dataset.focusKey = "ap-pause";
        pauseBtn.disabled = ui.autopilotBusy;
        pauseBtn.addEventListener("click", () => void mutateAutopilot({ paused: !ap.paused }));
        const offBtn = el("button", "button", "Turn Off");
        offBtn.type = "button";
        offBtn.dataset.focusKey = "ap-off";
        offBtn.disabled = ui.autopilotBusy;
        offBtn.addEventListener(
          "click",
          () => void mutateAutopilot({ enabled: false, paused: false }),
        );
        apActions.append(pauseBtn, offBtn);
      } else {
        const onBtn = el("button", "button primary", "Enable Autopilot");
        onBtn.type = "button";
        onBtn.dataset.focusKey = "ap-on";
        onBtn.disabled = ui.autopilotBusy;
        onBtn.addEventListener(
          "click",
          () => void mutateAutopilot({ enabled: true, paused: false }),
        );
        apActions.append(onBtn);
      }
      const cfgBtn = el("button", "button", "Rules…");
      cfgBtn.type = "button";
      cfgBtn.dataset.focusKey = "ap-rules";
      cfgBtn.addEventListener("click", () => {
        ui.autopilotOpen = false;
        renderTopBar(dom);
        openSettings?.("autopilot");
      });
      const closeBtn = el("button", "icon-button");
      closeBtn.type = "button";
      closeBtn.dataset.focusKey = "ap-close";
      closeBtn.setAttribute("aria-label", "Close Autopilot panel");
      closeBtn.append(uiIcon("close"));
      closeBtn.addEventListener("click", () => {
        ui.autopilotOpen = false;
        renderTopBar(dom);
      });
      apActions.append(cfgBtn, closeBtn);
      head.append(apActions);

      const entries = ap?.entries ?? [];
      const body = el("div", "hub-events-list");
      if (!ap) {
        body.append(el("p", "hub-insp-hint", "Loading Autopilot status…"));
      } else if (entries.length === 0) {
        body.append(el("p", "hub-insp-hint", "No Autopilot decisions recorded yet."));
      } else {
        for (const entry of entries.slice(0, 12)) {
          const row = el("div", "hub-ap-entry");
          const actionText = sentenceCase(entry.outcome || "event");
          const isWarn = /defer|skip|fail|block|error/i.test(actionText);
          const itemRef = [entry.repoName, entry.number ? `#${entry.number}` : ""]
            .filter(Boolean)
            .join(" ");
          const heading = [itemRef, entry.title].filter(Boolean).join(" · ");
          const label = [heading, entry.detail].filter(Boolean).join(" — ") || entry.rule || "";
          row.append(
            el("span", `hub-event-tag${isWarn ? " is-alert" : ""}`, actionText),
            el("span", "hub-event-title", label),
            el("span", "hub-event-meta", formatAge(entry.timestamp ?? "")),
          );
          body.append(row);
        }
      }
      keepFocus(dom.autopilotPanel, () => dom.autopilotPanel.replaceChildren(head, body));
      const nextApList = dom.autopilotPanel.querySelector(".hub-events-list");
      if (nextApList) nextApList.scrollTop = prevApScroll;
    } else {
      dom.autopilotPanel.hidden = true;
      dom.autopilotPanel.replaceChildren();
    }

    dom.syncBtn.disabled = syncing || (ui.data?.repos?.length ?? 0) === 0;
    dom.syncIcon.classList.toggle("spinning", syncing);
    const syncIntervalSecs =
      getSettingsView?.()?.settings?.autopilot?.syncIntervalSecs ?? AUTO_SYNC_INTERVAL_MS / 1000;
    const intervalLabel =
      syncIntervalSecs < 60 ? `${syncIntervalSecs}s` : `${Math.round(syncIntervalSecs / 60)}m`;
    const lastAge = ui.lastAutoSyncMs ? formatAge(Math.floor(ui.lastAutoSyncMs / 1000)) : "";
    dom.syncBtn.title = lastAge
      ? `Sync now · Auto-syncs every ${intervalLabel} · Last synced ${lastAge}`
      : `Sync now · Auto-syncs every ${intervalLabel}`;

    if (ui.data?.listNotSaved) {
      dom.ghBanner.hidden = false;
      dom.ghBanner.textContent =
        "A newer Postil wrote this list: changes made to it here last only until this window closes.";
    } else if (ui.data && !ui.data.ghAvailable && !ui.data.ghScanning) {
      dom.ghBanner.hidden = false;
      dom.ghBanner.textContent =
        "GitHub CLI (`gh`) was not found on PATH. Install `gh` and run `gh auth login` to sync open issues and pull requests.";
    } else {
      dom.ghBanner.hidden = true;
      dom.ghBanner.textContent = "";
    }

    const allEvents = ui.data?.events ?? [];
    const unreadEvents = allEvents.filter((ev) => !ev.read);
    const activityLabel =
      unreadEvents.length > 0 ? `Activity (${unreadEvents.length} unread)` : "Activity";
    dom.activityBtn.setAttribute("aria-expanded", String(ui.eventsOpen));
    dom.activityBtn.setAttribute("aria-label", activityLabel);
    dom.activityBtn.title = activityLabel;
    dom.activityBadge.hidden = unreadEvents.length === 0;
    dom.activityBadge.textContent = unreadEvents.length > 99 ? "99+" : String(unreadEvents.length);

    if (ui.eventsOpen) {
      dom.eventsPanel.hidden = false;
      const prevEvScroll = dom.eventsPanel.querySelector(".hub-events-list")?.scrollTop ?? 0;
      const head = el("div", "hub-drawer-head");
      head.append(
        el(
          "span",
          "hub-drawer-title",
          unreadEvents.length > 0 ? `Activity · ${unreadEvents.length} unread` : "Recent Activity",
        ),
      );
      const evActs = el("div", "hub-drawer-actions");
      if (unreadEvents.length > 0) {
        const markAllBtn = el("button", "button hub-icon-btn", "Mark all read");
        markAllBtn.type = "button";
        markAllBtn.dataset.focusKey = "ev-mark-all";
        markAllBtn.addEventListener("click", () => void markEventsRead(null));
        evActs.append(markAllBtn);
      }
      const closeEv = el("button", "icon-button");
      closeEv.type = "button";
      closeEv.dataset.focusKey = "ev-close";
      closeEv.setAttribute("aria-label", "Close Activity");
      closeEv.append(uiIcon("close"));
      closeEv.addEventListener("click", () => {
        ui.eventsOpen = false;
        renderTopBar(dom);
      });
      evActs.append(closeEv);
      head.append(evActs);

      const list = el("div", "hub-events-list");
      const shownEvents = unreadEvents.length > 0 ? unreadEvents : allEvents.slice(0, 12);
      if (shownEvents.length === 0) {
        list.append(el("p", "hub-insp-hint", "No recent repository events."));
      } else {
        for (const ev of shownEvents.slice(0, 20)) {
          const row = el("button", `hub-event-row${ev.read ? " is-read" : ""}`);
          row.type = "button";
          const isAlert =
            ev.eventKind === "prCiFailed" ||
            ev.eventKind === "prConflicting" ||
            ev.eventKind === "prChangesRequested" ||
            ev.priority === "P0";
          row.append(
            el("span", `hub-event-tag${isAlert ? " is-alert" : ""}`, ev.summary),
            el("span", "hub-event-title", `${ev.repoName} #${ev.number} · ${ev.title}`),
            el("span", "hub-event-meta", formatAge(ev.timestamp ?? ev.createdAt)),
          );
          row.addEventListener("click", () => {
            ui.eventsOpen = false;
            renderTopBar(dom);
            void openEvent(ev);
          });
          list.append(row);
        }
      }
      keepFocus(dom.eventsPanel, () => dom.eventsPanel.replaceChildren(head, list));
      const nextEvList = dom.eventsPanel.querySelector(".hub-events-list");
      if (nextEvList) nextEvList.scrollTop = prevEvScroll;
    } else {
      dom.eventsPanel.hidden = true;
      dom.eventsPanel.replaceChildren();
    }
  }

  // Renders the left rail's Unified Open Items tree: filter pills, synced repositories with
  // nested Issues & linked Pull Requests, collapsible Draft Plans, and Local Work (Open Margin
  // Notes & active standalone threads), plus recent projects and Add repository below.
  function renderSidebarContent(dom, model, selected) {
    for (const def of HUB_FILTERS) {
      const btn = dom.filterButtons.get(def.id);
      if (!btn) continue;
      btn.setAttribute("aria-checked", String(ui.filter === def.id));
      const n = model.counts?.[def.id] ?? 0;
      const label = def.id === "all" || n <= 0 ? def.label : `${def.label} (${n})`;
      btn.title = label;
      btn.setAttribute("aria-label", label);
      const countEl = dom.filterCounts.get(def.id);
      if (countEl) {
        countEl.textContent = n > 0 ? (n > 9 ? "9+" : String(n)) : "";
        countEl.hidden = n <= 0;
      }
    }
    dom.prioSelect.value = ui.priority;

    const buildMicroBadge = (unified, { hideLinkedPrBadge = false, collapsedPrs = [] } = {}) => {
      if (collapsedPrs.length > 0) {
        const label =
          collapsedPrs.length > 1 ? `${collapsedPrs.length} PRs` : `PR #${collapsedPrs[0].number}`;
        return el("span", "hub-micro-badge tone-done", label);
      }
      const badge = unified.timeline?.microBadge;
      if (!badge) return null;
      if (unified.hubItem?.priority && badge.label === unified.hubItem.priority) return null;
      if (hideLinkedPrBadge && /^PR\b/i.test(badge.label)) return null;
      return el("span", `hub-micro-badge tone-${badge.tone || "neutral"}`, badge.label);
    };

    const buildTreeItemButton = (
      unified,
      { isChildPr = false, hideLinkedPrBadge = false, collapsedPrs = [], isContext = false } = {},
    ) => {
      const item = unified.hubItem;
      const key = itemKey(item);
      const isSelected = Boolean(selected && selected.id === unified.id);
      const meta = itemKindMeta(item);
      const prioMeta = PRIORITY_META[item.priority] ?? PRIORITY_META.P2;
      const pipe = unified.pipeline ?? item.pipeline ?? null;
      const activePipe = isPipelineActive(pipe);
      const needsAttention = Boolean(unified.timeline?.needsAttention);
      const stateClass = needsAttention
        ? " is-gate"
        : activePipe || unified.timeline?.isActive
          ? " is-working"
          : "";
      const btn = el(
        "button",
        `inbox-sub-row hub-tree-item hub-card ${meta.cls}${isChildPr ? " hub-tree-pr-child" : ""}${isContext ? " hub-tree-context" : ""}${stateClass}${isSelected ? " selected" : ""}`,
      );
      btn.type = "button";
      btn.dataset.key = key;
      btn.dataset.unifiedId = unified.id;
      btn.dataset.focusKey = `hub-item:${key}`;
      btn.setAttribute("aria-label", `${meta.label} #${item.number}: ${item.title}`);
      if (isSelected) btn.setAttribute("aria-current", "true");
      btn.title = `${meta.label} #${item.number} · ${item.title}`;

      const topLine = el("div", "hub-tree-item-top");
      const idGroup = el("span", "hub-tree-item-id");
      const kindBadge = el("span", `hub-tree-kind-badge ${meta.cls}`);
      kindBadge.setAttribute("aria-hidden", "true");
      kindBadge.append(uiIcon(meta.icon, `hub-tree-kind-icon ${meta.cls}`));
      idGroup.append(kindBadge, el("span", `hub-tree-num ${meta.cls}`, `#${item.number}`));
      topLine.append(idGroup);
      const rightBadges = el("span", "hub-tree-right-badges");
      const micro = buildMicroBadge(unified, { hideLinkedPrBadge, collapsedPrs });
      if (micro) rightBadges.append(micro);
      rightBadges.append(el("span", `hub-tree-prio tone-${prioMeta.tone}`, item.priority));
      topLine.append(rightBadges);
      btn.append(topLine, el("div", "hub-tree-item-title", item.title));
      btn.addEventListener("click", () => selectUnifiedItem(unified, { fromUser: true }));
      return btn;
    };

    const buildSpecialItemButton = (unified) => {
      const isSelected = Boolean(selected && selected.id === unified.id);
      const iconName =
        unified.kind === "plan" ? "plan" : unified.kind === "open-notes" ? "note" : "terminal";
      const kindCls = unified.kind === "plan" ? "kind-plan" : "kind-local";
      const stateClass = unified.timeline?.needsAttention
        ? " is-gate"
        : unified.timeline?.isActive
          ? " is-working"
          : "";
      const btn = el(
        "button",
        `inbox-sub-row hub-tree-item hub-card ${kindCls}${stateClass}${isSelected ? " selected" : ""}`,
      );
      btn.type = "button";
      btn.dataset.key = unified.id;
      btn.dataset.unifiedId = unified.id;
      btn.dataset.focusKey = `hub-item:${unified.id}`;
      btn.setAttribute("aria-label", unified.title);
      if (isSelected) btn.setAttribute("aria-current", "true");
      btn.title = unified.title;

      const topLine = el("div", "hub-tree-item-top");
      const idGroup = el("span", "hub-tree-item-id");
      const kindBadge = el("span", `hub-tree-kind-badge ${kindCls}`);
      kindBadge.setAttribute("aria-hidden", "true");
      kindBadge.append(uiIcon(iconName, `hub-tree-kind-icon ${kindCls}`));
      const shortTag =
        unified.kind === "plan"
          ? unified.plan?.id || "Plan"
          : unified.kind === "open-notes"
            ? "Notes"
            : unified.threadId || "Local";
      idGroup.append(kindBadge, el("span", `hub-tree-num ${kindCls}`, shortTag));
      topLine.append(idGroup);
      const rightBadges = el("span", "hub-tree-right-badges");
      const micro = buildMicroBadge(unified);
      if (micro) rightBadges.append(micro);
      topLine.append(rightBadges);
      btn.append(topLine, el("div", "hub-tree-item-title", unified.title));
      btn.addEventListener("click", () => selectUnifiedItem(unified, { fromUser: true }));
      return btn;
    };

    const repos = ui.data?.repos ?? [];
    const repoMetaByPath = new Map(repos.map((r) => [r.path, r]));
    const showRepos = ui.filter !== "plans" && ui.filter !== "local";
    const treeFrag = document.createDocumentFragment();

    if (showRepos) {
      if (model.repos.length === 0) {
        treeFrag.append(
          el("div", "inbox-empty", "Add a repository below to sync its issues and pull requests."),
        );
      } else {
        const head = el("div", "hub-side-section-head");
        head.append(
          el("span", "hub-side-section-title", "Repositories"),
          el("span", "hub-side-section-count", String(model.repos.length)),
        );
        treeFrag.append(head);
        for (const repoModel of model.repos) {
          const repo = repoMetaByPath.get(repoModel.path) ?? {
            path: repoModel.path,
            name: repoModel.name,
            selected: repoModel.selected,
            syncing: repoModel.syncing,
            error: repoModel.error,
            exists: true,
          };
          const repoTree = repoModel.entries ?? [];
          const repoVisibleCount = repoTree.reduce(
            (sum, entry) => sum + (entry.matchedSelf ? 1 : 0) + entry.children.length,
            0,
          );
          const expanded = repo.selected && !ui.collapsedRepos.has(repo.path);

          const node = el("div", "inbox-node hub-repo-node");
          const row = el(
            "div",
            `hub-tree-repo-row${repo.selected ? " selected" : ""}${repo.error ? " has-error" : ""}`,
          );

          const disclosure = el("button", `inbox-disclosure${expanded ? " expanded" : ""}`, "▸");
          disclosure.type = "button";
          disclosure.tabIndex = -1;
          disclosure.disabled = !repo.selected;
          disclosure.setAttribute(
            "aria-label",
            expanded ? `Collapse ${repo.name}` : `Expand ${repo.name}`,
          );
          disclosure.setAttribute("aria-expanded", String(expanded));
          disclosure.addEventListener("click", (event) => {
            event.stopPropagation();
            if (ui.collapsedRepos.has(repo.path)) ui.collapsedRepos.delete(repo.path);
            else ui.collapsedRepos.add(repo.path);
            render();
          });

          const toggle = postilCheckbox({
            checked: repo.selected,
            ariaLabel: `Include ${repo.name} in Hub`,
            title: "Include in Hub sync",
            onChange: (checked) =>
              mutateRepo({ action: "select", path: repo.path, selected: checked }),
          });
          toggle.dataset.focusKey = `repo:${repo.path}`;

          const nameBtn = el("button", "hub-tree-repo-btn");
          nameBtn.type = "button";
          nameBtn.dataset.focusKey = `repo-toggle:${repo.path}`;
          const branch = repo.branch || (repo.exists ? "detached" : "missing");
          nameBtn.title = repo.error
            ? `${repo.error}\n${repo.path} (${branch})`
            : `${repo.path} (${branch})`;
          nameBtn.append(el("span", "hub-tree-repo-name", repo.name));
          nameBtn.addEventListener("click", () => {
            if (!repo.selected) {
              void mutateRepo({ action: "select", path: repo.path, selected: true });
              return;
            }
            if (ui.collapsedRepos.has(repo.path)) ui.collapsedRepos.delete(repo.path);
            else ui.collapsedRepos.add(repo.path);
            render();
          });

          let statusBadge = null;
          if (repo.syncing) {
            statusBadge = el("span", "hub-tree-repo-count tone-live", "syncing…");
          } else if (repo.error) {
            statusBadge = el("span", "hub-tree-repo-count tone-failed", "error");
          } else if (repo.selected) {
            statusBadge = el("span", "hub-tree-repo-count", String(repoVisibleCount));
          }

          const repoActions = el("div", "hub-tree-repo-actions");
          const openBtn = el("button", "icon-button hub-tree-repo-act");
          openBtn.type = "button";
          openBtn.disabled = !repo.exists;
          openBtn.title = `Open ${repo.name} in Code`;
          openBtn.setAttribute("aria-label", `Open ${repo.name} in Code`);
          openBtn.append(uiIcon("code"));
          openBtn.addEventListener("click", (event) => {
            event.stopPropagation();
            openRepo(repo.path);
          });

          const removeBtn = el("button", "icon-button hub-tree-repo-act hub-repo-remove");
          removeBtn.type = "button";
          removeBtn.append(uiIcon("close"));
          removeBtn.setAttribute("aria-label", `Stop monitoring ${repo.name}`);
          removeBtn.title = "Stop monitoring (click twice to confirm)";
          const resetRemove = () => {
            removeBtn.classList.remove("armed");
            removeBtn.replaceChildren(uiIcon("close"));
          };
          actOnSecondClick(removeBtn, {
            area: row,
            arm: () => {
              removeBtn.classList.add("armed");
              removeBtn.textContent = "Remove?";
            },
            disarm: resetRemove,
            act: () => {
              resetRemove();
              void mutateRepo({ action: "remove", path: repo.path });
            },
          });
          removeBtn.addEventListener("click", (event) => event.stopPropagation());
          repoActions.append(openBtn, removeBtn);

          row.append(disclosure, toggle, nameBtn);
          if (statusBadge) row.append(statusBadge);
          row.append(repoActions);
          node.append(row);

          if (expanded) {
            const childWrap = el("div", "inbox-children hub-tree-children");
            if (repoTree.length === 0) {
              const emptyMsg = repo.syncing
                ? "Syncing issues & PRs…"
                : ui.query.trim() || ui.priority !== "all" || ui.filter !== "all"
                  ? "No matching items"
                  : "No open issues or PRs";
              childWrap.append(el("div", "hub-tree-empty", emptyMsg));
            } else {
              for (const entry of repoTree) {
                if (entry.children.length === 0) {
                  childWrap.append(buildTreeItemButton(entry.item));
                  continue;
                }
                const issueKey = itemKey(entry.item.hubItem);
                const isCollapsed = entry.matchedSelf && ui.collapsedIssues.has(issueKey);
                const hasSelectedChild = Boolean(
                  selected && entry.children.some((c) => c.id === selected.id),
                );
                const branch = el(
                  "div",
                  `hub-issue-branch${hasSelectedChild ? " has-selected-child" : ""}${isCollapsed ? " is-collapsed" : ""}`,
                );
                const parentRow = el("div", "hub-issue-parent-row");
                const issueToggle = el(
                  "button",
                  `inbox-disclosure hub-issue-disclosure${isCollapsed ? "" : " expanded"}`,
                  "▸",
                );
                issueToggle.type = "button";
                issueToggle.disabled = !entry.matchedSelf;
                issueToggle.dataset.focusKey = `hub-issue-toggle:${issueKey}`;
                issueToggle.setAttribute(
                  "aria-label",
                  isCollapsed
                    ? `Expand linked pull requests for #${entry.item.number}`
                    : `Collapse linked pull requests for #${entry.item.number}`,
                );
                issueToggle.setAttribute("aria-expanded", String(!isCollapsed));
                issueToggle.addEventListener("click", (event) => {
                  event.stopPropagation();
                  if (!entry.matchedSelf) return;
                  if (ui.collapsedIssues.has(issueKey)) ui.collapsedIssues.delete(issueKey);
                  else ui.collapsedIssues.add(issueKey);
                  render();
                });
                parentRow.append(
                  issueToggle,
                  buildTreeItemButton(entry.item, {
                    hideLinkedPrBadge: !isCollapsed,
                    collapsedPrs: isCollapsed ? entry.children : [],
                    isContext: !entry.matchedSelf,
                  }),
                );
                branch.append(parentRow);
                if (!isCollapsed) {
                  const prList = el("div", "hub-issue-prs");
                  for (const childPr of entry.children) {
                    const childSelected = Boolean(selected && selected.id === childPr.id);
                    const childDraftClass = childPr.hubItem?.isDraft ? " is-draft" : "";
                    const prNode = el(
                      "div",
                      `hub-tree-pr-branch${childDraftClass}${childSelected ? " selected" : ""}`,
                    );
                    prNode.append(buildTreeItemButton(childPr, { isChildPr: true }));
                    prList.append(prNode);
                  }
                  branch.append(prList);
                }
                childWrap.append(branch);
              }
            }
            node.append(childWrap);
          }
          treeFrag.append(node);
        }
      }
    }

    // Collapsible Draft Plans section (always shown on All/Plans so "+ New" is 1 click away)
    if (
      model.draftPlans.length > 0 ||
      ui.filter === "plans" ||
      (ui.filter === "all" && onCreatePlan)
    ) {
      const planSec = el("div", "hub-side-section");
      const planHead = el("div", "hub-side-section-head");
      const toggleBtn = el("button", "hub-side-section-toggle");
      toggleBtn.type = "button";
      toggleBtn.setAttribute("aria-expanded", String(!ui.plansSectionCollapsed));
      toggleBtn.append(
        el("span", `inbox-disclosure${ui.plansSectionCollapsed ? "" : " expanded"}`, "▸"),
        el("span", "hub-side-section-title", "Draft Plans"),
        el("span", "hub-side-section-count", String(model.draftPlans.length)),
      );
      toggleBtn.addEventListener("click", () => {
        ui.plansSectionCollapsed = !ui.plansSectionCollapsed;
        render();
      });
      planHead.append(toggleBtn);
      if (onCreatePlan) {
        const newPlanBtn = el("button", "icon-button hub-side-section-action plan-new-btn");
        newPlanBtn.type = "button";
        newPlanBtn.title = "New Plan";
        newPlanBtn.setAttribute("aria-label", "New Plan");
        newPlanBtn.append(uiIcon("plus"));
        newPlanBtn.addEventListener("click", () => onCreatePlan());
        planHead.append(newPlanBtn);
      }
      planSec.append(planHead);
      if (!ui.plansSectionCollapsed) {
        if (model.draftPlans.length === 0) {
          planSec.append(el("div", "hub-tree-empty", "No draft plans"));
        } else {
          for (const planItem of model.draftPlans) {
            planSec.append(buildSpecialItemButton(planItem));
          }
        }
      }
      treeFrag.append(planSec);
    }

    // Collapsible Local Work section (Open Margin Notes & active/unapplied standalone threads)
    if (model.localWork.length > 0 || ui.filter === "local") {
      const localSec = el("div", "hub-side-section");
      const localHead = el("div", "hub-side-section-head");
      const toggleBtn = el("button", "hub-side-section-toggle");
      toggleBtn.type = "button";
      toggleBtn.setAttribute("aria-expanded", String(!ui.localSectionCollapsed));
      toggleBtn.append(
        el("span", `inbox-disclosure${ui.localSectionCollapsed ? "" : " expanded"}`, "▸"),
        el("span", "hub-side-section-title", "Local Work"),
        el("span", "hub-side-section-count", String(model.localWork.length)),
      );
      toggleBtn.addEventListener("click", () => {
        ui.localSectionCollapsed = !ui.localSectionCollapsed;
        render();
      });
      localHead.append(toggleBtn);
      localSec.append(localHead);
      if (!ui.localSectionCollapsed) {
        if (model.localWork.length === 0) {
          localSec.append(el("div", "hub-tree-empty", "No active local work"));
        } else {
          for (const localItem of model.localWork) {
            localSec.append(buildSpecialItemButton(localItem));
          }
        }
      }
      treeFrag.append(localSec);
    }

    dom.sideTree.replaceChildren(treeFrag);

    // Compact footer: unmonitored recent projects, plus Add repository bar.
    const footFrag = document.createDocumentFragment();
    const monitoredPaths = new Set(repos.map((r) => r.path));
    const recentUnmonitored = ui.recent
      .filter((p) => p.exists && !monitoredPaths.has(p.path))
      .slice(0, 2);
    if (recentUnmonitored.length > 0) {
      const recentWrap = el("div", "hub-side-recent");
      for (const proj of recentUnmonitored) {
        const row = el("button", "hub-chip hub-recent-btn");
        row.type = "button";
        row.title = `Monitor ${proj.path}`;
        row.append(uiIcon("plus", "hub-meta-icon"), el("span", "", proj.name));
        row.addEventListener("click", () => void mutateRepo({ action: "add", path: proj.path }));
        recentWrap.append(row);
      }
      footFrag.append(recentWrap);
    }

    const footBar = el("div", "hub-side-foot-bar");
    const addBtn = el("button", "hub-chip hub-add-repo");
    addBtn.type = "button";
    addBtn.title = "Add a repository from a folder";
    addBtn.append(uiIcon("plus", "hub-meta-icon"), el("span", "", "Add repository"));
    addBtn.addEventListener("click", () => chooseFolderForHub());
    footBar.append(addBtn);
    footFrag.append(footBar);

    dom.sideFoot.replaceChildren(footFrag);
  }

  function selectStageForItem(unifiedId, stageId) {
    if (!unifiedId) return;
    if (stageId) ui.manualStageByItem.set(unifiedId, stageId);
    else ui.manualStageByItem.delete(unifiedId);
    ui.timelineDigest = null;
    ui.wbHeaderDigest = null;
    ui.wbDigest = null;
    render();
  }

  function renderTopCrumb(dom, selected) {
    const repo = selected
      ? selected.hubItem
        ? selected.repoName
        : selected.repoName || "Workspace"
      : null;
    const num = selected
      ? selected.hubItem
        ? `#${selected.number}`
        : selected.kind === "plan"
          ? selected.plan?.id || "Plan"
          : selected.kind === "open-notes"
            ? "Margin Notes"
            : selected.threadId || "Local Work"
      : null;
    const digest = JSON.stringify([repo, num]);
    if (digest === ui.topCrumbDigest) return;
    ui.topCrumbDigest = digest;
    if (!selected) {
      dom.topCrumb.hidden = true;
      dom.topCrumb.replaceChildren();
      return;
    }
    dom.topCrumb.hidden = false;
    dom.topCrumb.replaceChildren(
      el("span", "hub-crumb-sep", "/"),
      el("span", "hub-crumb-repo", repo),
      el("span", "hub-crumb-sep", "/"),
      el("span", "hub-crumb-num", num),
    );
  }

  function renderStageContent(
    dom,
    model,
    selected,
    settingsView,
    minuteBucket,
    localPipelineIds = null,
  ) {
    if (!selected) {
      clearEmbeddedWork();
      renderTopCrumb(dom, null);
      dom.stageGrid.hidden = true;
      dom.emptyStage.hidden = false;

      const hasRepos = (ui.data?.repos?.length ?? 0) > 0;
      const hasActiveFilters =
        Boolean(ui.query.trim()) || ui.priority !== "all" || ui.filter !== "all";
      const emptySig = JSON.stringify([
        "empty",
        hasRepos,
        Boolean(ui.data?.syncing),
        hasActiveFilters,
      ]);
      if (emptySig === ui.wbDigest) return;
      ui.wbDigest = emptySig;
      ui.timelineDigest = null;
      ui.wbHeaderDigest = null;

      const emptyCard = el("div", "hub-empty-card");
      const headline = !hasRepos
        ? "Connect a repository to get started"
        : ui.data?.syncing
          ? "Syncing issues and pull requests…"
          : hasActiveFilters
            ? "No items match your filters"
            : "Select an item to inspect";
      const sub = !hasRepos
        ? "Add a local git repository in the left sidebar to sync its open GitHub issues, pull requests, and CI status."
        : ui.data?.syncing
          ? "Fetching open issues, pull requests, and priority triage from GitHub."
          : hasActiveFilters
            ? "Adjust or clear the sidebar search, filter pills, or priority selector to see open items."
            : "Pick any issue, pull request, plan, or local task on the left to inspect its lifecycle timeline and act on it.";
      emptyCard.append(el("h2", "hub-empty-title", headline), el("p", "hub-empty-sub", sub));
      if (!hasRepos) {
        const addBtn = el("button", "button primary hub-icon-btn");
        addBtn.type = "button";
        addBtn.append(uiIcon("plus"), el("span", "", "Add repository"));
        addBtn.addEventListener("click", () => chooseFolderForHub());
        emptyCard.append(addBtn);
      } else if (hasActiveFilters) {
        const clearBtn = el("button", "button", "Clear filters");
        clearBtn.type = "button";
        clearBtn.addEventListener("click", () => {
          ui.query = "";
          ui.priority = "all";
          ui.filter = "all";
          dom.searchInput.value = "";
          dom.prioSelect.value = "all";
          render();
        });
        emptyCard.append(clearBtn);
      }
      dom.emptyStage.replaceChildren(emptyCard);
      return;
    }

    dom.emptyStage.hidden = true;
    dom.stageGrid.hidden = false;
    renderTopCrumb(dom, selected);

    const timeline = selected.timeline;
    const manualStageId = ui.manualStageByItem.get(selected.id) ?? null;
    const { stage: activeStage } = resolveInspectedStage(timeline, manualStageId);
    const collapsed = isTimelineCollapsed();

    // 1. Middle Column: Interactive Vertical Timeline (or 56px milestone rail).
    const timelineDigest = JSON.stringify([
      selected.id,
      selected.title,
      selected.repoName ?? "",
      selected.hubItem?.url || selected.linkedPrItem?.url || "",
      manualStageId,
      activeStage?.id ?? null,
      collapsed,
      timeline,
    ]);
    if (timelineDigest !== ui.timelineDigest) {
      ui.timelineDigest = timelineDigest;
      const prevTimelineScroll =
        dom.timelineCol.querySelector(".hub-timeline-scroll")?.scrollTop ?? 0;
      const sameTimelineItem = ui.lastTimelineItemId === selected.id;
      ui.lastTimelineItemId = selected.id;
      keepFocus(dom.timelineCol, () =>
        renderTimelineColumn(dom.timelineCol, {
          item: selected,
          timeline,
          manualStageId,
          collapsed,
          onSelectStage: (stageId) => selectStageForItem(selected.id, stageId),
          onJumpActive: () => selectStageForItem(selected.id, null),
          onToggleCollapse: (next) => setTimelineCollapsed(next),
        }),
      );
      const nextScroll = dom.timelineCol.querySelector(".hub-timeline-scroll");
      if (nextScroll) nextScroll.scrollTop = sameTimelineItem ? prevTimelineScroll : 0;
    }

    // 2. Right Column: Stage Action Workbench (Header + Embedded runsView/planView OR Native).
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

    const wbHeaderDigest = JSON.stringify([
      selected.id,
      activeStage?.id ?? null,
      activeStage?.index ?? null,
      timeline?.stages?.length ?? 0,
      activeStage?.title ?? "",
      activeStage?.headline ?? "",
      showPlanToggle ? planSubMode : null,
      showReviewToggle ? reviewSubMode : null,
      showMergeToggle ? mergeSubMode : null,
      Boolean(embeddedTarget),
    ]);
    if (wbHeaderDigest !== ui.wbHeaderDigest) {
      ui.wbHeaderDigest = wbHeaderDigest;
      renderStageWorkbenchHeader(dom.wbHeader, {
        selected,
        stage: activeStage,
        showPlanToggle,
        planSubMode,
        showReviewToggle,
        reviewSubMode,
        showMergeToggle,
        mergeSubMode,
      });
    }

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

  function renderStageWorkbenchHeader(
    headerEl,
    {
      selected,
      stage,
      showPlanToggle,
      planSubMode,
      showReviewToggle,
      reviewSubMode,
      showMergeToggle,
      mergeSubMode,
    },
  ) {
    // Only render the sub-header when the stage offers a dual-mode view switch; the Middle
    // Timeline right beside the workbench already communicates the active stage & status.
    if (!showPlanToggle && !showReviewToggle && !showMergeToggle) {
      headerEl.hidden = true;
      headerEl.replaceChildren();
      return;
    }
    headerEl.hidden = false;
    const left = el("div", "hub-stage-wb-head-left");
    if (stage) {
      left.append(el("h3", "hub-stage-wb-title", stage.title));
    }
    const actions = el("div", "hub-stage-wb-actions");
    if (showPlanToggle) {
      const seg = el("div", "hub-stage-wb-subtoggle");
      const gateBtn = el(
        "button",
        `hub-stage-wb-subbtn${planSubMode !== "plan" ? " active" : ""}`,
        "Plan Gate",
      );
      gateBtn.type = "button";
      gateBtn.addEventListener("click", () => {
        ui.planSubModeByItem.set(selected.id, "gate");
        render();
      });
      const planBtn = el(
        "button",
        `hub-stage-wb-subbtn${planSubMode === "plan" ? " active" : ""}`,
        "Draft Plan",
      );
      planBtn.type = "button";
      planBtn.addEventListener("click", () => {
        ui.planSubModeByItem.set(selected.id, "plan");
        render();
      });
      seg.append(gateBtn, planBtn);
      actions.append(seg);
    } else if (showReviewToggle) {
      const seg = el("div", "hub-stage-wb-subtoggle");
      const pipeBtn = el(
        "button",
        `hub-stage-wb-subbtn${reviewSubMode !== "ci" ? " active" : ""}`,
        "Pipeline & Review",
      );
      pipeBtn.type = "button";
      pipeBtn.addEventListener("click", () => {
        ui.reviewSubModeByItem.set(selected.id, "embedded");
        render();
      });
      const ciBtn = el(
        "button",
        `hub-stage-wb-subbtn${reviewSubMode === "ci" ? " active" : ""}`,
        "CI & Readiness",
      );
      ciBtn.type = "button";
      ciBtn.addEventListener("click", () => {
        ui.reviewSubModeByItem.set(selected.id, "ci");
        render();
      });
      seg.append(pipeBtn, ciBtn);
      actions.append(seg);
    } else if (showMergeToggle) {
      const seg = el("div", "hub-stage-wb-subtoggle");
      const checkBtn = el(
        "button",
        `hub-stage-wb-subbtn${mergeSubMode !== "embedded" ? " active" : ""}`,
        "Merge Checklist",
      );
      checkBtn.type = "button";
      checkBtn.addEventListener("click", () => {
        ui.mergeSubModeByItem.set(selected.id, "checklist");
        render();
      });
      const ctrlBtn = el(
        "button",
        `hub-stage-wb-subbtn${mergeSubMode === "embedded" ? " active" : ""}`,
        "PR Controls",
      );
      ctrlBtn.type = "button";
      ctrlBtn.addEventListener("click", () => {
        ui.mergeSubModeByItem.set(selected.id, "embedded");
        render();
      });
      seg.append(checkBtn, ctrlBtn);
      actions.append(seg);
    }
    headerEl.replaceChildren(left, actions);
  }

  function renderNativeStageWorkbench(dom, selected, stage, settingsView, localPipelineIds = null) {
    dom.wbFooter.hidden = true;
    dom.wbFooter.replaceChildren();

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

    const titleEl = el("h2", "hub-insp-title", item.title);
    hero.append(eyebrow, titleEl);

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
    inspFoot.replaceChildren();

    const footLeft = el("div", "hub-foot-utils");
    if (item.repoPath && openRepo) {
      const repoRecord = (ui.data?.repos ?? []).find((r) => r.path === item.repoPath);
      const repoLabel = item.repoName || item.repoPath;
      const codeBtn = el("button", "icon-button hub-foot-icon-btn");
      codeBtn.type = "button";
      codeBtn.disabled = repoRecord ? !repoRecord.exists : false;
      codeBtn.title = `Open ${repoLabel} in Code`;
      codeBtn.setAttribute("aria-label", `Open ${repoLabel} in Code`);
      codeBtn.append(uiIcon("code"));
      codeBtn.addEventListener("click", () => openRepo(item.repoPath));
      footLeft.append(codeBtn);
    }
    if (webUrl(item.url)) {
      const ghBtn = el("a", "icon-button hub-foot-icon-btn");
      ghBtn.href = webUrl(item.url);
      ghBtn.rel = "noopener noreferrer";
      ghBtn.title = "Open on GitHub";
      ghBtn.setAttribute("aria-label", "Open on GitHub");
      ghBtn.append(uiIcon("externalLink"));
      footLeft.append(ghBtn);
    }

    const footRight = el("div", "hub-foot-actions");
    if (activePipe) {
      const goBtn = el("button", "button primary hub-icon-btn hub-foot-primary");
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
      footRight.append(goBtn);
    } else if (issuePr) {
      const prLabel = issuePr.number ? `PR #${issuePr.number}` : "Pull Request";
      if (pipe) {
        const pipeBtn = el("button", "button hub-icon-btn hub-foot-secondary");
        pipeBtn.type = "button";
        pipeBtn.append(uiIcon("terminal"), el("span", "", pipe.id));
        pipeBtn.title = `Open pipeline ${pipe.id}`;
        pipeBtn.addEventListener("click", () => {
          if (isActiveRepo && onJumpToStage) onJumpToStage("implement");
          else goToPipeline(item.repoPath, pipe.id, null);
        });
        footRight.append(pipeBtn);
      }
      if (linkedPrHubItem) {
        const openPrBtn = el("button", "button primary hub-icon-btn hub-foot-primary");
        openPrBtn.type = "button";
        openPrBtn.append(uiIcon("pr"), el("span", "", `Open ${prLabel}`));
        openPrBtn.addEventListener("click", () => revealItem(linkedPrHubItem));
        footRight.append(openPrBtn);
      } else if (webUrl(issuePr.url)) {
        const ghPrLink = el("a", "button primary hub-icon-btn hub-foot-primary");
        ghPrLink.href = webUrl(issuePr.url);
        ghPrLink.rel = "noopener noreferrer";
        ghPrLink.append(uiIcon("externalLink"), el("span", "", `View ${prLabel}`));
        footRight.append(ghPrLink);
      }
    } else {
      if (item.kind === "issue" && onPlanIssue) {
        const existingPlan = findPlanForIssue?.(item.repoPath, item.number);
        const planBtn = el("button", "button hub-icon-btn hub-foot-secondary");
        planBtn.type = "button";
        planBtn.title = existingPlan
          ? `Open planning session ${existingPlan.id} for #${item.number}`
          : `Collaborate on an architecture plan before implementing #${item.number}`;
        planBtn.append(uiIcon("plan"), el("span", "", existingPlan ? "Open Plan" : "Plan"));
        planBtn.addEventListener("click", () => onPlanIssue(item));
        footRight.append(planBtn);
      }
      const verb =
        item.kind === "pullRequest" ? (ui.prMode === "fix" ? "Fix PR" : "Review PR") : "Implement";
      const startBtn = el("button", "button primary hub-icon-btn hub-foot-primary");
      startBtn.type = "button";
      startBtn.disabled = ui.launching || (Boolean(ui.stagePreviewError) && !ui.customStages);
      startBtn.append(
        uiIcon(item.kind === "pullRequest" && ui.prMode !== "fix" ? "shieldCheck" : "play"),
        el("span", "", ui.launching ? "Starting…" : `${verb} · ${laneLabel(lane)}`),
      );
      startBtn.addEventListener("click", () => void startSelected(item, lane));
      footRight.append(startBtn);
    }

    if (footLeft.childElementCount > 0 || footRight.childElementCount > 0) {
      if (footLeft.childElementCount > 0) inspFoot.append(footLeft);
      if (footRight.childElementCount > 0) inspFoot.append(footRight);
      inspFoot.hidden = false;
    } else {
      inspFoot.hidden = true;
    }
  }

  // Selects `target` while clearing any active Hub filter or collapsed repo/issue group that would
  // otherwise hide it from the visible list (so `activeUnifiedItem()` never snaps back to another
  // item).
  function revealItem(target) {
    ui.filter = "all";
    ui.priority = "all";
    ui.query = "";
    if (ui.dom?.searchInput) ui.dom.searchInput.value = "";
    if (ui.dom?.prioSelect) ui.dom.prioSelect.value = "all";
    ui.collapsedRepos.delete(target.repoPath);
    expandParentIssuesForPr(target);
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
    ui.filter = "all";
    ui.priority = "all";
    ui.query = "";
    ui.plansSectionCollapsed = false;
    if (ui.dom?.searchInput) ui.dom.searchInput.value = "";
    if (ui.dom?.prioSelect) ui.dom.prioSelect.value = "all";
    const model = buildModel();
    // Prefer an attached GitHub Issue item if Hub data has already linked this plan.
    for (const item of model.byId.values()) {
      if (item.kind !== "plan" && item.plan?.id === planId) {
        ui.pendingSelectPlan = null;
        if (item.repoPath) ui.collapsedRepos.delete(item.repoPath);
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

    ui.filter = "all";
    ui.priority = "all";
    ui.query = "";
    ui.localSectionCollapsed = false;
    if (ui.dom?.searchInput) ui.dom.searchInput.value = "";
    if (ui.dom?.prioSelect) ui.dom.prioSelect.value = "all";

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
      if (targetItem.repoPath) ui.collapsedRepos.delete(targetItem.repoPath);
      if (targetItem.hubItem) expandParentIssuesForPr(targetItem.hubItem);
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
    toggleWorkbench() {
      setTimelineCollapsed(!isTimelineCollapsed());
    },
    closePopovers() {
      if (!ui.eventsOpen && !ui.autopilotOpen) return false;
      ui.eventsOpen = false;
      ui.autopilotOpen = false;
      if (ui.dom) renderTopBar(ui.dom);
      return true;
    },
    isWorkbenchOpen: () => !isTimelineCollapsed(),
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
