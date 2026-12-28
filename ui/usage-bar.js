// The agents in the top bar, each in a ring of what is left of its quota, which open the Usage
// sheet, and the small quota badges in the agent menus (`#agent-picker` and `+ Add reviewer`).
//
// Shares the `api/usage` payload with `usage-dialog.js` and caches finished replies for 5 min so
// window focus events and menu opens never spam provider probes.

import { el } from "./dom.js";
import { fetchSettingsJson as request } from "./settings-requests.js";
import { agentLogoIcon } from "./ui-icons.js";
import { isReading, usagePoll } from "./usage-poll.js";
import { ringSvg, ringTone } from "./usage-ring.js";
import {
  hiddenQuotaWarning,
  lastReadText,
  mergeUsageView,
  needsAction,
  nextQuotaRetry,
  quotaUnknown,
  tightestQuotaText,
  tightestQuotaWindow,
  usageUrl,
  visibleQuotaAgents,
} from "./usage.js";

const FRESH_MS = 300_000;
const ERROR_FRESH_MS = 60_000;
const AUTO_REFRESH_COOLDOWN_MS = 60_000;
// Asked again this long after a failed check's `retryAt`, and never sooner than RETRY_MIN_MS.
const RETRY_LATE_MS = 2000;
const RETRY_MIN_MS = 5000;
const STRIP_LABEL = "Agents and what is left of their quotas";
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
  if (isReading(view)) return;

  try {
    sessionStorage.setItem(USAGE_CACHE_KEY, JSON.stringify({ view, fetchedAtMs }));
  } catch {
    // Ignore storage quota or private-mode errors.
  }
}

// What a ring with no reading behind it says on hover.
function unknownSays({ quota }) {
  if (quota?.status === "loading") return "checking quota…";

  return `quota unknown: ${quota?.message ?? "the last check failed"}`;
}

export function usageBar({ stripEl, openUsage }) {
  const cached = readCachedUsage();
  const ui = {
    view: cached?.view ?? null,
    fetchedAtMs: cached?.fetchedAtMs ?? 0,
    // The names of the agents the settings enable.
    enabled: [],
    checkedAtMs: 0,
    inFlight: false,
    retryTimer: null,
    started: false,
    stripKey: "",
    // The agents whose rings the bar shows, so a check under way keeps one it showed.
    shown: new Set(),
    // The names of those that wait for the engineer.
    waiting: [],
  };
  const poll = usagePoll({ read, isWanted: () => ui.started, lastView: () => ui.view });

  // ---- Reading ----------------------------------------------------------------------------------

  async function ask(route, init) {
    ui.inFlight = true;
    let view = null;
    try {
      view = await request(usageUrl(route, "project", "7d"), init);
    } catch {
      // The rings stay as they are.
    }

    ui.inFlight = false;
    if (view) applyView(view);
  }

  function read() {
    if (ui.started && !ui.inFlight) void ask("api/usage");
  }

  function readIfOld() {
    const hasFailed = (ui.view?.agents ?? []).some(
      ({ quota }) => quota?.status === "error" || needsAction(quota),
    );
    const freshMs = hasFailed ? ERROR_FRESH_MS : FRESH_MS;
    const isSettled = ui.view && !isReading(ui.view);
    if (!isSettled || Date.now() - ui.fetchedAtMs >= freshMs) read();
  }

  // Has the server ask the providers again, but not soon after the last time.
  function checkProviders() {
    if (!ui.started || ui.inFlight || poll.isWaiting()) return;
    if (Date.now() - ui.checkedAtMs < AUTO_REFRESH_COOLDOWN_MS) return;

    ui.checkedAtMs = Date.now();
    poll.restart();
    void ask("api/usage/refresh", { method: "POST" });
  }

  // Takes `view`, of this project and the last 7 days. While the sheet shows it, the sheet asks
  // for the next one (`isFollowed` false).
  function applyView(view, isFollowed = true) {
    ui.view = mergeUsageView(ui.view, view);
    ui.fetchedAtMs = Date.now();
    writeCachedUsage(ui.view, ui.fetchedAtMs);
    poll.follow(ui.view, isFollowed);
    askAgainAtRetry();
    draw();
  }

  // A failed quota check is made again by the server at its `retryAt`, the first time it is
  // asked from then: the page asks then, or it would show the failure until something else
  // asked, past the retry it states (#346).
  function askAgainAtRetry() {
    clearTimeout(ui.retryTimer);
    const retryAt = nextQuotaRetry(ui.view.agents);
    if (retryAt === null) return;

    const wait = Math.max(RETRY_MIN_MS, retryAt * 1000 - Date.now() + RETRY_LATE_MS);
    ui.retryTimer = setTimeout(read, wait);
  }

  // ---- The rings in the top bar -----------------------------------------------------------------

  // Whether the bar asks the engineer to see to `agent`: only one they enabled, as another they may
  // never have signed in to.
  const isWaiting = ({ name, quota }) => needsAction(quota) && ui.enabled.includes(name);

  function draw() {
    const agents = visibleQuotaAgents(ui.view?.agents, ui.enabled).filter(
      (agent) =>
        isWaiting(agent) || tightestQuotaText(agent.quota) !== "" || quotaUnknown(agent, ui.shown),
    );
    ui.shown = new Set(agents.map((agent) => agent.name));

    const rings = agents.map((agent) => {
      if (isWaiting(agent)) {
        const says = `action needed: ${agent.quota.message ?? "see Usage"}`;

        return { name: agent.name, left: 100, tone: "you", isWaiting: true, says };
      }

      const text = tightestQuotaText(agent.quota);
      const win = tightestQuotaWindow(agent.quota);
      const hidden = hiddenQuotaWarning(agent.quota);
      const tones = [win?.tone, hidden?.tone];

      return {
        name: agent.name,
        // Null for a quota of credits alone, which has no ring.
        left: win ? 100 - win.usedPercent : text ? null : 0,
        tone: ringTone(tones.includes("critical") ? "critical" : (hidden?.tone ?? win?.tone)),
        isUnknown: !text,
        says: [text || unknownSays(agent), text && lastReadText(agent.quota), hidden?.text]
          .filter(Boolean)
          .join(" · "),
      };
    });
    const key = JSON.stringify(rings);
    if (key === ui.stripKey) return;

    ui.stripKey = key;
    stripEl.replaceChildren(...rings.map(ringEl));
    stripEl.hidden = rings.length === 0;
    const waiting = rings.filter((ring) => ring.isWaiting);
    ui.waiting = waiting.map(({ name }) => name);
    stripEl.setAttribute(
      "aria-label",
      [STRIP_LABEL, ...waiting.map(({ name, says }) => `${name}, ${says}`)].join(". "),
    );
  }

  function ringEl({ name, left, tone, isUnknown, isWaiting: waits, says }) {
    const state = `${isUnknown ? " is-unknown" : ""}${waits ? " is-waiting" : ""}`;
    const ring = el("span", `quota-ring tone-${tone}${state}`);
    ring.dataset.agent = name;
    if (left !== null) ring.append(ringSvg(left));
    ring.append(agentLogoIcon(name) ?? el("span", "", name[0]));
    ring.title = `${name} · ${says}`;

    return ring;
  }

  // Opens Usage, at the agent that waits for the engineer when its ring is clicked, or at the first
  // such one from the keyboard, which presses no ring.
  stripEl.addEventListener("click", (event) => {
    const clicked = event.target.closest(".quota-ring")?.dataset.agent;
    openUsage(ui.waiting.find((name) => !clicked || name === clicked) ?? null);
  });

  // ---- The badge in the agent menus -------------------------------------------------------------

  function inlineBadge(agentName) {
    const quota = ui.view?.agents?.find((agent) => agent.name === agentName)?.quota;
    const text = tightestQuotaText(quota);
    if (!text) return null;

    const badge = el("span", "menu-quota");
    const win = tightestQuotaWindow(quota);
    if (win) badge.append(meter(win));
    badge.append(el("span", "menu-quota-text", text));
    badge.title = lastReadText(quota);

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
    // Paints any cached quotas at once, then reads this project's usage, so switching
    // repositories never displays another project's numbers.
    start() {
      ui.started = true;
      if (ui.view) draw();
      read();
    },
    refresh({ force = false } = {}) {
      if (force) checkProviders();
      else readIfOld();
    },
    // Takes the view the Usage sheet read.
    syncView(view) {
      if (view.scope === "project" && view.range === "7d") {
        applyView(view, false);

        return;
      }

      // Of all projects, or another range: only the quotas, which are the account's, are taken.
      const shown = ui.view ?? { ...view, scope: "project", range: "7d", summary: null };
      const { agents } = mergeUsageView(ui.view, { agents: view.agents ?? shown.agents });
      ui.view = {
        ...shown,
        agents: agents?.map((agent) => {
          const known = shown.agents?.find(({ name }) => name === agent.name);

          return known ? { ...known, quota: agent.quota } : agent;
        }),
      };
      draw();
    },
    setSettings(settings) {
      ui.enabled = settings?.enabledAgents ?? [];
      draw();
      if (poll.isWaiting()) return;

      const isMissing = ui.enabled.some(
        (name) => !ui.view?.agents?.some((agent) => agent.name === name),
      );
      if (!ui.view || (isMissing && Date.now() - ui.fetchedAtMs >= FRESH_MS)) read();
    },
    inlineBadge,
  };
}
