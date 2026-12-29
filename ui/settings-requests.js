// What the page asks the process for about its settings: the settings themselves, and the models of
// the agents turned on.

import { sameJson } from "./settings.js";

// How long a dialog waits before asking again while the agent scan runs. Arbitrary: short
// enough that the list appears as soon as the scan ends, long enough not to busy the process.
export const SCAN_POLL_MS = 250;

export async function fetchSettingsJson(route = "api/settings", init = undefined) {
  const response = await fetch(route, init);
  const text = await response.text();
  if (!response.ok) throw new Error(text);

  return JSON.parse(text);
}

// How long a dialog waits before asking again for an agent whose probe failed (one not signed
// in yet, say): the process probes a failed agent again only after 5 s (src/models.rs,
// FAILED_TTL), so asking sooner would only get the same failure.
const FAILED_POLL_MS = 5000;

// The models of a dialog's enabled agents, from api/agents/models, for its model selects. It
// asks again every SCAN_POLL_MS while an agent is being asked, after FAILED_POLL_MS while one
// failed, and asks anew when the agents asked for change (`request`). `onChange(models)` gets
// the reports by agent name whenever a reply changes them; `onError(error)` a request that
// failed.
export function modelReports({ onChange, onError }) {
  let asked = null;
  let timer = null;
  let models = {};

  // Counts requests, so the reply of one that a newer request replaced is dropped.
  let generation = 0;
  let failedRetries = 0;
  let pending = null;
  const MAX_FAILED_RETRIES = 6;
  const hasDoc = typeof document !== "undefined";

  function onVisible() {
    if (!hasDoc || document.hidden || !pending) return;

    const { body, id } = pending;
    pending = null;
    document.removeEventListener?.("visibilitychange", onVisible);
    if (id === generation) void poll(body, id);
  }

  function clearPending() {
    clearTimeout(timer);
    timer = null;
    if (pending && hasDoc) document.removeEventListener?.("visibilitychange", onVisible);
    pending = null;
  }

  function deferUntilVisible(body, id) {
    if (!pending && hasDoc) document.addEventListener?.("visibilitychange", onVisible);
    pending = { body, id };
    timer = null;
  }

  function schedule(body, id, delay) {
    clearPending();
    if (hasDoc && document.hidden) {
      deferUntilVisible(body, id);
      return;
    }
    timer = setTimeout(() => {
      timer = null;
      if (id !== generation) return;

      if (hasDoc && document.hidden) {
        deferUntilVisible(body, id);

        return;
      }

      void poll(body, id);
    }, delay);
  }

  async function poll(body, id) {
    try {
      const reply = await fetchSettingsJson("api/agents/models", { method: "POST", body });
      if (id !== generation) return;

      const changed = !sameJson(reply.models, models);
      models = reply.models;
      // One whose effort could not be read is asked again too, as a failed agent is.
      const unread = (report) => Object.values(report.effort ?? {}).includes(null);
      const failed = Object.values(models).some(
        (report) => report.status === "failed" || unread(report),
      );
      if (reply.loading) {
        // The count of failures stays: a retry of a failed agent is a load too.
        schedule(body, id, SCAN_POLL_MS);
      } else if (failed && failedRetries < MAX_FAILED_RETRIES) {
        const delay = FAILED_POLL_MS * Math.min(1 << failedRetries, 12);
        failedRetries += 1;
        schedule(body, id, delay);
      } else if (!failed) {
        failedRetries = 0;
      }

      if (changed) onChange(models);
    } catch (error) {
      if (id !== generation) return;
      asked = null;
      onError(error);
    }
  }

  return {
    get models() {
      return models;
    },
    // Asks for the models of `settings`' enabled agents, its custom agents as they are (saved
    // or not), unless the last request asked for the same. `effortOf`, the models whose effort
    // levels are shown too (`effortAsk`): each is asked of the agent, so only those in sight.
    request(settings, effortOf = {}) {
      const agents = settings.enabledAgents;
      const body = JSON.stringify({
        agents,
        customAgents: settings.customAgents,
        effortOf,
      });
      if (body === asked) return;

      asked = body;
      generation += 1;
      failedRetries = 0;
      clearPending();
      if (agents.length > 0) void poll(body, generation);
    },
    // Forgets what was asked and stops asking, so the next request asks again: after a
    // rescan, or when the dialog closes.
    reset() {
      asked = null;
      generation += 1;
      failedRetries = 0;
      clearPending();
    },
  };
}
