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
  autopilotQuotaHoldSays,
  autopilotReasonIsMarkdown,
  autopilotRule,
  autopilotState,
  autopilotTurnOnSays,
  queuedOf,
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

const QUEUED_WAITS = { off: "Waiting: off", paused: "Waiting: paused", on: "Waiting to start" };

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

// One launch that waits in the queue, with why it would launch and since when it waits.
function queuedRow(sheet, state, queued, openItem) {
  const row = itemRow(
    { sheet, entry: queued, openItem },
    {
      key: `ap-queued:${queued.repoPath ?? ""}:${queued.number ?? ""}:${queued.rule ?? ""}`,
      reason: queued.reason,
      words: QUEUED_WAITS[state],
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

// The switches of the state `ap` is in, none before it is read.
function switches({ ap, busy, change }) {
  if (!ap) return [];

  if (!ap.enabled) {
    const on = { main: true, key: "ap-on", disabled: busy };

    return [pill("Turn on", () => change({ enabled: true, paused: false }), on)];
  }

  const off = pill("Turn off", () => change({ enabled: false, paused: false }), {
    key: "ap-off",
    disabled: busy,
  });
  off.title = AUTOPILOT_OFF_SAYS;

  return [
    off,
    pill(ap.paused ? "Resume" : "Pause", () => change({ paused: !ap.paused }), {
      main: true,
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
  const queue = autopilotQueueSays(ap);
  if (queue) {
    rows.push(
      el("p", "hub-ap-note hub-ap-queue-note", queue),
      ...queuedOf(ap).map((queued) => queuedRow(sheet, state, queued, openItem)),
    );
  }

  const entries = (ap?.entries ?? []).slice(0, MAX_ENTRIES);
  rows.push(...entries.map((entry) => doneRow(sheet, entry, openItem)));
  if (entries.length === 0 && !queue) {
    rows.push(el("p", "sheet-none", autopilotIdle(ap, rules)));
  }

  sheet.body.replaceChildren(...rows);
  sheet.foot.replaceChildren(
    pill("Rules", openRules, { key: "ap-rules", icon: "sliders" }),
    ...switches({ ap, busy, change }),
  );
}
