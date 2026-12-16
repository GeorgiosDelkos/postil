// The multi-repo Agentic Developer Hub view:
// Left sidebar (#hub-sidebar): synced repositories as an expandable tree with their open
//              Issues & Pull Requests nested underneath, plus kind/priority/search filters,
//              Add repository, and hippius-mem status.
// Main canvas  (#hub):         single full-width pane for the selected Issue or Pull Request —
//              description (Markdown + safe HTML), priority evaluation, CI checks, team memory,
//              affected architecture, lane selector, live stage roster, and launch bar.

import { openCloseIssueModal, openCreateIssueModal } from "./hub-dialogs.js";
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
  buildRepoHubTree,
  checkBucket,
  classifyCheck,
  countItemsByKind,
  editCustomStage,
  flattenRepoHubTree,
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
  resetCustomLane,
  selectLaneOption,
  summarizePrReadiness,
  switchPrMode,
  syncRecommendedLane,
} from "./hub.js";
import {
  isFailingCheck,
  isPipelineActive,
  pipelineStatusLabel,
  prNumberOf,
} from "./runs-overview.js";
import { modelReports, modelSelect, picker, selectBox, toggleSwitch } from "./settings-controls.js";

const POLL_SYNC_MS = 1000;
// How often the Hub looks again while only Autopilot launches wait to start.
const POLL_DEFERRED_MS = 10_000;
const HUB_WORKBENCH_KEY = "postil.hubWorkbenchOpen";

function readHubWorkbenchOpen() {
  try {
    return localStorage.getItem(HUB_WORKBENCH_KEY) !== "false";
  } catch {
    return true;
  }
}

function saveHubWorkbenchOpen(open) {
  try {
    localStorage.setItem(HUB_WORKBENCH_KEY, String(open));
  } catch {
    // Ignore storage errors.
  }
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

// The pill that says what `item` is: its kind's icon, label, and number.
function kindPill(item) {
  const meta = itemKindMeta(item);
  const pill = el("span", `hub-kind-pill ${meta.cls}`);
  pill.append(uiIcon(meta.icon, "hub-meta-icon"), el("span", "", `${meta.label} #${item.number}`));
  return pill;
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
    kind: "all",
    priority: "all",
    query: "",
    // Paths of monitored repositories explicitly collapsed in the left sidebar tree.
    collapsedRepos: new Set(),
    // Item keys of parent issues whose nested PR children are explicitly collapsed in the tree.
    collapsedIssues: new Set(),
    selectedKey: null,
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
    // Item key to when (seconds) it was marked ready here (`keepMarkedReady`).
    markedReady: new Map(),
    // Pipelines whose Plan Gate is being discarded ("repo\npipeline"): their button stays off
    // through a redraw.
    discarding: new Set(),
    dom: null,
    modelsSeq: 0,
    sidebarDigest: null,
    topBarDigest: null,
    inspDigest: null,
    // The minute the inspector's ages were drawn in: see `render`.
    inspMinute: null,
    workbenchOpen: readHubWorkbenchOpen(),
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
      if (ui.pendingSelectIssue) {
        const target = ui.pendingSelectIssue;
        const found = (hub.items ?? []).find(
          (it) =>
            it.kind === "issue" && it.repoPath === target.repoPath && it.number === target.number,
        );
        if (found) {
          ui.pendingSelectIssue = null;
          revealItem(found);
        }
      }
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

  function buildTreesByRepo() {
    const all = ui.data?.items ?? [];
    const byRepo = new Map();
    for (const item of all) {
      const list = byRepo.get(item.repoPath) ?? [];
      list.push(item);
      byRepo.set(item.repoPath, list);
    }
    const trees = new Map();
    const filter = { kind: ui.kind, priority: ui.priority, query: ui.query };
    for (const [repoPath, repoItems] of byRepo) {
      trees.set(repoPath, buildRepoHubTree(repoItems, filter));
    }
    return trees;
  }

  function orderedVisibleFromTrees(treesByRepo) {
    const flat = [];
    let firstDirect = null;
    const seenRepos = new Set();
    const visit = (repoPath) => {
      if (seenRepos.has(repoPath)) return;
      seenRepos.add(repoPath);
      const entries = treesByRepo.get(repoPath) ?? [];
      for (const entry of entries) {
        if (!firstDirect) {
          firstDirect = entry.matchedSelf ? entry.item : (entry.children[0] ?? entry.item);
        }
      }
      flat.push(...flattenRepoHubTree(entries));
    };
    for (const repo of ui.data?.repos ?? []) {
      visit(repo.path);
    }
    for (const repoPath of treesByRepo.keys()) {
      visit(repoPath);
    }
    return { items: flat, firstDirect };
  }

  function visibleItems() {
    return orderedVisibleFromTrees(buildTreesByRepo()).items;
  }

  function activeItem(items, fallback = null) {
    if (items.length === 0) return null;
    return items.find((item) => itemKey(item) === ui.selectedKey) ?? fallback ?? items[0];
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
    if (!item || item.kind !== "issue" || item.aiEvaluating || issueHasReadyPr(item)) return;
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
    const prev = button.textContent;
    button.textContent = "Marking ready…";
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
      button.textContent = prev;
    }
  }

  function openCreateIssueDialog() {
    const dialog = issueDialogEl;
    if (!dialog) return;
    const repos = (ui.data?.repos ?? []).filter((r) => r.exists);
    if (repos.length === 0) return;

    const currentSelected = activeItem(visibleItems());
    const defaultRepo =
      (currentSelected && repos.find((r) => r.path === currentSelected.repoPath)?.path) ||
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
        ui.kind = "all";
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
    openCloseIssueModal({
      dialog,
      item,
      fetchJson,
      onClosed(reply, { postedComment }) {
        ++ui.loadSeq;
        if (reply?.hub) setHub(reply.hub);
        ui.collapsedIssues.delete(closedKey);
        if (ui.selectedKey === closedKey) ui.selectedKey = null;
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

  function ensureShell() {
    if (ui.dom) return ui.dom;

    // ---- Left Rail Sidebar (#hub-sidebar): Filters + Synced Repos & Issues/PRs Tree ----
    const sideFilters = el("div", "hub-side-controls");
    const kindTabs = el("div", "hub-kind-tabs");
    kindTabs.setAttribute("role", "radiogroup");
    kindTabs.setAttribute("aria-label", "Work type");
    const kindButtons = new Map();
    const kindCounts = new Map();
    for (const [value, label, icon] of [
      ["all", "All", null],
      ["issue", "Issues", "issue"],
      ["pullRequest", "PRs", "pr"],
    ]) {
      const btn = el("button", "hub-kind-tab");
      btn.type = "button";
      btn.setAttribute("role", "radio");
      btn.setAttribute("aria-checked", String(ui.kind === value));
      if (icon) {
        btn.append(
          uiIcon(icon, `hub-kind-tab-icon ${value === "pullRequest" ? "kind-pr" : "kind-issue"}`),
        );
      }
      btn.append(el("span", "hub-kind-label", label));
      if (value !== "all") {
        const countEl = el("span", "hub-kind-count", "0");
        kindCounts.set(value, countEl);
        btn.append(countEl);
      }
      btn.addEventListener("click", () => {
        if (ui.kind === value) return;
        ui.kind = value;
        render();
      });
      kindButtons.set(value, btn);
      kindTabs.append(btn);
    }
    radioArrowKeys([...kindButtons.values()]);

    const searchRow = el("div", "hub-side-search-row");
    const searchInput = el("input", "field hub-search");
    searchInput.type = "text";
    searchInput.setAttribute("aria-label", "Filter issues and pull requests");
    searchInput.placeholder = "Filter repos, #number, title…";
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

    const prioSelect = el("select", "select hub-prio-select");
    prioSelect.setAttribute("aria-label", "Filter by priority");
    for (const [val, label] of [
      ["all", "All"],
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
    searchRow.append(searchInput, prioSelect);
    sideFilters.append(searchRow, kindTabs);

    const sideTree = el("div", "hub-side-tree");
    const sideFoot = el("div", "hub-side-foot");
    if (sidebarEl) {
      sidebarEl.replaceChildren(sideFilters, sideTree, sideFoot);
    }

    // ---- Main Canvas (#hub): Single Full-Width Pane for the Selected Issue or PR ----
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
    autopilotBtn.setAttribute("aria-haspopup", "dialog");
    autopilotBtn.setAttribute("aria-expanded", "false");
    const autopilotDot = el("span", "hub-autopilot-dot");
    autopilotDot.setAttribute("aria-hidden", "true");
    const autopilotLabel = el("span", "hub-autopilot-label", "Autopilot: Off");
    autopilotBtn.append(autopilotDot, autopilotLabel);
    autopilotBtn.addEventListener("click", () => {
      ui.autopilotOpen = !ui.autopilotOpen;
      if (ui.autopilotOpen) ui.eventsOpen = false;
      renderTopBar(ui.dom);
    });
    crumbWrap.append(el("h1", "hub-title", "Triage"), topCrumb, autopilotBtn);

    const controls = el("div", "hub-queue-controls");
    const activityBtn = el("button", "button hub-icon-btn hub-activity-btn");
    activityBtn.type = "button";
    activityBtn.setAttribute("aria-haspopup", "dialog");
    activityBtn.setAttribute("aria-expanded", "false");
    const activityLabel = el("span", "", "Activity");
    const activityBadge = el("span", "hub-activity-count");
    activityBadge.hidden = true;
    activityBtn.append(activityLabel, activityBadge);
    activityBtn.addEventListener("click", () => {
      ui.eventsOpen = !ui.eventsOpen;
      if (ui.eventsOpen) ui.autopilotOpen = false;
      renderTopBar(ui.dom);
    });

    const syncBtn = el("button", "button hub-icon-btn");
    syncBtn.type = "button";
    const syncIcon = uiIcon("refresh");
    const syncLabel = el("span", "", "Sync");
    syncBtn.append(syncIcon, syncLabel);
    syncBtn.addEventListener("click", () => void load({ sync: true }));

    const newIssueBtn = el("button", "button primary hub-icon-btn hub-new-issue-btn");
    newIssueBtn.type = "button";
    newIssueBtn.title = "Create a new GitHub issue";
    newIssueBtn.setAttribute("aria-label", "New Issue");
    newIssueBtn.append(uiIcon("plus"), el("span", "hub-new-issue-label", "New Issue"));
    newIssueBtn.addEventListener("click", () => openCreateIssueDialog());

    const wbToggleBtn = el("button", "icon-button pane-toggle-btn");
    wbToggleBtn.id = "hub-toggle-workbench";
    wbToggleBtn.type = "button";
    wbToggleBtn.title = "Toggle launch workbench (⌥⌘B)";
    wbToggleBtn.append(uiIcon("panelRight"));
    wbToggleBtn.addEventListener("click", () => setWorkbenchOpen(!ui.workbenchOpen));

    controls.append(activityBtn, syncBtn, newIssueBtn, wbToggleBtn);
    titleRow.append(crumbWrap, controls);
    topBar.append(titleRow);

    const ghBanner = el("div", "hub-banner hub-main-banner");
    ghBanner.hidden = true;
    const autopilotPanel = el("div", "hub-drawer-panel");
    autopilotPanel.hidden = true;
    const eventsPanel = el("div", "hub-drawer-panel");
    eventsPanel.hidden = true;

    const inspBody = el("div", "hub-detail-stage");
    mainPane.append(topBar, ghBanner, autopilotPanel, eventsPanel, inspBody);

    shell.append(mainPane);
    hubEl.replaceChildren(shell);

    ui.dom = {
      shell,
      sideTree,
      sideFoot,
      kindButtons,
      kindCounts,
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
      syncLabel,
      searchInput,
      ghBanner,
      inspBody,
    };
    syncWorkbenchDom();
    return ui.dom;
  }

  function syncWorkbenchDom() {
    if (!ui.dom) return;
    const open = ui.workbenchOpen;
    ui.dom.wbToggleBtn.setAttribute("aria-pressed", String(open));
    ui.dom.wbToggleBtn.setAttribute(
      "aria-label",
      open ? "Hide launch workbench" : "Show launch workbench",
    );
    const grid = ui.dom.inspBody.querySelector(".hub-detail-grid");
    if (grid) grid.classList.toggle("workbench-collapsed", !open);
  }

  function setWorkbenchOpen(open) {
    if (ui.workbenchOpen === open) return;
    ui.workbenchOpen = open;
    saveHubWorkbenchOpen(open);
    syncWorkbenchDom();
  }

  function render() {
    if (!ui.shown) return;
    const dom = ensureShell();
    const settingsView = getSettingsView?.() ?? null;
    if (settingsView?.settings) {
      models.request(settingsView.settings);
    }
    const treesByRepo = buildTreesByRepo();
    const { items, firstDirect } = orderedVisibleFromTrees(treesByRepo);
    const selected = activeItem(items, firstDirect);
    if (selected) {
      const key = itemKey(selected);
      if (ui.selectedKey !== key) {
        expandParentIssuesForPr(selected);
        choose(selected, settingsView);
        void autoEvaluateIfStale(selected);
      } else {
        // Follow updated backend recommendation (e.g. after background AI evaluation finishes)
        // only when the engineer has not manually overridden the lane.
        applyLaneState(syncRecommendedLane(ui, selected.recommendedLane));
      }
      const lane = ui.chosenLane ?? selected.recommendedLane;
      if (!isPipelineActive(selected.pipeline)) {
        void fetchStagePreview(
          lane,
          selected.kind,
          selected.kind === "pullRequest" && ui.prMode === "fix",
        );
      }
    }

    const minuteBucket = Math.floor(Date.now() / 60_000);
    const kindTotals = countItemsByKind(ui.data?.items);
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
    const sidebarDigest = [
      JSON.stringify([
        ui.kind,
        ui.priority,
        ui.query,
        kindTotals,
        [...ui.collapsedRepos],
        [...ui.collapsedIssues],
        ui.data?.repos ?? [],
        ui.recent,
        Boolean(ui.data?.syncing),
        selected ? itemKey(selected) : null,
      ]),
      ...items.map(itemDigest),
    ].join("\n");
    const linkedPlanId =
      selected?.kind === "issue"
        ? (findPlanForIssue?.(selected.repoPath, selected.number)?.id ?? null)
        : null;
    const linkedPrIssuesKey =
      selected?.kind === "pullRequest"
        ? linkedOpenIssuesForPr(selected).map(({ issue, closes }) => [
            issue.number,
            issue.title,
            closes,
          ])
        : null;
    const hasActiveFilters = Boolean(ui.query.trim()) || ui.priority !== "all" || ui.kind !== "all";
    const hasRepos = (ui.data?.repos?.length ?? 0) > 0;
    const inspDigest = JSON.stringify([
      ui.chosenLane,
      ui.baseLane,
      ui.prMode,
      ui.rosterExpanded,
      selected ? null : [hasRepos, Boolean(ui.data?.syncing), hasActiveFilters],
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
    ]).concat("\n", selected ? itemDigest(selected) : "");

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
      keepFocus(dom.sideTree, () => renderSidebarContent(dom, treesByRepo, selected, kindTotals));
      dom.sideTree.scrollTop = treeScroll;
      if (focusedKey !== undefined) {
        const card = [...dom.sideTree.querySelectorAll("[data-key]")].find(
          (each) => each.dataset.key === focusedKey,
        );
        card?.focus();
      }
    }
    const inspFocused = dom.inspBody.contains(document.activeElement);
    const ageMoved = minuteBucket !== ui.inspMinute && !inspFocused;
    if (inspDigest !== ui.inspDigest || ageMoved) {
      ui.inspDigest = inspDigest;
      ui.inspMinute = minuteBucket;
      const nextKey = selected ? itemKey(selected) : null;
      const sameItem = nextKey !== null && nextKey === ui.lastInspKey;
      ui.lastInspKey = nextKey;
      const readScroll = sameItem
        ? (dom.inspBody.querySelector(".hub-reading-col")?.scrollTop ?? 0)
        : 0;
      const wbScroll = sameItem
        ? (dom.inspBody.querySelector(".hub-workbench-body")?.scrollTop ?? 0)
        : 0;
      keepFocus(dom.inspBody, () => renderInspectorContent(dom, selected, settingsView));
      const nextRead = dom.inspBody.querySelector(".hub-reading-col");
      const nextWb = dom.inspBody.querySelector(".hub-workbench-body");
      if (nextRead) nextRead.scrollTop = readScroll;
      if (nextWb) nextWb.scrollTop = wbScroll;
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
      dom.autopilotLabel.textContent = "Autopilot: Off";
      dom.autopilotBtn.title = "Open Autopilot controls and activity log";
    } else if (ap.paused) {
      dom.autopilotBtn.dataset.state = "paused";
      dom.autopilotLabel.textContent =
        ap.pendingCount > 0
          ? `Autopilot: Paused · ${ap.pendingCount} waiting`
          : "Autopilot: Paused";
      dom.autopilotBtn.title = "Open Autopilot controls, pending queue, and activity log";
    } else {
      dom.autopilotBtn.dataset.state = "active";
      const counts = [
        ap.activeCount > 0 ? `${ap.activeCount} active` : "",
        ap.pendingCount > 0 ? `${ap.pendingCount} waiting` : "",
      ].filter(Boolean);
      dom.autopilotLabel.textContent =
        counts.length > 0 ? `Autopilot · ${counts.join(", ")}` : "Autopilot: Active";
      dom.autopilotBtn.title = "Open Autopilot controls and recent decisions";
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
    dom.syncLabel.textContent = syncing ? "Syncing…" : "Sync";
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
    dom.activityBtn.setAttribute("aria-expanded", String(ui.eventsOpen));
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

  // Renders the left rail's Hub Tree: each synced repository as an expandable root node with
  // its matching Issues & Pull Requests nested underneath (open PRs connected beneath their
  // parent issue on the `all` tab), plus Add repository below.
  function renderSidebarContent(dom, treesByRepo, selected, kindTotals) {
    for (const [value, btn] of dom.kindButtons.entries()) {
      btn.setAttribute("aria-checked", String(ui.kind === value));
    }
    for (const [value, countEl] of dom.kindCounts.entries()) {
      countEl.textContent = String(kindTotals[value] ?? 0);
    }
    dom.prioSelect.value = ui.priority;

    const buildTreeItemButton = (
      item,
      { isChildPr = false, hideLinkedPrBadge = false, collapsedPrs = [], isContext = false } = {},
    ) => {
      const key = itemKey(item);
      const isSelected = selected && itemKey(selected) === key;
      const meta = itemKindMeta(item);
      const prioMeta = PRIORITY_META[item.priority] ?? PRIORITY_META.P2;
      const pipe = item.pipeline ?? null;
      const activePipe = isPipelineActive(pipe);
      const needsDecision = !activePipe && pipe?.status === "needsDecision";
      const stateClass = activePipe
        ? pipe.status === "awaitingGate"
          ? " is-gate"
          : " is-working"
        : needsDecision
          ? " is-gate"
          : "";
      const btn = el(
        "button",
        `inbox-sub-row hub-tree-item hub-card ${meta.cls}${isChildPr ? " hub-tree-pr-child" : ""}${isContext ? " hub-tree-context" : ""}${stateClass}${isSelected ? " selected" : ""}`,
      );
      btn.type = "button";
      btn.dataset.key = key;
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
      const treeIssuePr = !activePipe && issueHasOpenPr(item) ? openPrInfo(item) : null;
      if (activePipe) {
        const liveBadge = el(
          "span",
          `hub-tree-live ${pipe.status === "awaitingGate" ? "tone-attention" : "tone-live"}`,
        );
        liveBadge.append(
          el("span", pipe.status === "running" ? "hub-run-spinner" : "inbox-dot tone-attention"),
          el("span", "", pipe.status === "awaitingGate" ? "Gate" : "Live"),
        );
        rightBadges.append(liveBadge);
      } else if (needsDecision) {
        const decBadge = el("span", "hub-tree-live tone-attention");
        decBadge.append(el("span", "inbox-dot tone-attention"), el("span", "", "Decision"));
        rightBadges.append(decBadge);
      } else if (collapsedPrs.length > 0) {
        const badgeText =
          collapsedPrs.length > 1 ? `${collapsedPrs.length} PRs` : `PR #${collapsedPrs[0].number}`;
        rightBadges.append(el("span", "hub-tree-prio tone-done", badgeText));
      } else if (treeIssuePr && !hideLinkedPrBadge) {
        rightBadges.append(
          el(
            "span",
            "hub-tree-prio tone-done",
            treeIssuePr.number ? `PR #${treeIssuePr.number}` : "PR",
          ),
        );
      } else if (item.aiEvaluating) {
        const evalBadge = el("span", "hub-tree-live tone-muted");
        evalBadge.append(el("span", "hub-run-spinner"), el("span", "", "Eval"));
        rightBadges.append(evalBadge);
      } else if (item.kind === "pullRequest" && (item.checks ?? []).some(isFailingCheck)) {
        rightBadges.append(el("span", "hub-tree-prio tone-failed", "CI"));
      } else if (item.kind === "pullRequest" && isConflictingPr(item)) {
        rightBadges.append(el("span", "hub-tree-prio tone-failed", "Conflicts"));
      } else if (item.kind === "pullRequest" && item.reviewDecision === "APPROVED") {
        rightBadges.append(el("span", "hub-tree-prio tone-done", "Approved"));
      } else if (item.kind === "pullRequest" && item.reviewDecision === "CHANGES_REQUESTED") {
        rightBadges.append(el("span", "hub-tree-prio tone-attention", "Changes"));
      } else if (item.kind === "pullRequest" && item.isDraft) {
        rightBadges.append(el("span", "hub-tree-prio tone-muted", "Draft"));
      } else if (
        item.aiEvaluation?.relevance === "possiblyFixed" ||
        item.aiEvaluation?.relevance === "irrelevant"
      ) {
        rightBadges.append(
          el(
            "span",
            "hub-tree-prio tone-muted",
            item.aiEvaluation.relevance === "possiblyFixed" ? "Fixed?" : "Stale",
          ),
        );
      }
      // Always keep P0-P3 priority visible alongside status badges.
      rightBadges.append(el("span", `hub-tree-prio tone-${prioMeta.tone}`, item.priority));
      topLine.append(rightBadges);
      btn.append(topLine, el("div", "hub-tree-item-title", item.title));
      btn.addEventListener("click", () => selectItem(item));
      return btn;
    };

    const repos = ui.data?.repos ?? [];
    const treeFrag = document.createDocumentFragment();
    if (repos.length === 0) {
      treeFrag.append(
        el("div", "inbox-empty", "Add a repository below to sync its issues and pull requests."),
      );
    } else {
      const head = el("div", "hub-side-section-head");
      head.append(
        el("span", "", "Repositories"),
        el("span", "hub-side-section-count", String(repos.length)),
      );
      treeFrag.append(head);
      for (const repo of repos) {
        const repoTree = treesByRepo.get(repo.path) ?? [];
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
        openBtn.append(uiIcon("arrowRight"));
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
              : ui.query.trim() || ui.priority !== "all" || ui.kind !== "all"
                ? "No matching items"
                : "No open issues or PRs";
            childWrap.append(el("div", "hub-tree-empty", emptyMsg));
          } else {
            for (const entry of repoTree) {
              if (entry.children.length === 0) {
                childWrap.append(buildTreeItemButton(entry.item));
                continue;
              }
              const issueKey = itemKey(entry.item);
              const isCollapsed = entry.matchedSelf && ui.collapsedIssues.has(issueKey);
              const hasSelectedChild = Boolean(
                selected && entry.children.some((c) => itemKey(c) === itemKey(selected)),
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
                  const childSelected = Boolean(selected && itemKey(selected) === itemKey(childPr));
                  const childDraftClass = childPr.isDraft ? " is-draft" : "";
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
    dom.sideTree.replaceChildren(treeFrag);

    // Compact footer: unmonitored recent projects, plus Add repo & hippius-mem action bar.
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

  function renderInspectorContent(dom, item, settingsView) {
    if (!item) {
      dom.topCrumb.hidden = true;
      dom.topCrumb.replaceChildren();
      const emptyWrap = el("div", "hub-empty-stage");
      const emptyCard = el("div", "hub-empty-card");
      const hasRepos = (ui.data?.repos?.length ?? 0) > 0;
      const hasActiveFilters =
        Boolean(ui.query.trim()) || ui.priority !== "all" || ui.kind !== "all";
      const headline = !hasRepos
        ? "Connect a repository to get started"
        : ui.data?.syncing
          ? "Syncing issues and pull requests…"
          : hasActiveFilters
            ? "No issues or pull requests match your filters"
            : "Select an issue or pull request";
      const sub = !hasRepos
        ? "Add a local git repository in the left sidebar to sync its open GitHub issues, pull requests, and CI status."
        : ui.data?.syncing
          ? "Fetching open issues, pull requests, and priority triage from GitHub."
          : hasActiveFilters
            ? "Adjust or clear the sidebar search, kind, or priority filters to see open items."
            : "Pick any issue or pull request from the repository tree on the left to read its full context and configure a run.";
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
          ui.kind = "all";
          dom.searchInput.value = "";
          dom.prioSelect.value = "all";
          render();
        });
        emptyCard.append(clearBtn);
      }
      emptyWrap.append(emptyCard);
      dom.inspBody.replaceChildren(emptyWrap);
      return;
    }

    const pipe = item.pipeline ?? null;
    const activePipe = isPipelineActive(pipe);
    const lane = ui.chosenLane ?? item.recommendedLane;
    const prioMeta = PRIORITY_META[item.priority] ?? PRIORITY_META.P2;
    const tone = prioMeta.tone;

    // Top bar breadcrumb: `postil / #80`
    dom.topCrumb.hidden = false;
    dom.topCrumb.replaceChildren(
      el("span", "hub-crumb-sep", "/"),
      el("span", "hub-crumb-repo", item.repoName),
      el("span", "hub-crumb-sep", "/"),
      el("span", "hub-crumb-num", `#${item.number}`),
    );

    // ---- Two-column Editorial Layout: Reading Document (left) + Launch Workbench (right) ----
    const grid = el(
      "div",
      ui.workbenchOpen ? "hub-detail-grid" : "hub-detail-grid workbench-collapsed",
    );
    const readingCol = el("div", "hub-reading-col");
    const readingInner = el("div", "hub-reading-inner");

    // 1. Hero Header
    const hero = el("header", "hub-hero");
    const eyebrow = el("div", "hub-hero-eyebrow");
    const badges = el("div", "hub-hero-badges");
    badges.append(
      el("span", `hub-prio-badge tone-${tone}`, item.priority),
      kindPill(item),
      el("span", "hub-repo-pill", item.repoName),
    );
    if (item.kind === "pullRequest") {
      if (item.isFork) badges.append(el("span", "hub-label-chip", "Fork"));
      if (isConflictingPr(item)) {
        badges.append(el("span", "hub-prio-badge tone-failed", "Conflicts"));
      }
      if (item.reviewDecision === "APPROVED") {
        badges.append(el("span", "hub-prio-badge tone-done", "Approved"));
      } else if (item.reviewDecision === "CHANGES_REQUESTED") {
        badges.append(el("span", "hub-prio-badge tone-attention", "Changes requested"));
      }
      const checks = item.checks ?? [];
      if (checks.length > 0) {
        const failingCount = checks.filter(isFailingCheck).length;
        badges.append(
          el(
            "span",
            `hub-prio-badge ${failingCount > 0 ? "tone-failed" : "tone-done"}`,
            failingCount > 0 ? `CI failing (${failingCount})` : `CI passing (${checks.length})`,
          ),
        );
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
    for (const lbl of (item.labels ?? []).slice(0, 5)) {
      badges.append(el("span", "hub-label-chip", lbl));
    }

    const heroRight = el("div", "hub-hero-right");
    const age = formatAge(item.updatedAt);
    const bylineParts = [item.author ? `@${item.author}` : "", age].filter(Boolean);
    if (bylineParts.length) {
      heroRight.append(el("span", "hub-hero-byline", bylineParts.join(" · ")));
    }
    if (webUrl(item.url)) {
      const ghLink = el("a", "hub-gh-link", "GitHub ↗");
      ghLink.href = webUrl(item.url);
      ghLink.title = "Open on GitHub";
      ghLink.rel = "noopener noreferrer";
      heroRight.append(ghLink);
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
    readingInner.append(hero);

    // 2. PR Readiness Signal Strip & Polished CI Checks (top of PR triage so critical signals
    //    are immediately visible without scrolling past the PR body)
    if (item.kind === "pullRequest") {
      const readiness = summarizePrReadiness(item);
      const signalSec = el("section", "hub-doc-section");
      const signalGrid = el("div", "hub-pr-signals");
      const signalDefs = [
        { title: "Review", data: readiness.review },
        { title: "Status", data: readiness.failures },
        { title: "Tests", data: readiness.tests },
        { title: "E2E Tests", data: readiness.e2e },
      ];
      for (const { title, data } of signalDefs) {
        const tile = el("div", `hub-pr-signal tone-${data.tone}`);
        const top = el("div", "hub-pr-signal-top");
        top.append(
          el("span", "hub-pr-signal-label", title),
          el("span", `hub-pr-signal-dot tone-${data.tone}`),
        );
        const val = el("div", `hub-pr-signal-value tone-${data.tone}`, data.label);
        const sub = el("div", "hub-pr-signal-detail", data.detail);
        sub.title = data.detail;
        tile.append(top, val, sub);
        signalGrid.append(tile);
      }
      signalSec.append(signalGrid);
      readingInner.append(signalSec);

      const hasConflicts = isConflictingPr(item);
      const fixAction = !activePipe ? prQuickFixAction(item) : null;
      if (readiness.counts.total > 0 || item.isDraft || hasConflicts) {
        const ciSec = el("section", "hub-doc-section");
        const ciHead = el("div", "hub-roster-head");
        const ciHeadLeft = el("div", "hub-ci-head-left");
        ciHeadLeft.append(
          el(
            "div",
            "hub-subhead",
            readiness.counts.total > 0 ? "CI Checks" : "Pull Request Readiness",
          ),
        );
        if (readiness.counts.total > 0 || hasConflicts) {
          const pills = el("div", "hub-ci-summary-pills");
          if (hasConflicts) {
            pills.append(el("span", "hub-ci-pill tone-failed", "Merge conflicts"));
          }
          if (readiness.counts.failed > 0) {
            pills.append(
              el("span", "hub-ci-pill tone-failed", `${readiness.counts.failed} failed`),
            );
          }
          if (readiness.counts.action > 0) {
            pills.append(
              el(
                "span",
                "hub-ci-pill tone-attention",
                `${readiness.counts.action} action required`,
              ),
            );
          }
          if (readiness.counts.running > 0) {
            pills.append(
              el("span", "hub-ci-pill tone-attention", `${readiness.counts.running} running`),
            );
          }
          if (readiness.counts.passed > 0) {
            pills.append(el("span", "hub-ci-pill tone-done", `${readiness.counts.passed} passed`));
          }
          if (readiness.counts.skipped > 0) {
            pills.append(
              el("span", "hub-ci-pill tone-muted", `${readiness.counts.skipped} skipped`),
            );
          }
          ciHeadLeft.append(pills);
        }
        ciHead.append(ciHeadLeft);

        const quickBar = el("div", "runs-thread-actions");
        if (fixAction) {
          const ciLane = lane === "custom" ? "easy" : lane;
          const fixBtn = el("button", "button", `${fixAction.labelBase} (${laneLabel(ciLane)})`);
          fixBtn.type = "button";
          fixBtn.disabled = ui.launching;
          fixBtn.addEventListener("click", () => {
            void startSelected(item, ciLane, fixAction.extraInstructions, {
              writablePr: true,
              resolveConflicts: fixAction.resolveConflicts,
            });
          });
          quickBar.append(fixBtn);
        }
        if (item.isDraft) {
          const readyBtn = el("button", "button", "Mark Ready for Review");
          readyBtn.type = "button";
          readyBtn.addEventListener("click", () => void markHubPrReady(item, readyBtn));
          quickBar.append(readyBtn);
        }
        if (quickBar.childElementCount > 0) ciHead.append(quickBar);
        ciSec.append(ciHead);

        if (readiness.counts.total > 0) {
          const ciCard = el("div", "hub-ci-card");
          const bar = el("div", "hub-ci-bar");
          const total = readiness.counts.total;
          const segs = [
            ["failed", readiness.counts.failed],
            ["action", readiness.counts.action],
            ["running", readiness.counts.running],
            ["passed", readiness.counts.passed],
            ["skipped", readiness.counts.skipped],
          ];
          for (const [kind, count] of segs) {
            if (count <= 0) continue;
            const seg = el("span", `hub-ci-bar-seg seg-${kind}`);
            seg.style.width = `${(count / total) * 100}%`;
            bar.append(seg);
          }
          ciCard.append(bar);

          const rows = el("div", "hub-ci-rows");
          const catLabels = { e2e: "E2E", test: "Tests", lint: "Lint" };
          const bucketGlyph = { failed: "✕", action: "!", running: "●", passed: "✓", skipped: "–" };
          for (const chk of readiness.sortedChecks) {
            const bucket = checkBucket(chk);
            const cat = classifyCheck(chk);
            const row = el("div", `hub-ci-row bucket-${bucket}`);
            const badge = el("span", `hub-ci-glyph bucket-${bucket}`, bucketGlyph[bucket]);
            const main = el("div", "hub-ci-row-main");
            main.append(el("span", "hub-ci-row-name", chk.name));
            if (chk.workflowName) {
              main.append(el("span", "hub-ci-row-wf", chk.workflowName));
            }
            const right = el("div", "hub-ci-row-right");
            if (cat && catLabels[cat]) {
              right.append(el("span", `hub-ci-cat cat-${cat}`, catLabels[cat]));
            }
            if (webUrl(chk.detailsUrl)) {
              const link = el("a", "md-link hub-ci-log-link", "Log ↗");
              link.href = webUrl(chk.detailsUrl);
              link.rel = "noopener noreferrer";
              right.append(link);
            }
            row.append(badge, main, right);
            rows.append(row);
          }
          ciCard.append(rows);
          ciSec.append(ciCard);
        }
        if (item.ciFailureExcerpt) {
          ciSec.append(el("pre", "hub-ci-excerpt", item.ciFailureExcerpt));
        }
        readingInner.append(ciSec);
      }
    }

    // 3. Pipeline Status Callout (if a pipeline ran or is running for this item)
    if (pipe && !activePipe) {
      const lastCard = el("div", `hub-last-run status-${pipe.status}`);
      const lastText = el("div", "hub-last-run-info");
      const pr = pipe.pullRequest;
      const prNum = prNumberOf(pr?.url);
      const linkedOpenPr = item.kind === "issue" && !pr ? (item.linkedPr ?? null) : null;
      const readyWritablePr =
        pipe.status === "completed" &&
        item.kind === "pullRequest" &&
        pipe.writablePr &&
        pipe.threadState === "open" &&
        pr?.state === "open" &&
        Boolean(pr?.hasUnpushedCommits);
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
      } else if (
        pipe.status === "completed" &&
        item.kind === "issue" &&
        pipe.threadState === "open"
      ) {
        summaryText = `${laneLabel(pipe.lane)} Lane · Completed — Ready to Open PR`;
      } else if (pipe.status === "completed" && item.kind === "pullRequest" && !pipe.writablePr) {
        summaryText = pipe.prReviewSubmitted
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
          ((item.kind === "issue" && !pr && !linkedOpenPr && pipe.threadState === "open") ||
            (item.kind === "pullRequest" && !pipe.writablePr && !pipe.prReviewSubmitted)));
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
        goToPipeline(item.repoPath, pipe.id, null);
      });
      lastCard.append(lastText, viewBtn);
      readingInner.append(lastCard);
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
      readingInner.append(prCard);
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
    readingInner.append(descSec);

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
      readingInner.append(memSec);
    }

    if (item.affectedComponents?.length) {
      const mapSec = el("section", "hub-doc-section");
      mapSec.append(el("div", "hub-subhead", "Affected Architecture"));
      const chips = el("div", "hub-chip-row");
      for (const comp of item.affectedComponents) {
        chips.append(el("span", "hub-map-chip", comp));
      }
      mapSec.append(chips);
      readingInner.append(mapSec);
    }

    readingCol.append(readingInner);

    // ---- Right Column: Launch Workbench (fixed ergonomic width, sticky launch dock) ----
    const workbench = el("aside", "hub-workbench-col");
    const wbBody = el("div", "hub-workbench-body");

    // Workbench 1: Triage & Priority
    const triageSec = el("section", "hub-wb-section");
    const evalHead = el("div", "hub-roster-head");
    evalHead.append(el("div", "hub-subhead", "Triage"));
    const evalBtn = el("button", "button hub-icon-btn hub-eval-refresh");
    evalBtn.type = "button";
    evalBtn.dataset.focusKey = "evaluate";
    const evalBusy = ui.evaluatingKey === itemKey(item) || Boolean(item.aiEvaluating);
    const hasReadyPr = issueHasReadyPr(item);
    evalBtn.disabled = evalBusy || activePipe;
    evalBtn.title = activePipe
      ? `Locked while ${pipe.id} is in progress`
      : hasReadyPr
        ? "Auto-evaluation paused while a PR is open or ready — click to re-evaluate manually"
        : "Re-evaluate relevance, priority & lane with a read-only AI agent";
    evalBtn.append(
      uiIcon("refresh", evalBusy ? "spinning" : ""),
      el("span", "", evalBusy ? "Evaluating…" : "Re-evaluate"),
    );
    evalBtn.addEventListener("click", () => void reEvaluate(item));
    evalHead.append(evalBtn);

    const evalCard = el("div", `hub-eval-card tone-${tone}`);
    const evalTop = el("div", "hub-eval-top");
    const scoreWrap = el("span", `hub-eval-score tone-${tone}`);
    const scoreTrack = el("span", "hub-score-track");
    const scoreFill = el("span", `hub-score-fill tone-${tone}`);
    scoreFill.style.width = `${Math.max(0, Math.min(100, item.priorityScore ?? 0))}%`;
    scoreTrack.append(scoreFill);
    scoreWrap.append(scoreTrack, el("span", "", `${item.priorityScore}/100`));
    evalTop.append(el("span", "hub-insp-text", sentenceCase(item.priorityReason)), scoreWrap);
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
    triageSec.append(evalHead, evalCard);
    wbBody.append(triageSec);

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
            goToPipeline(item.repoPath, pipe.id, st.runId);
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
      // PR Mode segmented control
      if (item.kind === "pullRequest") {
        const modeSec = el("section", "hub-wb-section");
        modeSec.append(el("div", "hub-subhead", "PR Mode"));
        const modeGroup = el("div", "hub-mode-seg");
        const prModes = [
          { id: "review", label: "Review PR" },
          { id: "fix", label: "Fix PR", disabled: Boolean(item.isFork) },
        ];
        for (const m of prModes) {
          const active = ui.prMode === m.id;
          const opt = el("button", `hub-mode-opt${active ? " active" : ""}`, m.label);
          opt.type = "button";
          opt.disabled = Boolean(m.disabled);
          if (m.disabled) opt.title = "Fork PRs can only be reviewed read-only";
          opt.dataset.focusKey = `pr-mode:${m.id}`;
          opt.setAttribute("aria-pressed", String(active));
          opt.addEventListener("click", () => {
            if (ui.prMode === m.id) return;
            applyLaneState(switchPrMode(ui, m.id, item.recommendedLane), { userEdit: true });
            retryFailedPreview();
            render();
          });
          modeGroup.append(opt);
        }
        modeSec.append(modeGroup);
        wbBody.append(modeSec);
      }

      // Execution Lane 2x2 tile grid
      const laneSec = el("section", "hub-wb-section");
      const laneHead = el("div", "hub-roster-head");
      laneHead.append(
        el("div", "hub-subhead", "Execution Lane"),
        el("span", `hub-lane-chip lane-${lane}`, `${laneLabel(lane)}`),
      );
      const laneGrid = el("div", "hub-lane-grid");
      for (const candidate of LANES) {
        const active = lane === candidate;
        const rec = item.recommendedLane === candidate;
        const opt = el("button", `hub-lane-opt lane-${candidate}${active ? " active" : ""}`);
        opt.type = "button";
        opt.dataset.focusKey = `lane:${candidate}`;
        opt.setAttribute("aria-pressed", String(active));
        opt.addEventListener("click", () => {
          applyLaneState(
            selectLaneOption(ui, candidate, item.recommendedLane, ui.stagePreview?.stages ?? null),
            { userEdit: true },
          );
          if (candidate !== "custom") retryFailedPreview();
          render();
        });
        const head = el("div", "hub-lane-opt-head");
        const nameWrap = el("span", "hub-lane-opt-name");
        nameWrap.append(
          el("span", `hub-lane-dot lane-${candidate}`),
          el("span", "", laneLabel(candidate)),
        );
        head.append(nameWrap);
        if (rec) {
          const badge = el("span", "hub-rec-badge", "Rec");
          badge.title = "Recommended lane";
          head.append(badge);
        }
        const summaryKind =
          item.kind === "pullRequest" && ui.prMode === "fix" ? "issue" : item.kind;
        opt.append(head, el("div", "hub-lane-opt-desc", laneSummary(candidate, summaryKind)));
        laneGrid.append(opt);
      }
      laneSec.append(laneHead, laneGrid);
      wbBody.append(laneSec);

      // Stage Roster: collapsed into a crisp 1-line summary unless Custom lane or expanded.
      const rosterSec = el("section", "hub-wb-section");
      const stages = activeStages();
      const enabledAgents = settingsView?.settings?.enabledAgents ?? [];
      if (ui.stagePreviewError && !ui.customStages) {
        rosterSec.append(el("div", "hub-subhead", "Stages"));
        const err = el("div", "hub-roster-error", ui.stagePreviewError);
        const cfg = el("button", "button", "Configure Model Tiers…");
        cfg.type = "button";
        cfg.addEventListener("click", () => openSettings("tiers"));
        rosterSec.append(err, cfg);
      } else if (stages) {
        const showCards = lane === "custom" || ui.rosterExpanded;
        const rosterHead = el("div", "hub-roster-head");
        const rosterTitle = el("div", "hub-roster-title-wrap");
        const uniqueAgents = [...new Set(stages.map((s) => s.agent).filter(Boolean))].join(" + ");
        rosterTitle.append(
          el("div", "hub-subhead", lane === "custom" ? "Stages · Custom" : "Stages"),
          el(
            "span",
            "hub-roster-count",
            `${stages.length}${uniqueAgents ? ` · ${uniqueAgents}` : ""}`,
          ),
        );
        rosterHead.append(rosterTitle);
        const rosterBtns = el("div", "hub-drawer-actions");
        if (lane === "custom") {
          const resetBtn = el("button", "button hub-roster-reset", "Reset");
          resetBtn.type = "button";
          resetBtn.dataset.focusKey = "roster-reset";
          resetBtn.title = `Reset to ${laneLabel(ui.baseLane ?? item.recommendedLane)} Lane defaults`;
          resetBtn.addEventListener("click", () => {
            applyLaneState(resetCustomLane(ui, item.recommendedLane), { userEdit: true });
            render();
          });
          rosterBtns.append(resetBtn);
        } else {
          const toggleRosterBtn = el(
            "button",
            "button hub-roster-reset",
            showCards ? "Hide" : "Customize ▾",
          );
          toggleRosterBtn.type = "button";
          toggleRosterBtn.dataset.focusKey = "roster-toggle";
          toggleRosterBtn.setAttribute("aria-expanded", String(showCards));
          toggleRosterBtn.addEventListener("click", () => {
            ui.rosterExpanded = !ui.rosterExpanded;
            render();
          });
          rosterBtns.append(toggleRosterBtn);
        }
        rosterHead.append(rosterBtns);
        rosterSec.append(rosterHead);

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
          rosterSec.append(stageList);
        }
      } else {
        rosterSec.append(
          el("div", "hub-subhead", "Stages"),
          el("div", "hub-insp-hint", "Loading stages…"),
        );
      }

      if (
        hasPlanJudge(lane, stages, ui.baseLane) &&
        (item.kind === "issue" || ui.prMode === "fix")
      ) {
        const gateRow = el("div", "hub-gate-toggle");
        const gateSwitch = toggleSwitch(
          "hub-hard-human-gate",
          ui.humanGate,
          () => {
            ui.humanGate = !ui.humanGate;
            render();
          },
          { label: "Pause for plan approval before implementing" },
        );
        gateRow.append(
          el("span", "hub-gate-label", "Pause for plan approval before implementing"),
          gateSwitch,
        );
        rosterSec.append(gateRow);
      }
      wbBody.append(rosterSec);
    }

    // Workbench Pinned Launch Footer
    const inspFoot = el("footer", "hub-insp-foot");

    if (activePipe) {
      const goBtn = el("button", "button primary hub-icon-btn hub-foot-primary");
      goBtn.type = "button";
      goBtn.append(
        el(
          "span",
          "",
          pipe.status === "awaitingGate"
            ? `Review Plan Gate (${pipe.id})`
            : `Open Active Run (${pipe.id})`,
        ),
        uiIcon("arrowRight"),
      );
      goBtn.addEventListener("click", () => goToActive(item, pipe));
      inspFoot.append(goBtn);
    } else if (issuePr) {
      const prLabel = issuePr.number ? `PR #${issuePr.number}` : "Pull Request";
      if (linkedPrHubItem) {
        const openPrBtn = el("button", "button primary hub-icon-btn hub-foot-primary");
        openPrBtn.type = "button";
        openPrBtn.append(el("span", "", `Open ${prLabel}`), uiIcon("arrowRight"));
        openPrBtn.addEventListener("click", () => revealItem(linkedPrHubItem));
        inspFoot.append(openPrBtn);
      } else if (webUrl(issuePr.url)) {
        const ghPrLink = el("a", "button primary hub-icon-btn hub-foot-primary");
        ghPrLink.href = webUrl(issuePr.url);
        ghPrLink.rel = "noopener noreferrer";
        ghPrLink.append(el("span", "", `View ${prLabel} on GitHub ↗`));
        inspFoot.append(ghPrLink);
      }
      if (pipe) {
        const pipeBtn = el("button", "button hub-foot-secondary", `Open Pipeline (${pipe.id})`);
        pipeBtn.type = "button";
        pipeBtn.addEventListener("click", () => goToPipeline(item.repoPath, pipe.id, null));
        inspFoot.append(pipeBtn);
      }
    } else {
      const verb =
        item.kind === "pullRequest" ? (ui.prMode === "fix" ? "Fix PR" : "Review PR") : "Implement";
      const startBtn = el("button", "button primary hub-icon-btn hub-foot-primary");
      startBtn.type = "button";
      startBtn.disabled = ui.launching || (Boolean(ui.stagePreviewError) && !ui.customStages);
      startBtn.append(
        el("span", "", ui.launching ? "Starting…" : `${verb} in ${laneLabel(lane)} Lane`),
        uiIcon("arrowRight"),
      );
      startBtn.addEventListener("click", () => void startSelected(item, lane));
      inspFoot.append(startBtn);
      if (item.kind === "issue" && onPlanIssue) {
        const existingPlan = findPlanForIssue?.(item.repoPath, item.number);
        const planBtn = el(
          "button",
          "button hub-foot-secondary",
          existingPlan ? "Open Plan" : "Plan First",
        );
        planBtn.type = "button";
        planBtn.title = existingPlan
          ? `Open planning session ${existingPlan.id} for #${item.number}`
          : `Collaborate on an architecture plan before implementing #${item.number}`;
        planBtn.addEventListener("click", () => onPlanIssue(item));
        inspFoot.append(planBtn);
      }
    }

    workbench.append(wbBody, inspFoot);
    grid.append(readingCol, workbench);
    dom.inspBody.replaceChildren(grid);
  }

  // Selects `target` while clearing any active Hub filter or collapsed repo/issue group that would
  // otherwise hide it from the visible list (so `activeItem()` never snaps back to another item).
  function revealItem(target) {
    ui.kind = "all";
    ui.priority = "all";
    ui.query = "";
    if (ui.dom?.searchInput) ui.dom.searchInput.value = "";
    if (ui.dom?.prioSelect) ui.dom.prioSelect.value = "all";
    ui.collapsedRepos.delete(target.repoPath);
    expandParentIssuesForPr(target);
    selectItem(target);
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
      ui.refreshTimer = null;
      ui.refreshAgain = false;
      document.body.classList.remove("hub-mode");
      hubEl.hidden = true;
      if (hadPendingRefresh) {
        ui.dirtyWhenHidden = true;
        void syncBadge();
      }
    },
    isShown: () => ui.shown,
    toggleWorkbench() {
      setWorkbenchOpen(!ui.workbenchOpen);
    },
    closePopovers() {
      if (!ui.eventsOpen && !ui.autopilotOpen) return false;
      ui.eventsOpen = false;
      ui.autopilotOpen = false;
      if (ui.dom) renderTopBar(ui.dom);
      return true;
    },
    isWorkbenchOpen: () => ui.workbenchOpen,
    preferredRepoPath() {
      const items = visibleItems();
      const selected = activeItem(items);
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
    selectIssue(repoPath, number) {
      if (!ui.data) {
        ui.pendingSelectIssue = { repoPath, number };
        return;
      }
      const items = ui.data.items ?? [];
      const found = items.find(
        (it) => it.kind === "issue" && it.repoPath === repoPath && it.number === number,
      );
      if (found) {
        ui.pendingSelectIssue = null;
        revealItem(found);
      } else {
        // Hub data may be stale (e.g. a newly published issue): remember target for next reload.
        ui.pendingSelectIssue = { repoPath, number };
      }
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
      const items = ui.data?.items ?? [];
      return (
        items.find(
          (it) => it.kind === "pullRequest" && it.repoPath === repoPath && it.number === number,
        ) ??
        items.find((it) => it.kind === "pullRequest" && it.number === number) ??
        null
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
