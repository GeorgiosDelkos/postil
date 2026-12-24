// The agents in the top bar, each in a ring of what is left of its quota, which open the Usage
// sheet, and the small quota badges in the agent menus (`#agent-picker` and `+ Add reviewer`).
//
// Shares the `api/usage` payload with `usage-dialog.js` and caches finished replies for 5 min so
// window focus events and menu opens never spam provider probes.

import { el } from "./dom.js";
import { agentLogoIcon } from "./ui-icons.js";
import { fetchSettingsJson as request } from "./settings-requests.js";
import {
  highestQuotaTone,
  mergeUsageView,
  nextQuotaRetry,
  quotaTone,
  quotaUnknown,
  tightestQuotaText,
  tightestQuotaWindow,
  usageUrl,
  visibleQuotaAgents,
} from "./usage.js";

const SVG = "http://www.w3.org/2000/svg";
const POLL_MS = 1000;
const FRESH_MS = 300_000;
const ERROR_FRESH_MS = 60_000;
const AUTO_REFRESH_COOLDOWN_MS = 60_000;
const MAX_POLLS = 45;
// Asked again this long after a failed check's `retryAt`, and never sooner than RETRY_MIN_MS.
const RETRY_LATE_MS = 2000;
const RETRY_MIN_MS = 5000;
const USAGE_CACHE_KEY = "postil.usageBarCache";

function readCachedUsage() {
  try {
    const raw = sessionStorage.getItem(USAGE_CACHE_KEY);
    if (!raw) return null;

    const parsed = JSON.parse(raw);
    if (!parsed || typeof parsed.fetchedAtMs !== "number" || !parsed.view) return null;

    return parsed;
  } catch {
    return null;
  }
}

function writeCachedUsage(view, fetchedAtMs) {
  if (!view || view.scanning || view.polling) return;
  try {
    sessionStorage.setItem(USAGE_CACHE_KEY, JSON.stringify({ view, fetchedAtMs }));
  } catch {
    // Ignore storage quota or private-mode errors.
  }
}

// A quota's message as a paragraph, its `code` spans drawn as code (usage-dialog.js).
export function noteParagraph(text, isError = false) {
  const node = el("p", `usage-note${isError ? " is-error" : ""}`);
  const parts = String(text).split(/(`[^`]+`)/g);
  for (const part of parts) {
    if (part.length >= 2 && part.startsWith("`") && part.endsWith("`")) {
      node.append(el("code", "", part.slice(1, -1)));
    } else if (part) {
      node.append(document.createTextNode(part));
    }
  }

  return node;
}

// What stands in for a quota with nothing to show: that it is being read, or why it is not.
export function noQuotaNote(quota) {
  if (!quota || quota.status === "loading") return el("p", "usage-note", "Checking live quota…");
  return noteParagraph(quota.message ?? "Live quota unavailable", quota.status === "error");
}

// A quota window's bar, filled to its used share and coloured by its tone.
export function quotaTrack(usedPercent) {
  const track = el("div", "quota-track");
  const fill = el("div", `quota-fill tone-${quotaTone(usedPercent)}`);
  fill.style.width = `${Math.max(0, Math.min(100, usedPercent))}%`;
  track.append(fill);

  return track;
}

const RING_TONE = { warn: "you", critical: "fail" };

// The tone class's name (`tone-<it>`) of a quota's ring.
export function ringTone(tone) {
  return RING_TONE[tone] ?? "work";
}

// A ring filled to `left` percent: what is left of a quota.
export function ringSvg(left) {
  const box = document.createElementNS(SVG, "svg");
  box.setAttribute("class", "ring");
  box.setAttribute("viewBox", "0 0 32 32");
  box.setAttribute("aria-hidden", "true");
  for (const name of ["ring-all", "ring-left"]) {
    const circle = document.createElementNS(SVG, "circle");
    circle.setAttribute("class", name);
    for (const [key, value] of [
      ["cx", 16],
      ["cy", 16],
      ["r", 14.5],
      ["pathLength", 100],
    ]) {
      circle.setAttribute(key, value);
    }

    if (name === "ring-left") {
      circle.setAttribute("stroke-dasharray", "100 100");
      circle.setAttribute("stroke-dashoffset", String(100 - Math.max(0, Math.min(100, left))));
    }

    box.append(circle);
  }

  return box;
}

export function usageBar({ stripEl, warnDotEl, openUsage }) {
  const cached = readCachedUsage();
  const ui = {
    view: cached?.view ?? null,
    settings: null,
    fetchedAtMs: cached?.fetchedAtMs ?? 0,
    lastForceAtMs: 0,
    inFlight: false,
    pollTimer: null,
    retryTimer: null,
    polls: 0,
    asked: 0,
    started: false,
    stripKey: "",
    // The agents whose rings the bar shows, so a check under way keeps one it showed.
    shown: new Set(),
  };

  function updateWarnDot(tone) {
    if (!warnDotEl) return;

    warnDotEl.hidden = tone === null;
    warnDotEl.classList.toggle("is-critical", tone === "critical");
    warnDotEl.classList.toggle("is-warn", tone === "warn");
  }

  function applyView(view, { fromDialog = false } = {}) {
    const merged = mergeUsageView(ui.view, view);
    ui.view = merged;
    ui.fetchedAtMs = Date.now();
    writeCachedUsage(merged, ui.fetchedAtMs);
    updateWarnDot(highestQuotaTone(merged.agents));

    clearTimeout(ui.pollTimer);
    ui.pollTimer = null;
    if (
      !fromDialog &&
      (merged.scanning || merged.polling) &&
      ui.polls < MAX_POLLS &&
      !document.hidden
    ) {
      ui.polls += 1;
      ui.pollTimer = setTimeout(() => {
        ui.pollTimer = null;
        fetchUsage({ force: false, allowStale: true }).catch(() => {});
      }, POLL_MS);
    } else if (!merged.scanning && !merged.polling) {
      ui.polls = 0;
    }

    askAgainAtRetry(merged);

    renderStrip();
  }

  // A failed quota check is made again by the server at its `retryAt`, the first time it is
  // asked from then: the page asks then, or it would show the failure until something else
  // asked, past the retry it states (#346).
  function askAgainAtRetry(view) {
    clearTimeout(ui.retryTimer);
    ui.retryTimer = null;
    const retryAt = nextQuotaRetry(view?.agents);
    if (retryAt === null) return;

    const wait = Math.max(RETRY_MIN_MS, retryAt * 1000 - Date.now() + RETRY_LATE_MS);
    ui.retryTimer = setTimeout(() => {
      ui.retryTimer = null;
      fetchUsage({ force: false, allowStale: true }).catch(() => {});
    }, wait);
  }

  document.addEventListener("visibilitychange", () => {
    if (
      !document.hidden &&
      ui.started &&
      ui.pollTimer === null &&
      !ui.inFlight &&
      ui.polls < MAX_POLLS &&
      (ui.view?.scanning || ui.view?.polling)
    ) {
      fetchUsage({ force: false, allowStale: true }).catch(() => {});
    }
  });

  function hasErrorQuota() {
    return (ui.view?.agents ?? []).some((agent) => agent?.quota?.status === "error");
  }

  async function fetchUsage({ force = false, allowStale = false, manual = false } = {}) {
    if (!ui.started) return;

    const now = Date.now();
    const settled = ui.view && !ui.view.scanning && !ui.view.polling;
    const freshWindow = hasErrorQuota() ? ERROR_FRESH_MS : FRESH_MS;
    if (!force) {
      if (ui.inFlight) return;
      if (!allowStale && settled && now - ui.fetchedAtMs < freshWindow) return;
    } else if (!manual) {
      if (ui.inFlight || ui.pollTimer !== null) return;
      if (now - ui.lastForceAtMs < AUTO_REFRESH_COOLDOWN_MS) return;
    }

    const token = ++ui.asked;
    ui.inFlight = true;
    if (force) {
      clearTimeout(ui.pollTimer);
      ui.pollTimer = null;
      ui.lastForceAtMs = now;
      ui.polls = 0;
    }

    const base = force ? "api/usage/refresh" : "api/usage";
    const init = force ? { method: "POST" } : undefined;
    try {
      const view = await request(usageUrl(base, "project", "7d"), init);
      if (token !== ui.asked) return;

      ui.inFlight = false;
      applyView(view);
    } catch {
      if (token !== ui.asked) return;
      ui.inFlight = false;
    }
  }

  function enabledNames() {
    return ui.settings?.enabledAgents ?? [];
  }

  // ---- The rings in the top bar ---------------------------------------------------------------

  function renderStrip() {
    const candidates = visibleQuotaAgents(ui.view?.agents, enabledNames());
    const active = candidates.filter(
      (agent) => Boolean(tightestQuotaText(agent.quota)) || quotaUnknown(agent, ui.shown),
    );
    ui.shown = new Set(active.map((agent) => agent.name));

    const key = JSON.stringify(
      active.map((agent) => {
        const tightest = tightestQuotaWindow(agent.quota);
        return [
          agent.name,
          tightest ? [tightest.usedPercent, tightest.tone] : null,
          tightestQuotaText(agent.quota) || unknownSays(agent),
        ];
      }),
    );
    const shouldHide = active.length === 0;
    if (key === ui.stripKey && stripEl.hidden === shouldHide) return;

    ui.stripKey = key;

    if (shouldHide) {
      stripEl.hidden = true;
      stripEl.replaceChildren();

      return;
    }

    const rings = active.map((agent) => {
      const tightest = tightestQuotaWindow(agent.quota);
      const text = tightestQuotaText(agent.quota);
      const ring = el(
        "span",
        `quota-ring tone-${ringTone(tightest?.tone)}${text ? "" : " is-unknown"}`,
      );
      if (tightest) ring.append(ringSvg(100 - tightest.usedPercent));
      else if (!text) ring.append(ringSvg(0));
      ring.append(agentLogoIcon(agent.name) ?? el("span", "", agent.name[0]));
      ring.title = `${agent.name} · ${text || unknownSays(agent)}`;

      return ring;
    });

    stripEl.replaceChildren(...rings);
    stripEl.hidden = false;
  }

  // What a ring with no reading behind it says on hover.
  function unknownSays(agent) {
    const quota = agent.quota;
    if (quota?.status === "loading") return "checking quota…";
    return `quota unknown: ${quota?.message ?? "the last check failed"}`;
  }

  stripEl.addEventListener("click", () => openUsage());

  // ---- Inline Picker Badge --------------------------------------------------------------

  function quotaFor(agentName) {
    return ui.view?.agents?.find((agent) => agent.name === agentName)?.quota ?? null;
  }

  function inlineBadge(agentName) {
    const quota = quotaFor(agentName);
    const tightest = tightestQuotaWindow(quota);
    const text = tightestQuotaText(quota);
    if (!text) return null;

    const badge = el("span", "menu-quota");
    if (tightest) badge.append(meter(tightest));
    badge.append(el("span", "menu-quota-text", text));

    return badge;
  }

  // A small bar filled to the window's used share, coloured by its tone.
  function meter(win) {
    const track = el("span", "quota-mini-track");
    const fill = el("span", `quota-mini-fill tone-${win.tone}`);
    fill.style.width = `${win.usedPercent}%`;
    track.append(fill);

    return track;
  }

  return {
    start() {
      ui.started = true;
      if (ui.view) {
        updateWarnDot(highestQuotaTone(ui.view.agents));
        renderStrip();
      }
      // Paint any cached quotas immediately for zero flicker, then validate project-scoped usage
      // in the background so switching repositories never displays another project's numbers.
      fetchUsage({ force: false, allowStale: true });
    },
    refresh({ force = false, manual = false } = {}) {
      fetchUsage({ force, manual });
    },
    syncView(view) {
      if (!view) return;

      if (view.scope === "project" && view.range === "7d") {
        applyView(view, { fromDialog: true });

        return;
      }

      // Dialog is showing all-projects or another range: merge only account-wide quota data
      // without overwriting the sidebar's project/7d summary or sessionStorage cache.
      if (ui.view) {
        const merged = mergeUsageView(ui.view, {
          ...ui.view,
          agents: view.agents ?? ui.view.agents,
        });
        ui.view = {
          ...ui.view,
          agents: merged.agents.map((a) => {
            const prev = ui.view.agents?.find((old) => old.name === a.name);
            return prev ? { ...prev, quota: a.quota } : a;
          }),
        };
      } else {
        ui.view = { ...view, scope: "project", range: "7d", summary: null };
      }

      updateWarnDot(highestQuotaTone(ui.view.agents));
      renderStrip();
    },
    setSettings(settings) {
      ui.settings = settings;
      renderStrip();
      if (!ui.started || ui.inFlight || ui.pollTimer !== null) return;

      if (!ui.view) {
        fetchUsage({ force: false, allowStale: true });

        return;
      }

      const missing = (settings?.enabledAgents ?? []).some(
        (name) => !ui.view.agents?.some((a) => a.name === name),
      );
      if (missing && Date.now() - ui.fetchedAtMs >= FRESH_MS) {
        fetchUsage({ force: false });
      }
    },
    inlineBadge,
  };
}
