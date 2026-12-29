// The Autopilot sheet over the timeline: what holds it back, what waits in its queue, what it did
// last, and its switches. What each line says is autopilot-says.js.

import {
  AUTOPILOT_OFF_SAYS,
  autopilotCatchUpHeldSays,
  autopilotDailyHoldSays,
  autopilotDiskHoldSays,
  autopilotIdle,
  autopilotItemTitle,
  autopilotOutcome,
  autopilotPausedSays,
  autopilotQueueSays,
  autopilotQueuedSays,
  autopilotQuotaHoldSays,
  autopilotReasonIsMarkdown,
  autopilotRows,
  autopilotRule,
  autopilotState,
  autopilotTurnOnSays,
  rulesOn,
} from "./autopilot-says.js";
import { pill } from "./cockpit-parts.js";
import { el, plainButton } from "./dom.js";
import { formatAge } from "./hub.js";
import { fillInlineMarkdown } from "./markdown-view.js";
import { sheetDot } from "./sheet.js";

const MAX_ENTRIES = 12;

const HEADINGS = {
  off: "Autopilot is off",
  paused: "Autopilot is paused",
  on: "Autopilot is on",
};

// A row about the item of `entry`, which it opens: the item, then what the rule is for and
// `reason`, then `words` in the colour `tone`, and the time `at`. The reason is the server's text,
// drawn as one line of Markdown unless `plain`.
function itemRow({ sheet, entry, openItem }, { key, reason, plain = false, words, tone, at }) {
  const rule = autopilotRule(entry.rule);
  const title = autopilotItemTitle(entry) || rule || words;
  const name = el("span", "hub-ap-title", title);
  name.title = title;

  const why = el("span", "hub-ap-why");
  why.title = [rule, reason].filter(Boolean).join(" · ");
  if (rule) why.append(el("span", "hub-ap-rule", rule));
  if (rule && reason) why.append(" · ");
  if (reason) {
    const detail = el("span", "hub-ap-detail", plain ? reason : undefined);
    if (!plain) fillInlineMarkdown(detail, reason, { files: false, links: false });
    why.append(detail);
  }

  const text = el("span", "hub-ap-text");
  text.append(name, why);
  const row = plainButton("sheet-row hub-ap-entry");
  row.dataset.focusKey = key;
  row.append(
    sheetDot(tone),
    text,
    el("span", `sheet-row-say hub-ap-outcome tone-${tone}`, words),
    el("span", "sheet-row-say num", formatAge(at ?? "")),
  );
  row.addEventListener("click", () => {
    sheet.close();
    openItem(entry);
  });

  return row;
}

// One thing Autopilot did, with what came of it.
function doneRow(sheet, entry, openItem) {
  return itemRow(
    { sheet, entry, openItem },
    {
      key: `ap-entry:${entry.id ?? ""}`,
      reason: entry.detail,
      plain: !autopilotReasonIsMarkdown(entry.outcome),
      ...autopilotOutcome(entry.outcome),
      at: entry.timestamp,
    },
  );
}

// One launch that waits in the queue, with what it waits for and since when.
function queuedRow(sheet, state, queued, openItem) {
  const row = itemRow(
    { sheet, entry: queued, openItem },
    {
      key: `ap-queued:${queued.repoPath ?? ""}:${queued.number ?? ""}:${queued.rule ?? ""}`,
      ...autopilotQueuedSays(state, queued),
      tone: "you",
      at: queued.queuedAt,
    },
  );
  row.classList.add("hub-ap-queued");

  return row;
}

// What turning it on would take up, or what a pause or a limit holds back: a paragraph each.
function notes(ap, rules) {
  const off = ap && !ap.enabled;

  return [
    ["", off ? autopilotTurnOnSays(rules) : null],
    ["hub-ap-paused-note", autopilotPausedSays(ap)],
    ["hub-ap-disk-note tone-you", autopilotDiskHoldSays(ap)],
    ["hub-ap-daily-note tone-you", autopilotDailyHoldSays(ap)],
    ...autopilotCatchUpHeldSays(ap).map((held) => ["hub-ap-catch-up-note tone-you", held]),
    ...autopilotQuotaHoldSays(ap).map((held) => ["hub-ap-quota-note tone-you", held]),
  ]
    .filter(([, says]) => says)
    .map(([className, says]) => el("p", `hub-ap-note ${className}`.trim(), says));
}

// The sheet's buttons in the state `ap` is in, the one to press next last: only Rules before it
// is read, and Rules after Turn on while no rule is on, as turned on it would do nothing.
function buttons({ ap, rules, busy, change, openRules }) {
  const isRuleless = Boolean(ap && !ap.enabled && rules && rulesOn(rules).length === 0);
  const look = isRuleless ? { main: true, tone: "auto" } : {};
  const toRules = pill("Rules", openRules, { ...look, key: "ap-rules", icon: "sliders" });
  if (!ap) return [toRules];

  if (!ap.enabled) {
    const lead = isRuleless ? {} : { main: true, tone: "auto" };
    const on = { ...lead, key: "ap-on", disabled: busy };
    const turnOn = pill("Turn on", () => change({ enabled: true, paused: false }), on);

    return isRuleless ? [turnOn, toRules] : [toRules, turnOn];
  }

  const off = pill("Turn off", () => change({ enabled: false, paused: false }), {
    key: "ap-off",
    disabled: busy,
  });
  off.title = AUTOPILOT_OFF_SAYS;

  return [
    toRules,
    off,
    pill(ap.paused ? "Resume" : "Pause", () => change({ paused: !ap.paused }), {
      main: true,
      tone: "auto",
      key: "ap-pause",
      disabled: busy,
    }),
  ];
}

// `ap` is `api/autopilot`'s state, or null before it is read; `rules` the settings' own part;
// `openItem` opens the issue or pull request an entry is about.
export function fillAutopilot(sheet, { ap, rules, busy, change, openRules, openItem }) {
  const state = autopilotState(ap);
  sheet.heading.textContent = ap ? HEADINGS[state] : "Autopilot";

  // What waits in the queue and what becomes of it, over the history of what was done.
  const rows = notes(ap, rules);
  const { queued, done } = autopilotRows(ap);
  const queue = autopilotQueueSays(ap);
  if (queue) {
    rows.push(
      el("p", "hub-ap-note hub-ap-queue-note", queue),
      ...queued.map((launch) => queuedRow(sheet, state, launch, openItem)),
    );
  }

  const entries = done.slice(0, MAX_ENTRIES);
  rows.push(...entries.map((entry) => doneRow(sheet, entry, openItem)));
  if (entries.length === 0 && !queue) {
    rows.push(el("p", "sheet-none", autopilotIdle(ap, rules)));
  }

  sheet.body.replaceChildren(...rows);
  sheet.foot.replaceChildren(...buttons({ ap, rules, busy, change, openRules }));
}
