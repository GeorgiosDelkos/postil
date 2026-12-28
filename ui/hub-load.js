// What the Hub reads from the server and when it reads it again, and the changes asked of it whose
// answer is the Hub anew: its repositories, its events, a Plan Gate and Autopilot's pause.

import { errorText } from "./dom.js";
import { keepMarkedReady, sameRepoPath } from "./hub.js";

const POLL_SYNC_MS = 1000;
// How often the Hub looks again while only Autopilot launches wait to start.
const POLL_DEFERRED_MS = 10_000;

async function fetchText(route, init) {
  const response = await fetch(route, init);
  const text = await response.text();
  if (!response.ok) throw new Error(text);

  return text;
}

export async function fetchJson(route, init) {
  return JSON.parse(await fetchText(route, init));
}

// Posts `body` as JSON, and resolves to the reply: `postText` as it came, `postJson` parsed.
export const postText = (route, body) =>
  fetchText(route, { method: "POST", body: JSON.stringify(body) });
export const postJson = async (route, body) => JSON.parse(await postText(route, body));

// `values` as a route's query. The server reads a `+` as it is, which `URLSearchParams` writes for
// a space.
export const queryOf = (values) =>
  Object.entries(values)
    .map(([key, value]) => `${key}=${encodeURIComponent(value)}`)
    .join("&");

export function hubLoading({
  ui,
  render,
  renderTopBar,
  flushPendingSelections,
  drawBell,
  syncAnswers,
  setAutopilotEnabled,
  openSettings,
  onItems,
  onBadgeChange,
  onError,
}) {
  const BG_REFRESH_COOLDOWN_MS = 750;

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
        failed.set(what, errorText(error));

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
        const drawn = failuresText();
        setFailedReads(failed, autopilotSeq);
        ui.recent = recent ?? ui.recent;
        onBadgeChange?.(ui.data?.items?.length ?? 0);
        syncPoll();
        if (failuresText() !== drawn) render();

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
      if (!background) onError(errorText(error));
      // A newer load replaced this one: its own end schedules the next poll.
      if (seq !== ui.loadSeq) return;

      // Polling goes on while the last state read says there is something to wait for, less
      // often each time it fails, or one failure would leave "Syncing…" up for good.
      ui.pollFailures += 1;
      failed.set("hub", errorText(error));
      setFailedReads(failed, autopilotSeq);
      syncPoll();
      render();
    }
  }

  const failuresText = () => JSON.stringify([...ui.failedReads]);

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
    syncAnswers();
  }

  // Draws `hub`, what a change made here was answered with. Newer than any load under way: one
  // landing after would put the old state back. That load's end would have polled again, so
  // this does.
  function takeHub(hub) {
    ++ui.loadSeq;
    setHub(hub);
    syncPoll();
    render();
  }

  async function markEventsRead(id = null) {
    try {
      takeHub(await postJson("api/hub/events/read", { id }));
    } catch (error) {
      onError(errorText(error));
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
      const wait = Math.min(...delays);
      ui.pollTimer = setTimeout(() => void load({ background: true }), wait);
    }
  }

  /** Discards a pipeline's Plan Gate. Resolves to whether it was discarded. */
  async function discardGate(item, pipe) {
    try {
      const asked = { repo: item.repoPath, pipeline: pipe.id };
      takeHub(await postJson("api/lane/gate/discard", asked));

      return true;
    } catch (error) {
      onError(errorText(error));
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
      const next = await postJson("api/hub/repos", payload);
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
      onError(errorText(error));
      if (seq === ui.loadSeq) syncPoll();
      return null;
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

      const next = await postJson("api/autopilot/pause", { paused: Boolean(paused) });
      ui.autopilotSeq += 1;
      ui.lastAutopilotText = null;
      ui.autopilot = next;
      ui.failedReads.delete("autopilot");
      syncPoll();
      render();
    } catch (error) {
      onError(errorText(error));
      void load({ background: true });
    } finally {
      ui.autopilotBusy = false;
      if (ui.dom) renderTopBar(ui.dom);
    }
  }

  // A recent project was removed on the welcome screen: drop it from the cached list and
  // current Hub view immediately, then force a fresh load so any pre-DELETE in-flight
  // `GET /api/hub` is superseded instead of re-introducing the removed repository.
  function recentRemoved(path) {
    ui.recent = ui.recent.filter((project) => !sameRepoPath(project.path, path));
    if (ui.data) {
      const events = (ui.data.events ?? []).filter((ev) => !sameRepoPath(ev.repoPath, path));
      setHub(
        {
          ...ui.data,
          repos: (ui.data.repos ?? []).filter((repo) => !sameRepoPath(repo.path, path)),
          items: (ui.data.items ?? []).filter((item) => !sameRepoPath(item.repoPath, path)),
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
  }

  return {
    load,
    takeHub,
    setHub,
    syncPoll,
    refreshInBackground,
    markEventsRead,
    discardGate,
    mutateRepo,
    mutateAutopilot,
    recentRemoved,
  };
}
