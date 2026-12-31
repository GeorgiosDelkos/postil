// The Usage sheet: an agent each in a ring of what is left of its quota, and under them what
// Postil's runs used (`api/usage`). A click on an agent shows its quota windows and its models.
//
// Polls while the agent scan or any live provider quota probe is in flight, and redraws only
// when the reply changes so focus and scroll position stay put.

import { iconButton } from "./cockpit-parts.js";
import { asCloseButton, countText, el, errorText } from "./dom.js";
import { controlButton, rowCard, segmented, settingRow } from "./settings-controls.js";
import { fetchSettingsJson as request } from "./settings-requests.js";
import { sameJson } from "./settings.js";
import { agentLogoIcon } from "./ui-icons.js";
import { isReading, usagePoll } from "./usage-poll.js";
import { ringSvg, ringTone } from "./usage-ring.js";
import {
  formatCost,
  formatCredits,
  formatDuration,
  formatPercent,
  formatReset,
  formatTokens,
  hasQuotaData,
  lastReadText,
  mergeUsageView,
  needsAction,
  quotaRetryWait,
  quotaTone,
  summaryItems,
  tightestQuotaText,
  tightestQuotaWindow,
  tokenBreakdownTitle,
  usageUrl,
} from "./usage.js";

const RANGES = [
  ["24h", "24h"],
  ["7d", "7d"],
  ["30d", "30d"],
  ["all", "All"],
];

const SUMMARY_ICONS = {
  tokens: ["layers", "Tokens"],
  reported: ["scale", "Cost"],
  active: ["clock", "Time"],
};

// A quota's message as a paragraph, its `code` spans drawn as code, in the colour of `tone`.
function noteParagraph(text, tone = null) {
  const node = el("p", `usage-note${tone ? ` tone-${tone}` : ""}`);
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
function noQuotaNote(quota) {
  if (needsAction(quota) && quota.message) return noteParagraph(quota.message, "you");
  if (!quota || quota.status === "loading") return el("p", "usage-note", "Checking live quota…");

  const tone = quota.status === "error" ? "fail" : null;

  return noteParagraph(quota.message ?? "Live quota unavailable", tone);
}

// A quota window's bar, filled to its used share and coloured by its tone.
function quotaTrack(usedPercent) {
  const track = el("div", "quota-track");
  const fill = el("div", `quota-fill tone-${quotaTone(usedPercent)}`);
  fill.style.width = `${Math.max(0, Math.min(100, usedPercent))}%`;
  track.append(fill);

  return track;
}

export function usageDialog(dialogEl, { openSettings, onView }) {
  const ui = {
    scope: "project",
    range: "7d",
    view: null,
    error: null,
    refreshing: false,
    // The agent whose windows and models show under the rings, or null.
    open: null,
    // Monotonic request number so replies to an older filter never overwrite a newer one.
    asked: 0,
  };
  const poll = usagePoll({
    read: () => void read(),
    isWanted: () => dialogEl.open,
    lastView: () => ui.view,
  });

  let retryTimer = null;

  const isWaiting = (agent) => agent.enabled === true && needsAction(agent.quota);

  // Asks again when a check is due that failed or waits for the engineer, who may have signed in
  // with the sheet open: it would say what to do until it is opened again.
  function askAgainAtRetry() {
    clearTimeout(retryTimer);
    if (!dialogEl.open) return;

    const agents = ui.view.agents ?? [];
    const enabled = agents.filter((agent) => agent.enabled).map(({ name }) => name);
    const wait = quotaRetryWait(agents, enabled);
    if (wait !== null) retryTimer = setTimeout(() => void read(), wait);
  }

  function show(view) {
    const merged = mergeUsageView(ui.view, view);
    const unchanged = !ui.refreshing && ui.error === null && sameJson(merged, ui.view);
    ui.view = merged;
    ui.scope = merged.scope;
    ui.range = merged.range;
    ui.error = null;
    ui.refreshing = false;
    onView(merged);
    poll.follow(merged, dialogEl.open);
    askAgainAtRetry();
    if (!unchanged) render();
  }

  function fail(error) {
    ui.error = errorText(error);
    ui.refreshing = false;
    // The scope and range chosen were not read: the toggles go back to those of the numbers
    // shown.
    if (ui.view) {
      ui.scope = ui.view.scope;
      ui.range = ui.view.range;
    }

    render();
  }

  // Reads the view for the scope and range chosen. A reply, or a failure, to a request a newer
  // one replaced is dropped: the range switched from 7d to 30d shows 30d, whichever answers
  // last.
  async function read(route = "api/usage", init = undefined) {
    ui.asked += 1;
    const token = ui.asked;
    try {
      const view = await request(usageUrl(route, ui.scope, ui.range), init);
      if (token === ui.asked) show(view);
    } catch (error) {
      if (token === ui.asked) fail(error);
    }
  }

  // Chooses `value` for `filter`, "scope" or "range".
  function choose(filter, value) {
    if (value === ui[filter]) return;

    ui[filter] = value;
    render();
    void read();
  }

  const isBusy = () => ui.refreshing || isReading(ui.view);

  // Has the server ask the providers again.
  function refresh() {
    if (isBusy()) return;

    ui.refreshing = true;
    ui.error = null;
    render();
    void read("api/usage/refresh", { method: "POST" });
  }

  // ---- Drawing --------------------------------------------------------------------------

  function render() {
    const active = document.activeElement;
    const focused = dialogEl.contains(active) ? active.dataset.key : undefined;
    const scrolled = dialogEl.querySelector(".settings-body")?.scrollTop ?? 0;
    dialogEl.replaceChildren(panel());
    const body = dialogEl.querySelector(".settings-body");
    if (body) body.scrollTop = scrolled;
    if (!focused) return;

    const target = dialogEl.querySelector(`[data-key="${CSS.escape(focused)}"]`);
    if (target && !target.disabled) target.focus();
    else dialogEl.focus();
  }

  function panel() {
    const node = el("div", "settings-panel");
    node.append(header(), body(), footer());

    return node;
  }

  function header() {
    const node = el("header", "settings-header");
    const title = el("h2", "settings-title", "Usage");
    title.id = "usage-title";
    const hasProject = ui.view ? ui.view.hasProject : true;
    const scopes = [
      ["project", "This project", !hasProject],
      ["all", "All projects", false],
    ];
    const close = asCloseButton(
      controlButton("", "usage-close", () => dialogEl.close(), "icon-button"),
    );
    const scope = segmented("scope", scopes, ui.scope, (chosen) => choose("scope", chosen), {
      label: "Project scope",
    });
    node.append(title, scope, close);

    return node;
  }

  function body() {
    const node = el("div", "settings-body");
    if (!ui.view || ui.view.scanning || ui.view.agents === null) {
      node.append(el("p", "sheet-none scanning", "Looking for installed agents…"));

      return node;
    }

    if (ui.view.agents.length === 0) {
      node.append(
        el("p", "sheet-none", "No agent yet."),
        controlButton("Open Settings", "usage-open-settings", openSettings),
      );

      return node;
    }

    const many = ui.view.agents.length > 3;
    const cards = el("div", `tiles usage-tiles${many ? " is-many" : ""}`);
    for (const agent of ui.view.agents) cards.append(agentCard(agent));
    node.append(cards);
    const open = ui.view.agents.find((agent) => agent.name === ui.open);
    if (open) node.append(quotaRows(open.quota), modelRows(open.activity));
    else node.append(summaryRows(ui.view.summary));

    return node;
  }

  function summaryRows(summary) {
    const rows = summaryItems(summary).map(({ label, value }) => {
      const [icon, name] = SUMMARY_ICONS[label] ?? ["play", "Runs"];
      return settingRow(name, null, el("span", "row-value num", value), { icon });
    });
    const card = rowCard(...rows);
    card.classList.add("usage-summary");

    return card;
  }

  // An agent as a tile: its logo in the ring of its fullest window, and what is left of it.
  function agentCard(agent) {
    const waits = isWaiting(agent);
    const win = waits ? null : tightestQuotaWindow(agent.quota);
    const card = controlButton(
      "",
      `usage-agent-${agent.name}`,
      () => {
        ui.open = ui.open === agent.name ? null : agent.name;
        render();
        // With many agents what was asked for may be under the fold.
        dialogEl.querySelector(".usage-tiles")?.nextElementSibling?.scrollIntoView({
          block: "nearest",
        });
      },
      `tile usage-card tone-${waits ? "you" : win ? ringTone(win.tone) : "rest"}`,
    );
    card.setAttribute("aria-expanded", String(ui.open === agent.name));
    const gauge = el("span", "gauge");
    if (win || waits) gauge.append(ringSvg(waits ? 100 : 100 - win.usedPercent));
    gauge.append(agentLogoIcon(agent.name) ?? el("span", "gauge-letter", agent.name[0]));
    const text = el("span", "gauge-text");
    const left = win
      ? `${formatPercent(100 - win.usedPercent)} left`
      : waits
        ? "Action needed"
        : tightestQuotaText(agent.quota);
    const asOf = win ? lastReadText(agent.quota) : "";
    const name = [agent.name, asOf].filter(Boolean).join(" · ");
    text.append(el("strong", "", left || "—"), el("span", "tile-name", name));
    card.title = [agent.quota?.plan, win?.fullLabel, asOf, agent.found ? null : "Not installed"]
      .filter(Boolean)
      .join("\n");
    card.append(gauge, text);

    return card;
  }

  function quotaRows(quota) {
    if (!hasQuotaData(quota)) {
      const note = noQuotaNote(quota);
      note.classList.add("sheet-note");

      return note;
    }

    const nowSecs = Date.now() / 1000;
    const rows = (quota.windows ?? []).map((win) => {
      const end = el("span", "quota-end");
      end.append(quotaTrack(win.usedPercent), el("span", "num", formatPercent(win.usedPercent)));
      return settingRow(win.label, formatReset(win.resetsAt, nowSecs) || win.detail, end, {
        icon: "clock",
      });
    });
    if (quota.credits) {
      const value = el("span", "row-value num", formatCredits(quota.credits));
      rows.push(settingRow(quota.credits.label, null, value, { icon: "scale" }));
    }

    const shown = document.createDocumentFragment();
    shown.append(rowCard(...rows));
    if ((quota.status === "error" || needsAction(quota)) && quota.message) {
      const note = noteParagraph(quota.message, needsAction(quota) ? "you" : "fail");
      note.classList.add("sheet-note");
      shown.append(note);
    }

    return shown;
  }

  function modelRows(activity) {
    if (!activity || activity.runs === 0) return el("p", "sheet-note", "No runs in this time.");

    const rows = (activity.models ?? []).map((model) => {
      const value = [
        countText(model.runs, "run"),
        formatTokens(model.totalTokens),
        formatCost(model.cost?.amount, model.cost?.currency),
      ].join(" · ");
      const detail = [formatDuration(model.durationSecs), tokenBreakdownTitle(model)];
      const end = el("span", "row-value num", value);

      return settingRow(model.model, detail.filter(Boolean).join("\n"), end, { icon: "layers" });
    });

    return rowCard(...rows);
  }

  function footer() {
    const node = el("footer", "settings-footer");
    const range = segmented("range", RANGES, ui.range, (chosen) => choose("range", chosen), {
      label: "Time range",
    });
    const statusText = ui.error ?? updatedLabel(ui.view?.agents);
    const status = el("span", `settings-status${ui.error ? " failed" : ""}`, statusText);
    status.setAttribute("role", "status");
    const busy = isBusy();
    const button = iconButton("refresh", busy ? "Refreshing…" : "Refresh", refresh, {
      disabled: busy,
    });
    button.dataset.key = "usage-refresh";
    button.classList.toggle("is-busy", busy);
    node.append(range, status, button);

    return node;
  }

  function updatedLabel(agents) {
    if (ui.refreshing || ui.view?.polling) return "Checking quotas…";
    const latest = Math.max(0, ...(agents ?? []).map((agent) => agent.quota?.fetchedAt ?? 0));
    if (!latest) return "";

    const date = new Date(latest * 1000);
    const hh = String(date.getHours()).padStart(2, "0");
    const mm = String(date.getMinutes()).padStart(2, "0");

    return `Updated ${hh}:${mm}`;
  }

  dialogEl.addEventListener("close", () => {
    poll.stop();
    clearTimeout(retryTimer);
  });
  dialogEl.addEventListener("mousedown", (event) => {
    if (event.target === dialogEl) dialogEl.close();
  });

  return {
    // Opens the sheet, at `agent` when one is named.
    async open(agent = null) {
      if (dialogEl.open) return;

      ui.error = null;
      ui.open = agent;

      // Each opening polls afresh: a probe that ran past the cap before does not keep this
      // one from following it.
      poll.restart();
      render();
      dialogEl.showModal();
      dialogEl.focus();
      await read();
    },
  };
}
