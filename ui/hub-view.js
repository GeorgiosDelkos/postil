// The multi-repo Agentic Developer Hub view:
// Queue pane: its head holds the monitored repositories and the hippius-mem storage pill (Local
//             Vault vs Remote S3) as chips; below, priority-ranked Issues & Pull Requests
//             across selected repos.
// Inspector:  task evaluation, hippius-mem memories, affected architecture, lane selector,
//             live tier-resolved stage roster, and launch button.
//
// Builds the 2-pane shell and search input once so typing, scrolling, and background sync polls
// never drop focus, caret position, or scroll offsets.

import { checkRow } from "./dialog-parts.js";
import { fillMarkdown } from "./markdown-view.js";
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
  HUB_PANE_DEFAULTS,
  HUB_PANE_LIMITS,
  LANES,
  PRIORITY_META,
  applyStageOverride,
  countItemsByKind,
  dragHubPane,
  filterHubItems,
  fitHubPanes,
  formatAge,
  groupByPriority,
  itemKey,
  keepMarkedReady,
  laneLabel,
  laneSummary,
  memoryBackendSummary,
  parseIssueLabels,
  resetHubPane,
  stepHubPane,
} from "./hub.js";
import { BIG_STEP, STEP } from "./panes.js";
import {
  isFailingCheck,
  isPipelineActive,
  pipelineStatusLabel,
  prNumberOf,
} from "./runs-overview.js";
import {
  modelReports,
  modelSelect,
  picker,
  selectBox,
  stateMark,
  toggleSwitch,
} from "./settings-controls.js";

const POLL_SYNC_MS = 1000;
// How often the Hub looks again while only Autopilot launches wait to start.
const POLL_DEFERRED_MS = 10_000;
const HUB_LAYOUT_KEY = "postil.hub.layout";

function sentenceCase(text) {
  if (!text) return "";
  return text[0].toUpperCase() + text.slice(1);
}

// Whether `lane`, run with `stages`, has a Plan Judge stage, which the Plan Gate follows.
function hasPlanJudge(lane, stages) {
  return (
    lane === "hard" || (lane === "custom" && Boolean(stages?.some((s) => s.kind === "planJudge")))
  );
}

// "gate" or "running": how an active pipeline `pipe` is toned.
const activeTone = (pipe) => (pipe.status === "awaitingGate" ? "gate" : "running");

// The pill that says what `item` is: its kind's icon and its number.
function kindPill(item) {
  const pill = el("span", "hub-kind-pill");
  pill.append(
    uiIcon(item.kind === "pullRequest" ? "pr" : "issue", "hub-meta-icon"),
    el("span", "", `#${item.number}`),
  );
  return pill;
}

function loadHubLayout() {
  try {
    const raw = localStorage.getItem(HUB_LAYOUT_KEY);
    if (!raw) return { ...HUB_PANE_DEFAULTS };
    const inspector = Number(JSON.parse(raw)?.inspector);
    return { inspector: Number.isFinite(inspector) ? inspector : HUB_PANE_DEFAULTS.inspector };
  } catch {
    return { ...HUB_PANE_DEFAULTS };
  }
}

function saveHubLayout(layout) {
  try {
    localStorage.setItem(HUB_LAYOUT_KEY, JSON.stringify(layout));
  } catch {
    // Ignore storage quota / privacy mode errors.
  }
}

export function hubView({
  hubEl,
  issueDialogEl,
  getSettingsView,
  openSettings,
  openRepo,
  openPipeline,
  chooseFolderForHub,
  launchLane,
  onUnreadChange,
  onError,
}) {
  const ui = {
    shown: false,
    // A quiet reload after the Hub changed is under way, and another is owed after it.
    refreshing: false,
    refreshAgain: false,
    refreshTimer: null,
    lastBgRefreshMs: 0,
    lastHubText: null,
    lastAutopilotText: null,
    data: null,
    autopilot: null,
    recent: [],
    kind: "issue",
    priority: "all",
    query: "",
    selectedKey: null,
    chosenLane: null,
    baseLane: null,
    prMode: "review",
    customStages: null,
    humanGate: true,
    stagePreview: null,
    stagePreviewKey: null,
    stagePreviewError: null,
    evaluating: false,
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
    layout: loadHubLayout(),
    dragging: null,
    dom: null,
    modelsSeq: 0,
    reposDigest: null,
    queueDigest: null,
    inspDigest: null,
    // The minute the inspector's ages were drawn in: see `render`.
    inspMinute: null,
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
        syncPoll();
        return;
      }
      const hub = JSON.parse(hubText);
      setHub(hub, hubText);
      ui.recent = recent;
      // The text is kept only with the state it was parsed into: kept for a state a pause or
      // resume made older, the same text read again would pass for what is drawn.
      if (autopilotText !== null && autopilotSeq === ui.autopilotSeq) {
        ui.lastAutopilotText = autopilotText;
        ui.autopilot = JSON.parse(autopilotText);
      }
      onUnreadChange?.(hub.unreadEvents ?? 0);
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
      onUnreadChange?.(updated.unreadEvents ?? 0);
      syncPoll();
      render();
    } catch (error) {
      onError(String(error?.message ?? error));
    }
  }

  // Reads the unread count for the rail's badge while the Hub is hidden: shown, its own loads
  // bring the count. One read at a time: asked for during one, the count is read once more
  // after it, as the one under way may be older than the change that asked. The Hub's changes
  // are few (app.js, `hubChanged`), so the reads are not spaced out.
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
        if (!ui.shown) onUnreadChange?.(badge.unreadEvents ?? 0);
      } while (ui.badgeAgain);
    } catch {
      // Non-critical background badge update.
    } finally {
      ui.badgeInFlight = false;
    }
  }

  // Background sync is now owned by the Rust Hub scheduler; keep a light focus refresh so
  // returning to the window shows any updates that landed while unfocused.
  // Coming back to the window fires both events at once: a load already under way serves both.
  function maybeRefreshOnFocus() {
    if (!ui.shown || document.hidden || ui.refreshing) return;
    void refreshInBackground();
  }

  document.addEventListener("visibilitychange", maybeRefreshOnFocus);
  window.addEventListener("focus", maybeRefreshOnFocus);

  function syncPoll() {
    clearTimeout(ui.pollTimer);
    // A pipeline this app runs tells of its every change (`hubChanged`); one another Postil
    // runs tells this one nothing, so the Hub is read again for it.
    const runsElsewhere = Boolean(ui.data?.items?.some((item) => item.pipeline?.runsElsewhere));
    const scanning = Boolean(ui.data?.ghScanning);
    // Launches Autopilot put off (no free slot, or a quota window) start on the server's own
    // clock: a slow poll shows them start.
    // Not while the window is hidden: coming back to it loads anyway.
    const deferred =
      !document.hidden &&
      ui.autopilot?.enabled &&
      !ui.autopilot.paused &&
      ui.autopilot.pendingCount > 0;
    if (ui.shown && (ui.data?.syncing || runsElsewhere || scanning || deferred)) {
      const base = scanning
        ? 400
        : ui.data?.syncing
          ? POLL_SYNC_MS
          : runsElsewhere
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
    ui.kind = match.kind;
    ui.priority = "all";
    ui.query = "";
    if (ui.dom) ui.dom.searchInput.value = "";
    selectItem(match);
    void markEventsRead(ev.id);
  }

  function visibleItems() {
    const all = ui.data?.items ?? [];
    return filterHubItems(all, { kind: ui.kind, priority: ui.priority, query: ui.query });
  }

  function activeItem(items) {
    if (items.length === 0) return null;
    return items.find((item) => itemKey(item) === ui.selectedKey) ?? items[0];
  }

  // Makes `item` the one inspected, with its recommended lane and the settings' gate. The
  // stage preview is kept: it is read by lane and kind (`fetchStagePreview`), not by item.
  function choose(item, settingsView) {
    ui.selectedKey = itemKey(item);
    ui.chosenLane = item.recommendedLane;
    ui.baseLane = item.recommendedLane;
    ui.prMode = "review";
    ui.customStages = null;
    ui.humanGate = settingsView?.settings?.lanes?.hardHumanGate ?? true;
  }

  // A stage preview that failed is asked for again by the next draw: called when the engineer
  // picks an item or a lane, not on every draw, which would ask without end.
  function retryFailedPreview() {
    if (ui.stagePreviewError) ui.stagePreviewKey = null;
  }

  function selectItem(item) {
    choose(item, getSettingsView?.() ?? null);
    retryFailedPreview();
    render();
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
    ui.stagePreviewKey = key;
    ui.stagePreview = null;
    ui.stagePreviewError = null;
    try {
      const extra = kind === "pullRequest" && writablePr ? "&writablePr=true" : "";
      const reply = await fetchJson(
        `api/lanes/preview?lane=${encodeURIComponent(previewLane)}&kind=${encodeURIComponent(kind)}${extra}`,
      );
      if (ui.stagePreviewKey !== key) return;
      ui.stagePreview = reply;
      render();
    } catch (error) {
      if (ui.stagePreviewKey !== key) return;
      ui.stagePreviewError = String(error.message ?? error);
      render();
    }
  }

  function activeStages() {
    if (ui.chosenLane === "custom" && ui.customStages) return ui.customStages;
    return ui.stagePreview?.stages ?? null;
  }

  function editStage(index, patch) {
    const current = activeStages();
    if (!current || index < 0 || index >= current.length) return;
    if (ui.chosenLane !== "custom") {
      ui.baseLane = ui.chosenLane ?? "middle";
    }
    ui.customStages = applyStageOverride(current, index, patch);
    ui.chosenLane = "custom";
    render();
  }

  async function reEvaluate(item) {
    if (ui.evaluating) return;
    const targetKey = itemKey(item);
    ui.evaluating = true;
    render();
    try {
      const updated = await fetchJson("api/hub/evaluate", {
        method: "POST",
        body: JSON.stringify({
          repo: item.repoPath,
          kind: item.kind,
          number: item.number,
        }),
      });
      if (ui.data?.items) {
        const idx = ui.data.items.findIndex((each) => itemKey(each) === itemKey(updated));
        if (idx >= 0) ui.data.items[idx] = updated;
      }
      // A load asked before this answer may hold the item as it was scored before: it draws
      // nothing now, and the poll it would have scheduled is scheduled here.
      ui.loadSeq += 1;
      syncPoll();
      if (ui.selectedKey === targetKey) {
        ui.chosenLane = updated.recommendedLane;
        ui.baseLane = updated.recommendedLane;
        ui.customStages = null;
      }
    } catch (error) {
      onError(String(error.message ?? error));
    } finally {
      ui.evaluating = false;
      render();
    }
  }

  /**
   * Starts `lane` on `item`. A writable PR run is told its failing CI by the server, as the Hub
   * read it, apart from `extraInstructions`, which are the engineer's.
   */
  async function startSelected(item, lane, extraInstructions = null) {
    if (ui.launching) return;
    ui.launching = true;
    render();
    try {
      const stages = activeStages();
      const writablePr = item.kind === "pullRequest" && ui.prMode === "fix";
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
        humanGate: hasPlanJudge(lane, stages) ? ui.humanGate : false,
        memories: item.memories ?? [],
        writablePr,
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

    const header = el("header", "note-dialog-header");
    const titleHead = el("h2", "note-dialog-title", "New Issue");
    titleHead.id = "hub-issue-dialog-title";
    const closeBtn = el("button", "icon-button");
    closeBtn.type = "button";
    closeBtn.setAttribute("aria-label", "Close");
    closeBtn.append(uiIcon("close"));
    header.append(titleHead, closeBtn);

    const form = el("form", "hub-issue-form");
    form.noValidate = true;

    const repoField = el("label", "hub-issue-field");
    const repoSelect = el("select", "select hub-issue-select");
    repoSelect.id = "hub-issue-repo";
    for (const r of repos) {
      const opt = el("option", "", r.branch ? `${r.name} (${r.branch})` : r.name);
      opt.value = r.path;
      repoSelect.append(opt);
    }
    repoSelect.value = defaultRepo;
    repoField.append(el("span", "hub-issue-label", "Repository"), repoSelect);

    const titleField = el("label", "hub-issue-field");
    const titleInput = el("input", "field hub-issue-input");
    titleInput.id = "hub-issue-title";
    titleInput.type = "text";
    titleInput.placeholder = "Short summary of the bug or missing feature…";
    titleInput.autocomplete = "off";
    titleField.append(el("span", "hub-issue-label", "Title"), titleInput);

    const bodyField = el("label", "hub-issue-field");
    const bodyInput = el("textarea", "field hub-issue-textarea");
    bodyInput.id = "hub-issue-body";
    bodyInput.rows = 7;
    bodyInput.placeholder =
      "Describe what you found, steps to reproduce, or what should be implemented (Markdown supported)…";
    bodyField.append(el("span", "hub-issue-label", "Description"), bodyInput);

    const labelsField = el("label", "hub-issue-field");
    const labelsInput = el("input", "field hub-issue-input");
    labelsInput.id = "hub-issue-labels";
    labelsInput.type = "text";
    labelsInput.placeholder = "bug, enhancement (optional, comma-separated)";
    labelsInput.autocomplete = "off";
    labelsField.append(el("span", "hub-issue-label", "Labels"), labelsInput);

    const errorEl = el("div", "hub-issue-error");
    errorEl.setAttribute("role", "alert");
    errorEl.hidden = true;

    const footer = el("footer", "hub-issue-foot");
    const hint = el("span", "hub-issue-shortcut", "⌘↵ to create");
    const actions = el("div", "hub-issue-actions");
    const cancelBtn = el("button", "button", "Cancel");
    cancelBtn.type = "button";
    const submitBtn = el("button", "button primary hub-icon-btn");
    submitBtn.type = "submit";
    const submitLabel = el("span", "", "Create Issue");
    submitBtn.append(uiIcon("plus"), submitLabel);
    actions.append(cancelBtn, submitBtn);
    footer.append(hint, actions);

    form.append(repoField, titleField, bodyField, labelsField, errorEl, footer);
    dialog.replaceChildren(header, form);

    let submitting = false;
    const setBusy = (busy) => {
      submitting = busy;
      repoSelect.disabled = busy;
      titleInput.disabled = busy;
      bodyInput.disabled = busy;
      labelsInput.disabled = busy;
      cancelBtn.disabled = busy;
      closeBtn.disabled = busy;
      submitBtn.disabled = busy;
      submitLabel.textContent = busy ? "Creating…" : "Create Issue";
    };

    const close = () => {
      if (!submitting && dialog.open) dialog.close();
    };
    closeBtn.addEventListener("click", close);
    cancelBtn.addEventListener("click", close);

    const submit = async () => {
      if (submitting) return;
      const title = titleInput.value.trim();
      if (!title) {
        errorEl.textContent = "Please enter an issue title.";
        errorEl.hidden = false;
        titleInput.focus();
        return;
      }
      errorEl.hidden = true;
      setBusy(true);
      try {
        const reply = await fetchJson("api/hub/issues", {
          method: "POST",
          body: JSON.stringify({
            repo: repoSelect.value,
            title,
            body: bodyInput.value,
            labels: parseIssueLabels(labelsInput.value),
          }),
        });
        ++ui.loadSeq;
        setHub(reply.hub);
        ui.kind = "issue";
        ui.priority = "all";
        ui.query = "";
        if (ui.dom) ui.dom.searchInput.value = "";
        ui.lastAutoSyncMs = Date.now();
        onUnreadChange?.(reply.hub.unreadEvents ?? 0);
        syncPoll();
        if (reply.item) {
          selectItem(reply.item);
        } else {
          render();
        }
        setBusy(false);
        if (dialog.open) dialog.close();
      } catch (error) {
        setBusy(false);
        errorEl.textContent = String(error?.message ?? error);
        errorEl.hidden = false;
      }
    };

    form.addEventListener("submit", (event) => {
      event.preventDefault();
      void submit();
    });
    form.addEventListener("keydown", (event) => {
      if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
        event.preventDefault();
        void submit();
      }
    });
    const onBackdropClick = (event) => {
      if (event.target === dialog) close();
    };
    const onCancel = (event) => {
      if (submitting) event.preventDefault();
    };
    // On the press, not the click: a drag that selects text in the form and ends outside the
    // panel clicks the dialog element too, and must not close it with the draft.
    dialog.addEventListener("mousedown", onBackdropClick);
    dialog.addEventListener("cancel", onCancel);
    dialog.addEventListener(
      "close",
      () => {
        dialog.removeEventListener("mousedown", onBackdropClick);
        dialog.removeEventListener("cancel", onCancel);
      },
      { once: true },
    );

    if (!dialog.open) dialog.showModal();
    titleInput.focus();
  }

  function ensureShell() {
    if (ui.dom) return ui.dom;

    const shell = el("div", "hub-shell");

    // Center pane: Priority Queue (static header + search input so typing never loses focus)
    const queuePane = el("section", "pane hub-queue");
    queuePane.id = "hub-queue";
    // The head, in three rows: the title and the Hub's actions; the repositories, as chips;
    // the kind, the filter and the priority.
    const queueHeader = el("header", "hub-head");
    queueHeader.dataset.drag = "";
    const titleRow = el("div", "hub-head-row");
    const repoList = el("div", "hub-head-row hub-repo-row");
    repoList.setAttribute("role", "group");
    repoList.setAttribute("aria-label", "Repositories");
    const filterRow = el("div", "hub-head-row hub-filter-row");

    const kindTabs = el("div", "hub-kind-tabs");
    kindTabs.setAttribute("role", "radiogroup");
    kindTabs.setAttribute("aria-label", "Work type");
    const kindButtons = new Map();
    const kindCounts = new Map();
    for (const [value, label, iconName] of [
      ["issue", "Issues", "issue"],
      ["pullRequest", "PRs", "pr"],
    ]) {
      const btn = el("button", "hub-kind-tab");
      btn.type = "button";
      btn.setAttribute("role", "radio");
      btn.setAttribute("aria-checked", String(ui.kind === value));
      // Named by its label and count; a narrow queue hides the label from sight only (app.css).
      const countEl = el("span", "hub-kind-count", "0");
      btn.append(uiIcon(iconName, "hub-kind-icon"), el("span", "hub-kind-label", label), countEl);
      btn.addEventListener("click", () => {
        if (ui.kind === value) return;
        ui.kind = value;
        render();
      });
      kindButtons.set(value, btn);
      kindCounts.set(value, countEl);
      kindTabs.append(btn);
    }
    radioArrowKeys([...kindButtons.values()]);

    const controls = el("div", "hub-queue-controls");
    const newIssueBtn = el("button", "button primary hub-icon-btn hub-new-issue-btn");
    newIssueBtn.type = "button";
    newIssueBtn.title = "Create a new GitHub issue";
    // Named by its label, which a narrow queue hides, leaving the plus (app.css).
    newIssueBtn.setAttribute("aria-label", "New Issue");
    newIssueBtn.append(uiIcon("plus"), el("span", "hub-new-issue-label", "New Issue"));
    newIssueBtn.addEventListener("click", () => openCreateIssueDialog());

    const prioSelect = el("select", "select hub-prio-select");
    prioSelect.setAttribute("aria-label", "Filter by priority");
    for (const [val, label] of [
      ["all", "All priorities"],
      ["P0", "P0 Critical"],
      ["P1", "P1 High"],
      ["P2", "P2 Medium"],
      ["P3", "P3 Low"],
    ]) {
      const opt = el("option", "", label);
      opt.value = val;
      prioSelect.append(opt);
    }
    prioSelect.addEventListener("change", () => {
      ui.priority = prioSelect.value;
      render();
    });

    const autopilotBtn = el("button", "button hub-icon-btn");
    autopilotBtn.type = "button";
    const autopilotLabel = el("span", "", "Autopilot: Off");
    autopilotBtn.append(autopilotLabel);
    autopilotBtn.addEventListener("click", async () => {
      if (!ui.autopilot?.enabled) {
        openSettings?.();
        return;
      }
      try {
        const next = await fetchJson("api/autopilot/pause", {
          method: "POST",
          body: JSON.stringify({ paused: !ui.autopilot.paused }),
        });
        ui.autopilotSeq += 1;
        ui.lastAutopilotText = null;
        ui.autopilot = next;
        syncPoll();
        render();
      } catch (error) {
        onError(String(error?.message ?? error));
      }
    });

    const syncBtn = el("button", "button hub-icon-btn");
    syncBtn.type = "button";
    const syncIcon = uiIcon("refresh");
    const syncLabel = el("span", "", "Sync");
    syncBtn.append(syncIcon, syncLabel);
    syncBtn.addEventListener("click", () => void load({ sync: true }));
    controls.append(syncBtn, newIssueBtn);
    titleRow.append(el("h1", "hub-title", "Hub"), autopilotBtn, controls);

    const searchWrap = el("div", "hub-search-wrap");
    const searchInput = el("input", "field hub-search");
    searchInput.type = "text";
    searchInput.setAttribute("aria-label", "Filter issues");
    searchInput.placeholder = "Filter issues by repo, #number, label, or keyword…";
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
    filterRow.append(kindTabs, searchWrap, prioSelect);
    queueHeader.append(titleRow, repoList, filterRow);

    const eventsStrip = el("div", "hub-events-strip");
    eventsStrip.hidden = true;
    const queueList = el("div", "hub-queue-list");
    queuePane.append(queueHeader, eventsStrip, queueList);

    // Right pane: Evaluation & Lane Launch
    const inspPane = el("aside", "pane hub-inspector");
    inspPane.id = "hub-inspector";
    const inspHeader = el("header", "pane-header");
    inspHeader.dataset.drag = "";
    const inspLaneChip = el("span", "hub-lane-chip");
    inspLaneChip.hidden = true;
    inspHeader.append(el("span", "hub-pane-title", "Evaluation & Lane Launch"), inspLaneChip);
    const inspBody = el("div", "hub-inspector-body");
    const inspFoot = el("footer", "hub-insp-foot");
    inspPane.append(inspHeader, inspBody, inspFoot);

    function makeDivider(label, controlsId) {
      const key = "inspector";
      const div = el("div", "hub-divider");
      div.id = `divider-hub-${key}`;
      div.setAttribute("role", "separator");
      div.setAttribute("aria-orientation", "vertical");
      div.setAttribute("aria-label", label);
      div.setAttribute("aria-controls", controlsId);
      const [min, max] = HUB_PANE_LIMITS[key];
      div.setAttribute("aria-valuemin", String(min));
      div.setAttribute("aria-valuemax", String(max));
      div.tabIndex = 0;
      div.title = "Drag to resize · double-click to reset";

      let dragRaf = null;
      let dragClientX = 0;
      const applyDrag = () => {
        const rect = shell.getBoundingClientRect();
        if (rect.width <= 0) return;
        ui.layout = dragHubPane(ui.layout, dragClientX - rect.left, rect.width);
        drawHubLayout();
      };
      const stop = () => {
        if (ui.dragging !== key) return;
        if (dragRaf !== null) {
          cancelAnimationFrame(dragRaf);
          dragRaf = null;
          applyDrag();
        }
        ui.dragging = null;
        div.classList.remove("active");
        document.body.classList.remove("resizing");
        saveHubLayout(ui.layout);
      };
      div.addEventListener("pointerdown", (event) => {
        if (event.button !== 0) return;
        event.preventDefault();
        div.setPointerCapture(event.pointerId);
        ui.dragging = key;
        div.classList.add("active");
        document.body.classList.add("resizing");
      });
      div.addEventListener("pointermove", (event) => {
        if (ui.dragging !== key) return;
        if ((event.buttons & 1) === 0) return stop();
        dragClientX = event.clientX;
        if (dragRaf !== null) return;
        dragRaf = requestAnimationFrame(() => {
          dragRaf = null;
          if (ui.dragging !== key) return;
          applyDrag();
        });
      });
      div.addEventListener("lostpointercapture", stop);
      div.addEventListener("dblclick", () => {
        ui.layout = resetHubPane(ui.layout);
        drawHubLayout();
        saveHubLayout(ui.layout);
      });
      div.addEventListener("keydown", (event) => {
        if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
        event.preventDefault();
        event.stopPropagation();
        const rect = shell.getBoundingClientRect();
        const size = event.shiftKey ? BIG_STEP : STEP;
        const delta = event.key === "ArrowRight" ? size : -size;
        ui.layout = stepHubPane(ui.layout, delta, rect.width);
        drawHubLayout();
        saveHubLayout(ui.layout);
      });
      return div;
    }

    const inspDivider = makeDivider("Evaluation panel width", "hub-inspector");

    shell.append(queuePane, inspDivider, inspPane);
    hubEl.replaceChildren(shell);

    ui.dom = {
      shell,
      inspDivider,
      repoList,
      kindButtons,
      kindCounts,
      newIssueBtn,
      autopilotBtn,
      autopilotLabel,
      prioSelect,
      syncBtn,
      syncIcon,
      syncLabel,
      searchInput,
      eventsStrip,
      queueList,
      inspLaneChip,
      inspBody,
      inspFoot,
    };
    drawHubLayout();
    return ui.dom;
  }

  function drawHubLayout() {
    if (!ui.dom) return;
    const { shell, inspDivider } = ui.dom;
    const shellWidth = shell.getBoundingClientRect().width;
    const drawn = fitHubPanes(ui.layout, shellWidth);
    shell.style.setProperty("--hub-inspector-width", `${drawn.inspector}px`);
    inspDivider.setAttribute("aria-valuenow", String(drawn.inspector));
  }

  let resizeRaf = null;
  window.addEventListener("resize", () => {
    if (!ui.shown || !ui.dom || resizeRaf !== null) return;
    resizeRaf = requestAnimationFrame(() => {
      resizeRaf = null;
      if (ui.shown) drawHubLayout();
    });
  });

  function render() {
    if (!ui.shown) return;
    const dom = ensureShell();
    const settingsView = getSettingsView?.() ?? null;
    if (settingsView?.settings) {
      models.request(settingsView.settings);
    }
    const items = visibleItems();
    const selected = activeItem(items);
    if (selected) {
      const key = itemKey(selected);
      if (ui.selectedKey !== key) choose(selected, settingsView);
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
    const reposDigest = JSON.stringify([
      ui.data?.repos ?? [],
      Boolean(ui.data?.listNotSaved),
      ui.recent,
      settingsView?.memory ?? null,
    ]);
    const kindTotals = countItemsByKind(ui.data?.items);
    // Each item's digest is JSON already, with no line break in it: joined by line breaks, not
    // serialized again, which would escape every body anew on each keystroke.
    const queueDigest = [
      JSON.stringify([
        minuteBucket,
        ui.kind,
        ui.priority,
        ui.autopilot?.enabled ?? false,
        ui.autopilot?.paused ?? false,
        ui.autopilot?.activeCount ?? 0,
        ui.autopilot?.pendingCount ?? 0,
        ui.autopilot?.entries?.length ?? 0,
        ui.data?.unreadEvents ?? 0,
        (ui.data?.events ?? []).slice(0, 6).map((e) => [e.id, e.read]),
        Boolean(ui.data?.syncing),
        Boolean(ui.data?.ghAvailable),
        Boolean(ui.data?.ghScanning),
        (ui.data?.repos ?? []).length,
        (ui.data?.repos ?? []).some((r) => r.exists),
        kindTotals,
        selected ? itemKey(selected) : null,
      ]),
      ...items.map(itemDigest),
    ].join("\n");
    const inspDigest = JSON.stringify([
      ui.chosenLane,
      ui.baseLane,
      ui.prMode,
      [...ui.discarding],
      ui.customStages,
      ui.humanGate,
      ui.stagePreview,
      ui.stagePreviewError,
      ui.evaluating,
      ui.launching,
      ui.modelsSeq,
      settingsView?.settings?.enabledAgents ?? [],
    ]).concat("\n", selected ? itemDigest(selected) : "");

    // Preserve scroll positions and skip unchanged panes so background polls never tear down
    // open pickers, text selection, or description scroll/resize state. A pane that changed is
    // drawn anew, and its focused control's focus goes to the one drawn in its place.
    if (reposDigest !== ui.reposDigest) {
      ui.reposDigest = reposDigest;
      const repoScroll = dom.repoList.scrollTop;
      keepFocus(dom.repoList, () => renderReposContent(dom, settingsView));
      dom.repoList.scrollTop = repoScroll;
    }
    if (queueDigest !== ui.queueDigest) {
      ui.queueDigest = queueDigest;
      const queueScroll = dom.queueList.scrollTop;
      // A card chosen with the keyboard is drawn anew (its selection is in the digest): focus
      // goes to the new card of the same item, not to the page.
      const focusedKey = dom.queueList.contains(document.activeElement)
        ? document.activeElement.closest(".hub-card")?.dataset.key
        : undefined;
      renderQueueContent(dom, items, selected, kindTotals);
      dom.queueList.scrollTop = queueScroll;
      if (focusedKey !== undefined) {
        const card = [...dom.queueList.querySelectorAll(".hub-card")].find(
          (each) => each.dataset.key === focusedKey,
        );
        card?.focus();
      }
    }
    // The ages it shows ("5m ago") move each minute, but redrawn for that alone, a picker
    // open or a field in use there would close: the ages wait while focus is inside.
    const inspFocused = dom.inspBody.contains(document.activeElement);
    const ageMoved = minuteBucket !== ui.inspMinute && !inspFocused;
    if (inspDigest !== ui.inspDigest || ageMoved) {
      ui.inspDigest = inspDigest;
      ui.inspMinute = minuteBucket;
      const inspScroll = dom.inspBody.scrollTop;
      keepFocus(dom.inspBody, () => renderInspectorContent(dom, selected, settingsView));
      dom.inspBody.scrollTop = inspScroll;
    }
  }

  // The repositories as chips in the queue's head: each includes its issues in the queue or
  // not, opens in Code, and stops being monitored; then the recent projects not yet
  // monitored, Add repository, and team memory's state.
  function renderReposContent(dom, settingsView) {
    const frag = document.createDocumentFragment();
    const repos = ui.data?.repos ?? [];
    if (ui.data?.listNotSaved) {
      frag.append(
        el(
          "div",
          "hub-banner",
          "A newer Postil wrote this list: changes made to it here last only until this window closes.",
        ),
      );
    }
    if (repos.length > 1) {
      const allRow = el("label", "hub-chip hub-repo-all");
      const cb = postilCheckbox({
        checked: repos.every((r) => r.selected),
        ariaLabel: "Toggle all repositories",
        onChange: (checked) => mutateRepo({ action: "selectAll", selected: checked }),
      });
      cb.dataset.focusKey = "repos:all";
      allRow.append(cb, el("span", "", "All"));
      frag.append(allRow);
    }
    for (const repo of repos) {
      const chip = el(
        "div",
        `hub-chip hub-repo-chip${repo.selected ? " selected" : ""}${repo.error ? " has-error" : ""}`,
      );
      const toggle = postilCheckbox({
        checked: repo.selected,
        ariaLabel: `Include ${repo.name} in priority queue`,
        title: "Include in priority queue",
        onChange: (checked) => mutateRepo({ action: "select", path: repo.path, selected: checked }),
      });
      toggle.dataset.focusKey = `repo:${repo.path}`;
      const nameBtn = el("button", "hub-repo-name", repo.name);
      nameBtn.type = "button";
      nameBtn.dataset.focusKey = `repo-open:${repo.path}`;
      nameBtn.disabled = !repo.exists;
      const branch = repo.branch || (repo.exists ? "detached" : "missing");
      nameBtn.title = `Open ${repo.path} in Code (${branch})`;
      // A failed sync says so on the chip, and why on its name's tooltip.
      if (repo.error) nameBtn.title = `${repo.error}\n${nameBtn.title}`;
      nameBtn.addEventListener("click", () => openRepo(repo.path));
      const counts = repo.syncing
        ? "syncing…"
        : [
            repo.openIssues ? `${repo.openIssues} iss` : "",
            repo.openPrs ? `${repo.openPrs} PR` : "",
          ]
            .filter(Boolean)
            .join(" · ");
      const removeBtn = el("button", "icon-button hub-repo-remove");
      removeBtn.type = "button";
      removeBtn.append(uiIcon("close"));
      removeBtn.setAttribute("aria-label", `Stop monitoring ${repo.name}`);
      removeBtn.title = "Stop monitoring";
      removeBtn.addEventListener("click", () => mutateRepo({ action: "remove", path: repo.path }));
      chip.append(toggle, nameBtn);
      if (repo.error) {
        const failed = el("span", "hub-repo-meta hub-repo-error", "sync failed");
        failed.title = repo.error;
        chip.append(failed);
      } else if (counts) {
        chip.append(el("span", "hub-repo-meta", counts));
      }
      chip.append(removeBtn);
      frag.append(chip);
    }

    // Recent projects not yet monitored, one click from being added.
    const monitoredPaths = new Set(repos.map((r) => r.path));
    for (const proj of ui.recent
      .filter((p) => p.exists && !monitoredPaths.has(p.path))
      .slice(0, 3)) {
      const row = el("button", "hub-chip hub-recent-btn");
      row.type = "button";
      row.title = `Monitor ${proj.path}`;
      row.append(uiIcon("plus", "hub-meta-icon"), el("span", "", proj.name));
      row.addEventListener("click", () => mutateRepo({ action: "add", path: proj.path }));
      frag.append(row);
    }
    const addBtn = el("button", "hub-chip hub-add-repo");
    addBtn.type = "button";
    addBtn.title = "Add a repository from a folder";
    addBtn.append(uiIcon("plus", "hub-meta-icon"), el("span", "", "Add repository"));
    addBtn.addEventListener("click", () => chooseFolderForHub());
    frag.append(addBtn);

    // hippius-mem's state, at the row's end, using Postil's native `stateMark`.
    const mem = memoryBackendSummary(settingsView?.memory);
    const memBtn = el("button", `hub-chip hub-mem-pill ${mem.kind}`);
    memBtn.type = "button";
    memBtn.title = `${mem.title}: ${mem.detail}. Configure hippius-mem in Settings`;
    const storageIcon =
      mem.storage === "s3" ? uiIcon("cloud", "hub-meta-icon") : uiIcon("database", "hub-meta-icon");
    memBtn.append(
      stateMark({ kind: mem.kind, label: `${mem.title}: ${mem.detail}` }),
      storageIcon,
      el("span", "hub-mem-title", mem.title),
    );
    memBtn.addEventListener("click", () => openSettings());
    frag.append(memBtn);

    dom.repoList.replaceChildren(frag);
  }

  function renderQueueContent(dom, items, selected, kindTotals) {
    for (const [value, btn] of dom.kindButtons.entries()) {
      btn.setAttribute("aria-checked", String(ui.kind === value));
    }
    for (const [value, countEl] of dom.kindCounts.entries()) {
      countEl.textContent = String(kindTotals[value] ?? 0);
    }
    const isPrView = ui.kind === "pullRequest";
    dom.searchInput.setAttribute("aria-label", isPrView ? "Filter pull requests" : "Filter issues");
    dom.searchInput.placeholder = isPrView
      ? "Filter pull requests by repo, #number, label, or keyword…"
      : "Filter issues by repo, #number, label, or keyword…";

    dom.prioSelect.value = ui.priority;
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
    if (!ap?.enabled) {
      dom.autopilotLabel.textContent = "Autopilot: Off";
      dom.autopilotBtn.title = "Configure proactive Hub & Autopilot rules in Settings";
    } else if (ap.paused) {
      dom.autopilotLabel.textContent =
        ap.pendingCount > 0
          ? `Autopilot: Paused · ${ap.pendingCount} waiting`
          : "Autopilot: Paused";
      dom.autopilotBtn.title = `Click to resume Autopilot (${ap.entries?.length ?? 0} logged actions)`;
    } else {
      const counts = [
        ap.activeCount > 0 ? `${ap.activeCount} active` : "",
        ap.pendingCount > 0 ? `${ap.pendingCount} waiting` : "",
      ].filter(Boolean);
      dom.autopilotLabel.textContent =
        counts.length > 0 ? `Autopilot · ${counts.join(", ")}` : "Autopilot: Active";
      // Active counts every pipeline running in this window, the engineer's own too, as the
      // limit on running pipelines does.
      dom.autopilotBtn.title = `Click to pause Autopilot (${ap.entries?.length ?? 0} logged actions). Active counts every pipeline running here, yours too.`;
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

    const unreadEvents = (ui.data?.events ?? []).filter((ev) => !ev.read);
    if (unreadEvents.length === 0) {
      dom.eventsStrip.hidden = true;
      dom.eventsStrip.replaceChildren();
    } else {
      dom.eventsStrip.hidden = false;
      const head = el("div", "hub-events-head");
      head.append(el("span", "", `What's new · ${unreadEvents.length}`));
      const markAllBtn = el("button", "button hub-icon-btn", "Mark all read");
      markAllBtn.type = "button";
      markAllBtn.addEventListener("click", () => void markEventsRead(null));
      head.append(markAllBtn);

      const list = el("div", "hub-events-list");
      for (const ev of unreadEvents.slice(0, 6)) {
        const row = el("button", "hub-event-row");
        row.type = "button";
        const isAlert =
          ev.eventKind === "prCiFailed" ||
          ev.eventKind === "prConflicting" ||
          ev.eventKind === "prChangesRequested" ||
          ev.priority === "P0";
        row.append(
          el("span", `hub-event-tag${isAlert ? " is-alert" : ""}`, ev.summary),
          el("span", "hub-event-title", `${ev.repoName} #${ev.number} · ${ev.title}`),
          el("span", "hub-event-meta", formatAge(ev.timestamp)),
        );
        row.addEventListener("click", () => void openEvent(ev));
        list.append(row);
      }
      dom.eventsStrip.replaceChildren(head, list);
    }

    const frag = document.createDocumentFragment();
    if (ui.data && !ui.data.ghAvailable && !ui.data.ghScanning) {
      frag.append(
        el(
          "div",
          "hub-banner",
          "GitHub CLI (`gh`) was not found on PATH. Install `gh` and run `gh auth login` to sync open issues and pull requests.",
        ),
      );
    }

    const groups = groupByPriority(items);
    if (groups.length === 0) {
      const msg =
        (ui.data?.repos?.length ?? 0) === 0
          ? "Add a repository above to load prioritized issues and PRs."
          : syncing
            ? isPrView
              ? "Fetching open pull requests and recalling team memory…"
              : "Fetching open issues and recalling team memory…"
            : isPrView
              ? "No open pull requests match the current filters."
              : "No open issues match the current filters.";
      frag.append(el("div", "empty", msg));
    } else {
      for (const group of groups) {
        const groupHead = el("div", `hub-group-head tone-${group.tone}`);
        groupHead.append(
          el("span", "hub-group-label", group.label),
          el("span", "hub-group-count", String(group.items.length)),
        );
        frag.append(groupHead);
        for (const item of group.items) {
          const isSelected = selected && itemKey(item) === itemKey(selected);
          const pipe = item.pipeline ?? null;
          const activePipe = isPipelineActive(pipe);
          const statusClass = activePipe
            ? pipe.status === "awaitingGate"
              ? " is-gate"
              : " is-working"
            : "";
          const card = el(
            "div",
            `hub-card tone-${group.tone}${statusClass}${isSelected ? " selected" : ""}`,
          );
          // A group named by its title, not a button: it holds buttons of its own (its runs),
          // which a button's content could not. Focusable, and Enter or Space selects it.
          card.setAttribute("role", "group");
          card.setAttribute("aria-label", item.title);
          if (isSelected) card.setAttribute("aria-current", "true");
          card.tabIndex = 0;
          card.dataset.key = itemKey(item);
          card.addEventListener("click", () => selectItem(item));
          card.addEventListener("keydown", (event) => {
            if (event.target !== card) return;
            if (event.key === "Enter" || event.key === " ") {
              event.preventDefault();
              selectItem(item);
            }
          });

          const row1 = el("div", "hub-card-top");
          const badge = el("span", `hub-prio-badge tone-${group.tone}`, item.priority);
          const titleEl = el("span", "hub-card-title", item.title);
          const badges = el("span", "hub-card-badges");
          if (activePipe) {
            const stage = pipe.stages?.[pipe.currentStage];
            const stageText =
              pipe.status === "awaitingGate"
                ? `${pipe.id} · Plan Gate`
                : stage
                  ? `${pipe.id} · ${stage.label} (${pipe.currentStage + 1}/${pipe.stages.length})`
                  : `${pipe.id} · Working`;
            const runPill = el("button", `hub-run-pill status-${activeTone(pipe)}`);
            runPill.type = "button";
            runPill.title = `Open ${pipe.id} in Run view`;
            if (pipe.status === "running") {
              runPill.append(el("span", "hub-run-spinner"));
            } else {
              runPill.append(el("span", "hub-run-dot"));
            }
            runPill.append(el("span", "", stageText), uiIcon("arrowRight", "hub-run-arrow"));
            runPill.addEventListener("click", (event) => {
              event.stopPropagation();
              goToActive(item, pipe);
            });
            badges.append(runPill);
          } else {
            if (pipe) {
              const pr = pipe.pullRequest;
              const prNum = prNumberOf(pr?.url);
              let pillLabel = `${pipe.id} · ${pipelineStatusLabel(pipe.status)}`;
              if (pr) {
                const draftSuffix = pr.state === "open" && pr.isDraft ? " · draft" : "";
                pillLabel = `${prNum ? `PR #${prNum}` : "PR"} · ${pr.state}${draftSuffix}`;
              } else if (
                pipe.status === "completed" &&
                item.kind === "issue" &&
                pipe.threadState === "open"
              ) {
                pillLabel = `${pipe.id} · Ready for PR`;
              } else if (
                pipe.status === "completed" &&
                item.kind === "pullRequest" &&
                !pipe.writablePr
              ) {
                pillLabel = pipe.prReviewSubmitted
                  ? `${pipe.id} · Reviewed`
                  : `${pipe.id} · Ready to Submit`;
              }
              const histPill = el("button", `hub-run-pill status-${pipe.status}`, pillLabel);
              histPill.type = "button";
              histPill.title = `View ${pipe.id} (${pipelineStatusLabel(pipe.status)})`;
              histPill.addEventListener("click", (event) => {
                event.stopPropagation();
                goToPipeline(item.repoPath, pipe.id, null);
              });
              badges.append(histPill);
            }
            const scoreChip = el(
              "span",
              `hub-card-score tone-${group.tone}`,
              `${item.priorityScore}`,
            );
            scoreChip.title = `Priority score ${item.priorityScore}/100`;
            const laneChip = el(
              "span",
              `hub-lane-chip lane-${item.recommendedLane}`,
              `${laneLabel(item.recommendedLane)} Lane`,
            );
            badges.append(scoreChip, laneChip);
          }
          row1.append(badge, titleEl, badges);

          const row2 = el("div", "hub-card-meta");
          const leftMeta = el("div", "hub-card-sub");
          leftMeta.append(el("span", "hub-repo-pill", item.repoName), kindPill(item));
          if (item.priorityReason) {
            leftMeta.append(
              el("span", "hub-card-sep", "·"),
              el("span", "hub-card-reason", sentenceCase(item.priorityReason)),
            );
          }
          if (item.kind === "pullRequest") {
            leftMeta.append(
              el("span", "hub-card-sep", "·"),
              el(
                "span",
                "hub-card-stat",
                `+${item.additions} -${item.deletions} (${item.changedFiles}f)`,
              ),
            );
            if (item.checksState) {
              leftMeta.append(
                el("span", "hub-card-sep", "·"),
                el("span", "hub-card-stat", `CI: ${item.checksState}`),
              );
            }
          }
          if (item.memories?.length) {
            leftMeta.append(
              el("span", "hub-card-sep", "·"),
              el(
                "span",
                "hub-card-stat",
                `${item.memories.length} memor${item.memories.length === 1 ? "y" : "ies"}`,
              ),
            );
          }
          if (item.labels?.length) {
            for (const lbl of item.labels.slice(0, 3)) {
              leftMeta.append(el("span", "hub-label-chip", lbl));
            }
          }
          row2.append(leftMeta);
          const age = formatAge(item.updatedAt);
          if (age) row2.append(el("span", "hub-card-age", age));

          card.append(row1, row2);
          frag.append(card);
        }
      }
    }

    dom.queueList.replaceChildren(frag);
  }

  function renderInspectorContent(dom, item, settingsView) {
    if (!item) {
      dom.inspLaneChip.hidden = true;
      dom.inspBody.replaceChildren(
        el("div", "empty", "Select an issue or PR from the queue to inspect and launch."),
      );
      dom.inspFoot.hidden = true;
      return;
    }
    dom.inspFoot.hidden = false;

    const pipe = item.pipeline ?? null;
    const activePipe = isPipelineActive(pipe);
    const lane = ui.chosenLane ?? item.recommendedLane;
    const prioMeta = PRIORITY_META[item.priority] ?? PRIORITY_META.P2;
    const tone = prioMeta.tone;

    dom.inspLaneChip.hidden = false;
    if (activePipe) {
      dom.inspLaneChip.className = `hub-lane-chip status-${activeTone(pipe)}`;
      dom.inspLaneChip.textContent = `${pipe.id} · ${pipelineStatusLabel(pipe.status)}`;
    } else {
      dom.inspLaneChip.className = `hub-lane-chip lane-${lane}`;
      dom.inspLaneChip.textContent = `${laneLabel(lane)} Lane`;
    }

    const frag = document.createDocumentFragment();
    const metaLine = el("div", "hub-insp-meta");
    const prioBadge = el("span", `hub-prio-badge tone-${tone}`, item.priority);
    metaLine.append(prioBadge, el("span", "hub-repo-pill", item.repoName), kindPill(item));
    const age = formatAge(item.updatedAt);
    if (age) metaLine.append(el("span", "hub-insp-age", age));
    if (webUrl(item.url)) {
      const ghLink = el("a", "md-link", "Open on GitHub ↗");
      ghLink.href = webUrl(item.url);
      ghLink.rel = "noopener noreferrer";
      ghLink.style.marginLeft = "auto";
      metaLine.append(ghLink);
    }
    const titleEl = el("h2", "hub-insp-title", item.title);

    const signals = el("div", "hub-insp-section");
    const evalHead = el("div", "hub-roster-head");
    evalHead.append(el("div", "hub-subhead", "Priority & Evaluation"));
    const evalBtn = el("button", "button hub-icon-btn hub-eval-refresh");
    evalBtn.type = "button";
    evalBtn.dataset.focusKey = "evaluate";
    evalBtn.disabled = ui.evaluating || activePipe;
    evalBtn.title = activePipe
      ? `Locked while ${pipe.id} is in progress`
      : "Re-evaluate priority & lane with hippius-mem";
    evalBtn.append(
      uiIcon("refresh", ui.evaluating ? "spinning" : ""),
      el("span", "", ui.evaluating ? "Re-evaluating…" : "Re-evaluate"),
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
    evalCard.append(evalTop, el("p", "hub-insp-hint", item.laneReason));
    signals.append(evalHead, evalCard);

    frag.append(metaLine, titleEl, signals);

    // Structured CI Checks on Pull Requests
    if (item.kind === "pullRequest" && (item.checks?.length || item.isDraft)) {
      const ciSec = el("div", "hub-insp-section");
      const ciHead = el("div", "hub-roster-head");
      ciHead.append(
        el(
          "div",
          "hub-subhead",
          item.checks?.length ? `CI Checks (${item.checks.length})` : "Pull Request Readiness",
        ),
      );
      const failingChecks = (item.checks ?? []).filter(isFailingCheck);
      const quickBar = el("div", "runs-thread-actions");
      if (failingChecks.length > 0 && !activePipe) {
        const fixCiBtn = el("button", "button primary", "Fix Failing CI with Agent");
        fixCiBtn.type = "button";
        fixCiBtn.disabled = ui.launching;
        fixCiBtn.addEventListener("click", () => {
          ui.prMode = "fix";
          void startSelected(
            item,
            "easy",
            `Fix the failing CI checks on PR #${item.number}, and verify locally with tests and lints so the PR is ready to merge.`,
          );
        });
        quickBar.append(fixCiBtn);
      }
      if (item.isDraft) {
        const readyBtn = el("button", "button", "Mark Ready for Review");
        readyBtn.type = "button";
        readyBtn.addEventListener("click", () => void markHubPrReady(item, readyBtn));
        quickBar.append(readyBtn);
      }
      if (quickBar.childElementCount > 0) ciHead.append(quickBar);
      ciSec.append(ciHead);
      if (item.checks?.length) {
        const ciList = el("div", "runs-findings-list");
        for (const chk of item.checks) ciList.append(checkRow(chk));
        ciSec.append(ciList);
      }
      if (item.ciFailureExcerpt) {
        const excerptEl = el("pre", "hub-ci-excerpt", item.ciFailureExcerpt);
        ciSec.append(excerptEl);
      }
      frag.append(ciSec);
    }

    // Team memory hits
    if (item.memories?.length) {
      const memSec = el("div", "hub-insp-section");
      memSec.append(el("div", "hub-subhead", `Team Memory (${item.memories.length})`));
      for (const hit of item.memories) {
        const card = el("div", "hub-mem-hit");
        card.append(el("span", "hub-mem-id", hit.id), el("span", "", hit.summary));
        memSec.append(card);
      }
      frag.append(memSec);
    }

    // Affected architecture components
    if (item.affectedComponents?.length) {
      const mapSec = el("div", "hub-insp-section");
      mapSec.append(el("div", "hub-subhead", "Affected Architecture (Map)"));
      const chips = el("div", "hub-chip-row");
      for (const comp of item.affectedComponents) {
        chips.append(el("span", "hub-map-chip", comp));
      }
      mapSec.append(chips);
      frag.append(mapSec);
    }

    // Description preview (GitHub-style rendered Markdown)
    if (item.body?.trim()) {
      const desc = el("div", "hub-insp-section");
      const descHead = el("div", "hub-roster-head");
      descHead.append(el("div", "hub-subhead", "Description"));
      if (item.author) descHead.append(el("span", "hub-desc-meta", `@${item.author}`));
      const descBody = el("div", "hub-insp-desc hub-prose");
      // An issue of any repository the Hub follows: its paths are not the open project's.
      fillMarkdown(descBody, item.body.trim().slice(0, 12000), { files: false });
      desc.append(descHead, descBody);
      frag.append(desc);
    }

    if (activePipe) {
      // Active run section: live stage progress + locked launch controls until finished
      const activeSec = el("div", "hub-insp-section hub-active-run-section");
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
            // Drawn off (its key is in the redraw check) until the request settles: a redraw
            // meanwhile draws it off too, and one after a failure draws it on.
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
            ? "Paused at Plan Gate — waiting for your approval"
            : (() => {
                const st = pipe.stages?.[pipe.currentStage];
                return st
                  ? `Stage ${pipe.currentStage + 1} of ${pipe.stages.length} — ${st.label}`
                  : "Pipeline is currently working";
              })(),
        ),
      );
      banner.append(
        bannerTop,
        el(
          "p",
          "hub-insp-hint",
          `New launches and roster edits are locked while ${pipe.id} is in progress. Click a stage or open the run below to follow live output.`,
        ),
      );

      const liveStages = el("div", "hub-stage-list");
      for (const [idx, st] of (pipe.stages ?? []).entries()) {
        const isCurrent = idx === pipe.currentStage && st.status === "running";
        const clickable = Boolean(st.runId);
        const row = el(
          clickable ? "button" : "div",
          `hub-stage-row hub-live-stage stage-${st.status} lane-${pipe.lane}${isCurrent ? " current" : ""}${clickable ? " clickable" : ""}`,
        );
        if (clickable) {
          row.type = "button";
          row.title = `Open ${st.runId} (${st.label})`;
          row.addEventListener("click", () => {
            goToPipeline(item.repoPath, pipe.id, st.runId);
          });
        }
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
        const nameEl = el("span", "hub-stage-name", st.label);
        nameEl.title = st.label;
        const agentEl = el("span", "slot-agent hub-stage-agent");
        const logo = agentLogoIcon(st.agent);
        if (logo) agentEl.append(logo);
        agentEl.append(el("span", "hub-live-agent-name", st.agent));
        const modelEl = el(
          "span",
          `hub-live-model${st.model ? "" : " muted"}`,
          st.model || "Agent default",
        );
        modelEl.title = st.model || "Agent default";
        row.append(indicator, nameEl, agentEl, modelEl);
        liveStages.append(row);
      }

      activeSec.append(activeHead, banner, liveStages);
      frag.append(activeSec);
    } else {
      if (pipe) {
        const lastSec = el("div", "hub-insp-section");
        const lastCard = el("div", `hub-last-run status-${pipe.status}`);
        const lastText = el("div", "hub-last-run-info");
        const pr = pipe.pullRequest;
        const prNum = prNumberOf(pr?.url);
        let summaryText = `${laneLabel(pipe.lane)} Lane · ${pipelineStatusLabel(pipe.status)}`;
        if (pr) {
          const draftSuffix = pr.state === "open" && pr.isDraft ? " · draft" : "";
          summaryText = `${laneLabel(pipe.lane)} Lane · ${prNum ? `PR #${prNum}` : "PR"} (${pr.state}${draftSuffix})`;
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
        if (webUrl(pr?.url)) {
          const prLink = el("a", "md-link", `${prNum ? `PR #${prNum}` : "PR"} ↗`);
          prLink.href = webUrl(pr.url);
          prLink.rel = "noopener noreferrer";
          lastText.append(prLink);
        }
        const readyForAction =
          pipe.status === "completed" &&
          ((item.kind === "issue" && !pr && pipe.threadState === "open") ||
            (item.kind === "pullRequest" && !pipe.writablePr && !pipe.prReviewSubmitted));
        const viewBtn = el(
          "button",
          readyForAction
            ? "button primary hub-icon-btn hub-eval-refresh"
            : "button hub-icon-btn hub-eval-refresh",
        );
        viewBtn.type = "button";
        const btnLabel =
          readyForAction && item.kind === "issue"
            ? "Review & Open PR"
            : readyForAction && item.kind === "pullRequest"
              ? "Review & Submit"
              : "Open Pipeline";
        viewBtn.append(el("span", "", btnLabel), uiIcon("arrowRight"));
        viewBtn.addEventListener("click", () => {
          goToPipeline(item.repoPath, pipe.id, null);
        });
        lastCard.append(lastText, viewBtn);
        lastSec.append(lastCard);
        frag.append(lastSec);
      }

      // PR Mode selector (Review vs Fix & Ready)
      if (item.kind === "pullRequest") {
        const modeSec = el("div", "hub-insp-section");
        modeSec.append(el("div", "hub-subhead", "PR Mode"));
        const modeGroup = el("div", "hub-lane-picker");
        const prModes = [
          { id: "review", label: "Review PR (Read-Only)" },
          { id: "fix", label: "Fix & Ready PR (Writable)" },
        ];
        for (const m of prModes) {
          const active = ui.prMode === m.id;
          const opt = el("button", `hub-lane-opt${active ? " active" : ""}`, m.label);
          opt.type = "button";
          opt.dataset.focusKey = `pr-mode:${m.id}`;
          opt.setAttribute("aria-pressed", String(active));
          opt.addEventListener("click", () => {
            if (ui.prMode === m.id) return;
            // The preview is read by mode too: the draw asks for this mode's.
            ui.prMode = m.id;
            ui.customStages = null;
            render();
          });
          modeGroup.append(opt);
        }
        modeSec.append(modeGroup);
        frag.append(modeSec);
      }

      // Lane selector
      const laneSec = el("div", "hub-insp-section");
      laneSec.append(el("div", "hub-subhead", "Execution Lane"));
      const laneGroup = el("div", "hub-lane-picker");
      for (const candidate of LANES) {
        const active = lane === candidate;
        const rec = item.recommendedLane === candidate;
        const opt = el("button", `hub-lane-opt lane-${candidate}${active ? " active" : ""}`);
        opt.type = "button";
        opt.dataset.focusKey = `lane:${candidate}`;
        opt.addEventListener("click", () => {
          if (candidate === "custom") {
            if (!ui.customStages && ui.stagePreview?.stages) {
              ui.customStages = ui.stagePreview.stages.map((st) => ({ ...st }));
            }
            if (ui.chosenLane !== "custom") {
              ui.baseLane = ui.chosenLane ?? item.recommendedLane;
            }
            ui.chosenLane = "custom";
            render();
            return;
          }
          ui.chosenLane = candidate;
          ui.baseLane = candidate;
          ui.customStages = null;
          retryFailedPreview();
          render();
        });
        const head = el("div", "hub-lane-opt-head");
        const nameWrap = el("span", "hub-lane-opt-name");
        nameWrap.append(
          el("span", `hub-lane-dot lane-${candidate}`),
          el("span", "", `${laneLabel(candidate)} Lane`),
        );
        head.append(nameWrap);
        if (rec) head.append(el("span", "hub-rec-badge", "Recommended"));
        opt.append(head, el("div", "hub-lane-opt-desc", laneSummary(candidate, item.kind)));
        laneGroup.append(opt);
      }
      laneSec.append(laneGroup);
      frag.append(laneSec);

      // Stage Roster section designed like Execution Lane (flat stack of left-accented cards)
      const rosterSec = el("div", "hub-insp-section hub-roster-section");
      const stages = activeStages();
      const enabledAgents = settingsView?.settings?.enabledAgents ?? [];
      if (ui.stagePreviewError && !ui.customStages) {
        rosterSec.append(el("div", "hub-subhead", "Stage Roster"));
        const err = el("div", "hub-roster-error", ui.stagePreviewError);
        const cfg = el("button", "button", "Configure Tiers in Settings");
        cfg.type = "button";
        cfg.addEventListener("click", () => openSettings());
        rosterSec.append(err, cfg);
      } else if (stages) {
        const rosterHead = el("div", "hub-roster-head");
        rosterHead.append(
          el(
            "div",
            "hub-subhead",
            lane === "custom"
              ? "Stage Roster (Customized)"
              : "Stage Roster (from Capability Tiers)",
          ),
        );
        if (lane === "custom") {
          const resetBtn = el("button", "button hub-roster-reset", "Reset");
          resetBtn.type = "button";
          resetBtn.dataset.focusKey = "roster-reset";
          resetBtn.title = `Reset to ${laneLabel(ui.baseLane ?? item.recommendedLane)} Lane defaults`;
          resetBtn.addEventListener("click", () => {
            ui.chosenLane = ui.baseLane ?? item.recommendedLane;
            ui.customStages = null;
            render();
          });
          rosterHead.append(resetBtn);
        }
        rosterSec.append(rosterHead);

        const stageList = el("div", "hub-stage-list");
        for (const [idx, st] of stages.entries()) {
          const tierClass = st.tier ? ` tier-${st.tier}` : "";
          const row = el("div", `hub-stage-row lane-${lane}${tierClass}`);
          const nameEl = el("span", "hub-stage-name", st.label);
          nameEl.title = st.label;

          const agentChoices = enabledAgents.includes(st.agent)
            ? enabledAgents
            : [st.agent, ...enabledAgents];
          const agentSelect = selectBox(
            `hub-stage-${idx}-agent`,
            `Agent for ${st.label}`,
            agentChoices.map((name) => [name, name]),
            st.agent,
            (chosen) => editStage(idx, { agent: chosen, model: null }),
          );
          const agentCell = el("span", "slot-agent hub-stage-agent");
          const logo = agentLogoIcon(st.agent);
          if (logo) agentCell.append(logo);
          agentCell.append(picker(agentSelect));

          const modelCell = modelSelect(
            `hub-stage-${idx}-model`,
            { name: st.agent, model: st.model ?? null },
            models.models[st.agent],
            (chosen) => editStage(idx, { model: chosen }),
          );

          row.append(
            el("span", `hub-stage-num lane-${lane}`, `${idx + 1}`),
            nameEl,
            agentCell,
            modelCell,
          );
          stageList.append(row);
        }
        rosterSec.append(stageList);
      } else {
        rosterSec.append(
          el("div", "hub-subhead", "Stage Roster"),
          el("div", "hub-insp-hint", "Resolving capability tiers…"),
        );
      }

      if (hasPlanJudge(lane, stages) && (item.kind === "issue" || ui.prMode === "fix")) {
        const gateRow = el("div", "hub-gate-toggle");
        const gateSwitch = toggleSwitch(
          "hub-hard-human-gate",
          ui.humanGate,
          () => {
            ui.humanGate = !ui.humanGate;
            render();
          },
          { label: "Pause after Stage 2 (Plan Judge) for my approval" },
        );
        gateRow.append(
          el("span", "hub-gate-label", "Pause after Stage 2 (Plan Judge) for approval"),
          gateSwitch,
        );
        rosterSec.append(gateRow);
      }
      frag.append(rosterSec);
    }
    dom.inspBody.replaceChildren(frag);

    // Footer launch bar
    const openBtn = el("button", "button", "Inspect Repo");
    openBtn.type = "button";
    openBtn.addEventListener("click", () => openRepo(item.repoPath));

    if (activePipe) {
      const goBtn = el("button", "button primary hub-icon-btn");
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
      dom.inspFoot.replaceChildren(openBtn, goBtn);
    } else {
      const verb =
        item.kind === "pullRequest"
          ? ui.prMode === "fix"
            ? "Fix & Ready PR"
            : "Review PR"
          : "Implement";
      const startBtn = el("button", "button primary hub-icon-btn");
      startBtn.type = "button";
      startBtn.disabled = ui.launching || (Boolean(ui.stagePreviewError) && !ui.customStages);
      startBtn.append(
        el("span", "", ui.launching ? "Starting…" : `${verb} in ${laneLabel(lane)} Lane`),
        uiIcon("arrowRight"),
      );
      startBtn.addEventListener("click", () => void startSelected(item, lane));
      dom.inspFoot.replaceChildren(openBtn, startBtn);
    }
  }

  return {
    show() {
      ui.shown = true;
      document.body.classList.add("hub-mode");
      hubEl.hidden = false;
      render();
      drawHubLayout();
      void load();
    },
    hide() {
      ui.shown = false;
      clearTimeout(ui.pollTimer);
      clearTimeout(ui.refreshTimer);
      ui.refreshTimer = null;
      ui.refreshAgain = false;
      // A change still waiting for its reload is let go with it: the count is read instead,
      // as nothing reads it again until the Hub next changes.
      void syncBadge();
      if (ui.dragging) {
        ui.dragging = null;
        ui.dom?.inspDivider.classList.remove("active");
        document.body.classList.remove("resizing");
      }
      models.reset();
      ui.reposDigest = null;
      ui.queueDigest = null;
      ui.inspDigest = null;
      document.body.classList.remove("hub-mode");
      hubEl.hidden = true;
    },
    isShown: () => ui.shown,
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
    // The Hub changed on the server: shown, it is read again, which brings the badge's count
    // too; hidden, only the count is read.
    changed() {
      if (ui.shown) refreshInBackground();
      else void syncBadge();
    },
    // Team memory's state is in the repositories' digest: drawn again when it changed.
    renderMemory: render,
    async addMonitoredRepo(path) {
      await mutateRepo({ action: "add", path });
    },
    invalidateStages() {
      ui.stagePreviewKey = null;
      models.reset();
      if (ui.shown) {
        render();
        void load({ background: true });
      }
    },
  };
}
