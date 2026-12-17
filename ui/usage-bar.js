// The agents in the top bar, each in a ring of what is left of its quota, their popover, and the
// small quota badges in the agent menus (`#agent-picker` and `+ Add reviewer`).
//
// Shares the `api/usage` payload with `usage-dialog.js` and caches finished replies for 5 min so
// window focus events and menu opens never spam provider probes.

import { agentLogoIcon, el } from "./dom.js";
import { fetchSettingsJson as request } from "./settings-controls.js";
import {
  formatCost,
  formatCredits,
  formatPercent,
  formatReset,
  formatTokens,
  hasQuotaData,
  highestQuotaTone,
  mergeUsageView,
  quotaTone,
  rangeLabel,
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

// A quota's message as a paragraph, its `code` spans drawn as code: the popover's and the
// Usage dialog's (usage-dialog.js).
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

// An agent's credits as a row under its quota windows.
export function creditRow(credits) {
  const row = el("div", "quota-credit");
  row.append(
    el("span", "quota-label", credits.label),
    el("span", "quota-credit-value", formatCredits(credits)),
  );
  return row;
}

const RING_TONE = { warn: "you", critical: "fail" };

// A ring filled to `left` percent: what is left of a quota.
function ringSvg(left) {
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

export function usageBar({ stripEl, popoverEl, warnDotEl, openUsage }) {
  const cached = readCachedUsage();
  const ui = {
    view: cached?.view ?? null,
    settings: null,
    fetchedAtMs: cached?.fetchedAtMs ?? 0,
    lastForceAtMs: 0,
    inFlight: false,
    refreshing: false,
    error: null,
    pollTimer: null,
    polls: 0,
    asked: 0,
    started: false,
    stripKey: "",
    popoverKey: "",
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
    ui.refreshing = false;
    ui.error = null;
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

    renderStrip();
    if (!popoverEl.hidden) renderPopover();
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
      ui.refreshing = true;
      ui.polls = 0;
      if (!popoverEl.hidden) renderPopover();
    }
    const base = force ? "api/usage/refresh" : "api/usage";
    const init = force ? { method: "POST" } : undefined;
    try {
      const view = await request(usageUrl(base, "project", "7d"), init);
      if (token !== ui.asked) return;
      ui.inFlight = false;
      applyView(view);
    } catch (error) {
      if (token !== ui.asked) return;
      ui.inFlight = false;
      ui.refreshing = false;
      ui.error = String(error.message ?? error);
      if (!popoverEl.hidden) renderPopover();
    }
  }

  function enabledNames() {
    return ui.settings?.enabledAgents ?? [];
  }

  // ---- The rings in the top bar ---------------------------------------------------------------

  function renderStrip() {
    const candidates = visibleQuotaAgents(ui.view?.agents, enabledNames());
    const active = candidates.filter((agent) => Boolean(tightestQuotaText(agent.quota)));

    const key = JSON.stringify(
      active.map((agent) => {
        const tightest = tightestQuotaWindow(agent.quota);
        return [
          agent.name,
          tightest ? [tightest.usedPercent, tightest.tone] : null,
          tightestQuotaText(agent.quota),
        ];
      }),
    );
    const shouldHide = active.length === 0;
    if (key === ui.stripKey && stripEl.hidden === shouldHide) return;
    ui.stripKey = key;

    if (shouldHide) {
      closePopover();
      stripEl.hidden = true;
      stripEl.replaceChildren();
      return;
    }

    const rings = active.map((agent) => {
      const tightest = tightestQuotaWindow(agent.quota);
      const ring = el("span", `quota-ring tone-${RING_TONE[tightest?.tone] ?? "work"}`);
      if (tightest) ring.append(ringSvg(100 - tightest.usedPercent));
      ring.append(agentLogoIcon(agent.name) ?? el("span", "", agent.name[0]));
      ring.title = `${agent.name} · ${tightestQuotaText(agent.quota)}`;
      return ring;
    });

    stripEl.replaceChildren(...rings);
    stripEl.hidden = false;
  }

  // ---- Click Popover --------------------------------------------------------------------

  function renderPopover({ force = false } = {}) {
    const busy =
      ui.refreshing || (Boolean(ui.view?.scanning || ui.view?.polling) && ui.pollTimer !== null);
    const agents = visibleQuotaAgents(ui.view?.agents, enabledNames());
    const key = JSON.stringify({
      busy,
      error: ui.error,
      range: ui.view?.range ?? "7d",
      summary: ui.view?.summary ?? null,
      agents: agents.map((agent) => ({ name: agent.name, quota: agent.quota })),
    });
    if (!force && key === ui.popoverKey) return;
    ui.popoverKey = key;

    const hadFocus = popoverEl.contains(document.activeElement);
    const head = el("header", "quota-popover-head");
    head.append(el("span", "quota-popover-title", "Live Quotas"));
    const refreshBtn = el("button", "button quota-popover-btn", busy ? "Refreshing…" : "Refresh");
    refreshBtn.type = "button";
    refreshBtn.disabled = busy;
    refreshBtn.addEventListener("click", () => {
      fetchUsage({ force: true, manual: true });
    });
    head.append(refreshBtn);

    const list = el("div", "quota-popover-body");
    if (ui.error) {
      const err = el("p", "usage-note is-error", ui.error);
      err.style.padding = "10px 12px";
      list.append(err);
    }
    const nowSecs = Date.now() / 1000;

    for (const agent of agents) {
      const section = el("div", "quota-popover-agent");
      const titleRow = el("div", "quota-popover-agent-head");
      const nameWrap = el("span", "quota-popover-agent-name");
      const logo = agentLogoIcon(agent.name);
      if (logo) nameWrap.append(logo);
      nameWrap.append(agent.name);
      titleRow.append(nameWrap);
      if (agent.quota?.plan) {
        titleRow.append(el("span", "usage-pill plan", agent.quota.plan));
      }
      section.append(titleRow);

      const quota = agent.quota;
      if (!hasQuotaData(quota)) {
        section.append(noQuotaNote(quota));
      } else {
        const rows = el("div", "quota-popover-windows");
        for (const win of quota.windows ?? []) {
          const wRow = el("div", "quota-popover-win");
          const top = el("div", "quota-popover-win-top");
          top.append(el("span", "quota-label", win.label));
          const meta = el("span", "quota-popover-win-meta");
          const reset = formatReset(win.resetsAt, nowSecs);
          if (reset) meta.append(el("span", "quota-reset", reset));
          meta.append(el("span", "quota-pct", formatPercent(win.usedPercent)));
          top.append(meta);
          wRow.append(top, quotaTrack(win.usedPercent));
          rows.append(wRow);
        }
        if (quota.credits) rows.append(creditRow(quota.credits));
        section.append(rows);
        if (quota.status === "error" && quota.message) {
          section.append(noteParagraph(quota.message, true));
        }
      }
      list.append(section);
    }

    const foot = el("footer", "quota-popover-foot");
    const period = rangeLabel(ui.view?.range ?? "7d");
    const sum = ui.view?.summary;
    const sumParts = [];
    if (sum && sum.runs > 0) {
      sumParts.push(`${sum.runs} ${sum.runs === 1 ? "run" : "runs"}`);
      sumParts.push(`${formatTokens(sum.totalTokens)} tok`);
      if (sum.cost) sumParts.push(formatCost(sum.cost.amount, sum.cost.currency));
    }
    const summaryLabel =
      sumParts.length > 0 ? `${period} · ${sumParts.join(" · ")}` : `${period} activity`;
    foot.append(el("span", "quota-popover-summary", summaryLabel));
    const openBtn = el("button", "button quota-popover-btn", "Analytics ⇧⌘U");
    openBtn.type = "button";
    openBtn.addEventListener("click", () => {
      closePopover();
      openUsage?.();
    });
    foot.append(openBtn);

    popoverEl.replaceChildren(head, list, foot);
    if (hadFocus) popoverEl.focus();
    positionPopover();
  }

  function positionPopover() {
    const rect = stripEl.getBoundingClientRect();
    const popRect = popoverEl.getBoundingClientRect();
    const left = Math.max(8, Math.min(rect.right, innerWidth - 8) - popRect.width);
    const top = rect.bottom + 8;
    popoverEl.style.left = `${left}px`;
    popoverEl.style.top = `${top}px`;
  }

  function openPopover() {
    if (stripEl.hidden) return;
    popoverEl.hidden = false;
    stripEl.setAttribute("aria-expanded", "true");
    renderPopover({ force: true });
    popoverEl.focus();
    fetchUsage();
  }

  function closePopover() {
    if (popoverEl.hidden) return;
    popoverEl.hidden = true;
    stripEl.setAttribute("aria-expanded", "false");
  }

  stripEl.addEventListener("click", () => {
    if (popoverEl.hidden) openPopover();
    else closePopover();
  });

  window.addEventListener(
    "keydown",
    (event) => {
      if (popoverEl.hidden || event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      closePopover();
      stripEl.focus();
    },
    true,
  );

  window.addEventListener(
    "mousedown",
    (event) => {
      if (popoverEl.hidden) return;
      if (!popoverEl.contains(event.target) && !stripEl.contains(event.target)) {
        closePopover();
      }
    },
    true,
  );
  window.addEventListener("blur", closePopover);
  let resizeFrame = 0;
  window.addEventListener("resize", () => {
    if (popoverEl.hidden || resizeFrame) return;
    resizeFrame = requestAnimationFrame(() => {
      resizeFrame = 0;
      if (!popoverEl.hidden) positionPopover();
    });
  });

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
      if (!popoverEl.hidden) renderPopover();
    },
    setSettings(settings) {
      ui.settings = settings;
      renderStrip();
      if (!popoverEl.hidden) renderPopover();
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
    closePopover,
    quotaFor,
    inlineBadge,
  };
}
