// The sheets over the timeline: the repositories it follows, what Autopilot did, and what
// happened on GitHub. Each is drawn from the state given and calls back for every change.

import { iconButton, pill } from "./cockpit-parts.js";
import { el } from "./dom.js";
import { actOnSecondClick } from "./second-click.js";
import { uiIcon } from "./ui-icons.js";
import { confirmOf } from "./confirm-keys.js";
import { formatAge } from "./hub.js";
import { fillInlineMarkdown } from "./markdown-view.js";
import { sheetRow } from "./sheet.js";
import { toggleSwitch } from "./settings-controls.js";
import { formatRetry } from "./usage.js";

const dot = (tone) => el("span", `sheet-dot tone-${tone}`);

function repoRow(repo, { count, openRepo, mutate }) {
  const toggle = toggleSwitch(
    `repo-select:${repo.path}`,
    repo.selected,
    () => void mutate({ action: "select", path: repo.path, selected: !repo.selected }),
    { label: `Show ${repo.name} on the timeline`, disabled: !repo.exists },
  );
  const remove = iconButton(
    "trash",
    `Remove ${repo.name} from the Hub and Projects (click twice)`,
    () => {},
    {
      key: `repo-remove:${repo.path}`,
    },
  );
  remove.classList.add("hub-repo-remove");
  actOnSecondClick(remove, {
    ...confirmOf.repoUnfollow(repo.path),
    // Its name is what is read out: the armed one says what the next click does.
    arm: () => {
      remove.classList.add("armed");
      remove.setAttribute(
        "aria-label",
        `Click again to remove ${repo.name} from the Hub and Projects`,
      );
    },
    disarm: () => {
      remove.classList.remove("armed");
      remove.setAttribute(
        "aria-label",
        `Remove ${repo.name} from the Hub and Projects (click twice)`,
      );
    },
    act: () => void mutate({ action: "remove", path: repo.path }),
  });
  const say = repo.error ? "error" : repo.syncing ? "syncing" : repo.selected ? String(count) : "";
  const state = el("span", `sheet-row-say num${repo.error ? " tone-fail" : ""}`, say);
  const branch = repo.branch || (repo.exists ? "detached" : "missing");

  return sheetRow({
    lead: toggle,
    title: repo.name,
    detail: [repo.error, `${repo.path} (${branch})`].filter(Boolean).join("\n"),
    end: [
      state,
      iconButton("code", `Open ${repo.name} in Code`, () => openRepo(repo.path), {
        disabled: !repo.exists,
      }),
      remove,
    ],
    className: "hub-repo-row",
  });
}

// `repos` are the followed repositories and `recent` the projects opened lately, of which
// those not followed yet are offered.
export function fillRepos(sheet, { repos, recent, items, openRepo, mutate, chooseFolder }) {
  const rows = repos.map((repo) =>
    repoRow(repo, {
      count: items.filter((item) => item.repoPath === repo.path).length,
      openRepo: (path) => {
        sheet.close();
        openRepo(path);
      },
      mutate,
    }),
  );
  const followed = new Set(repos.map((repo) => repo.path));
  for (const project of recent.filter((p) => p.exists && !followed.has(p.path)).slice(0, 4)) {
    rows.push(
      sheetRow({
        lead: uiIcon("grid"),
        title: project.name,
        detail: project.path,
        end: [
          iconButton("plus", `Follow ${project.name}`, () =>
            mutate({ action: "add", path: project.path }),
          ),
        ],
        className: "hub-recent-row",
      }),
    );
  }

  sheet.body.replaceChildren(...rows);
  if (rows.length === 0) {
    sheet.body.append(el("p", "sheet-none", "No repositories yet"));
  }

  const add = pill("Add repository", chooseFolder, { main: true, key: "repo-add", icon: "plus" });
  add.classList.add("hub-add-repo");
  sheet.foot.replaceChildren(add);
}

// What the sheet says when Autopilot has done nothing: on with no rule it never will, and with
// one it waits for news, since it leaves alone what was there before.
export function autopilotIdle(ap, rules) {
  if (!ap) return "Reading…";
  if (!ap.enabled || !rules) return "Nothing done yet";

  const ruled =
    rules.autoReviewPrs ||
    rules.autoPlanHighPriorityIssues ||
    rules.autoFixMyFailingCi ||
    rules.autoImplementLabel;

  return ruled
    ? "Nothing done yet. It acts on what is new on GitHub from now on."
    : "No rule is on, so it does nothing. Turn one on under Rules.";
}

// A name the server sent that this page has no words for, as words: `skippedSomethingNew` reads
// "Skipped something new". A newer server may know rules and outcomes this page does not.
function plainWords(name) {
  const words = String(name ?? "")
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .replace(/[_-]+/g, " ")
    .trim()
    .toLowerCase();
  return words.charAt(0).toUpperCase() + words.slice(1);
}

// What each rule is for, in the words of its switch in Settings.
const RULES = {
  reviewPr: "Review pull requests",
  planIssue: "Plan urgent issues",
  fixFailingCi: "Fix my failing checks",
  implementEasyIssue: "Build labelled issues",
};

export function autopilotRule(rule) {
  return Object.hasOwn(RULES, rule) ? RULES[rule] : plainWords(rule);
}

// What came of a rule's match, and its colour: sage for what was started, amber for what
// waits, red for what failed, grey for what was passed over.
const OUTCOMES = {
  launched: ["Started", "work"],
  deferredQuota: ["Waiting for quota", "you"],
  deferredConcurrency: ["Waiting for a free slot", "you"],
  deferredUnknownUser: ["Waiting for your GitHub sign-in", "you"],
  deferredEvaluation: ["Waiting for its evaluation", "you"],
  deferredCiFix: ["Waiting for the fix of its checks", "you"],
  deferredChecks: ["Waiting for its checks", "you"],
  deferredDisk: ["Waiting for disk space", "you"],
  deferredDailyLimit: ["Waiting for the daily limit", "you"],
  // Also an issue that repeats another open one, which that one covers.
  skippedDuplicate: ["Skipped: already covered", "rest"],
  skippedActivePipeline: ["Skipped: already under way", "rest"],
  skippedIgnoredLabel: ["Skipped: label", "rest"],
  skippedNotMyPr: ["Skipped: not your pull request", "rest"],
  skippedNotMyIssue: ["Skipped: not your issue", "rest"],
  skippedForkPr: ["Skipped: from a fork", "rest"],
  skippedNeedsDecision: ["Skipped: needs your decision", "rest"],
  skippedConflictingPr: ["Skipped: has conflicts", "rest"],
  skippedBlocked: ["Skipped: blocked", "rest"],
  droppedPending: ["No longer needed", "rest"],
  openedPullRequest: ["Opened a draft pull request", "work"],
  pushedFix: ["Pushed the fix", "work"],
  skippedPullRequest: ["Left for you to finish", "you"],
  failed: ["Failed", "fail"],
};

// `{ words, tone }` for an entry's outcome. One this page does not know is said by its name,
// in the colour its name suggests.
export function autopilotOutcome(outcome) {
  const known = Object.hasOwn(OUTCOMES, outcome) ? OUTCOMES[outcome] : null;
  if (known) return { words: known[0], tone: known[1] };

  const words = plainWords(outcome) || "Noted";
  const tone = /fail|error/i.test(words)
    ? "fail"
    : /defer|wait|block|queue/i.test(words)
      ? "you"
      : /skip|drop/i.test(words)
        ? "rest"
        : "work";

  return { words, tone };
}

// Whether an entry's reason is drawn as Markdown. The server writes its own reasons with
// `code` in them; a failure's is an error's own words, whose `*` and `_` (a glob, a file's
// name) mean nothing and must show as they are.
export function autopilotReasonIsMarkdown(outcome) {
  return outcome !== "failed";
}

// One thing Autopilot did: the item, then what the rule was for and why it came out so, then
// the outcome and when. The reason is the server's text, drawn as one line of Markdown unless
// it is an error's (`autopilotReasonIsMarkdown`). The row opens its item.
function autopilotRow(sheet, entry, openItem) {
  const { words, tone } = autopilotOutcome(entry.outcome);
  const item = [entry.repoName, entry.number ? `#${entry.number}` : ""].filter(Boolean).join(" ");
  const rule = autopilotRule(entry.rule);
  const title = [item, entry.title].filter(Boolean).join(" · ") || rule || words;
  const row = el("button", "sheet-row hub-ap-entry");
  row.type = "button";
  row.dataset.focusKey = `ap-entry:${entry.id ?? ""}`;
  const text = el("span", "hub-ap-text");
  const name = el("span", "hub-ap-title", title);
  name.title = title;
  const why = el("span", "hub-ap-why");
  why.title = [rule, entry.detail].filter(Boolean).join(" · ");
  if (rule) why.append(el("span", "hub-ap-rule", rule));
  if (rule && entry.detail) why.append(" · ");
  if (entry.detail) {
    why.append(
      autopilotReasonIsMarkdown(entry.outcome)
        ? fillInlineMarkdown(el("span", "hub-ap-detail"), entry.detail, {
            files: false,
            links: false,
          })
        : el("span", "hub-ap-detail", entry.detail),
    );
  }

  text.append(name, why);
  row.append(
    dot(tone),
    text,
    el("span", `sheet-row-say hub-ap-outcome tone-${tone}`, words),
    el("span", "sheet-row-say num", formatAge(entry.timestamp ?? "")),
  );
  row.addEventListener("click", () => {
    sheet.close();
    openItem(entry);
  });

  return row;
}

// What Turn off does to the pipelines Autopilot launched (issue #276, the owner's choice): one
// under way runs on to its end, as the engineer's own does, and Autopilot takes no step of it.
export const AUTOPILOT_OFF_SAYS =
  "Launches nothing more, and takes no further step: a pipeline it launched runs on to its " +
  "end, then its draft pull request or push is left for you to do";

// What turning Autopilot on would take up, said while it is off: the rules are chosen before,
// as its catch-up looks at what is open under the rules on as it is turned on. `rules` is the
// settings' own part, or null before they are read.
export function autopilotTurnOnSays(rules) {
  if (!rules) return null;

  const label = rules.autoImplementLabel?.trim();
  const on = [
    rules.autoReviewPrs && RULES.reviewPr,
    rules.autoPlanHighPriorityIssues && RULES.planIssue,
    rules.autoFixMyFailingCi && RULES.fixFailingCi,
    label && `${RULES.implementEasyIssue} (${label})`,
  ].filter(Boolean);

  return on.length === 0
    ? "No rule is on: turned on, it would do nothing. Choose them under Rules first."
    : `Turned on, it first takes up what is open now under: ${on.join(", ")}. Change them under Rules first.`;
}

// The launches that wait in Autopilot's queue, as `api/autopilot` lists them; an older server
// gives only their count.
function queuedOf(ap) {
  return Array.isArray(ap?.pending) ? ap.pending : [];
}

// How many launches wait in the queue: what the button's corner, its label and the sheet's list
// all count.
export function autopilotWaiting(ap) {
  return Math.max(ap?.pendingCount ?? 0, queuedOf(ap).length);
}

// What the dock's Autopilot button says: its state and, running, the pipelines in hand, or
// what waits in its queue while it is paused or off.
export function autopilotDockLabel(ap) {
  const state = !ap?.enabled ? "off" : ap.paused ? "paused" : "active";
  const waiting = autopilotWaiting(ap);
  if (state === "active") {
    const inHand = (ap?.activeCount ?? 0) + waiting;

    return inHand > 0 ? `Autopilot: ${inHand} in hand` : "Autopilot: active";
  }

  return waiting > 0 ? `Autopilot: ${state} · ${waiting} waiting` : `Autopilot: ${state}`;
}

// What a pause holds back, and for how long: it is saved, so it holds in every window and after
// a restart, until Resume. Off, there is no pause to speak of.
export function autopilotPausedSays(ap) {
  if (!ap?.enabled || !ap.paused) return null;
  return "Paused in every Postil window, and after a restart too, until Resume: nothing new starts. What it started goes on to its end.";
}

// What becomes of the queued launches, said over their list: they start once Autopilot runs
// again, each checked first against its item as it then stands.
export function autopilotQueueSays(ap) {
  const waiting = autopilotWaiting(ap);
  if (!ap || waiting === 0) return null;

  const launches = waiting === 1 ? "1 launch waits" : `${waiting} launches wait`;
  const checked =
    "each checked first against its item as it then stands, and dropped if it no longer applies";
  if (!ap.enabled) {
    return `${launches} for Autopilot to be turned on. Then ${waiting === 1 ? "it starts" : "they start"}, ${checked}.`;
  }

  if (ap.paused) {
    return `${launches} for Resume. Resumed, ${waiting === 1 ? "it starts" : "they start"} within the limits, ${checked}. Turned off, ${waiting === 1 ? "it waits" : "they wait"} until Autopilot is on again.`;
  }

  // Running, what waits is tried again for room, quota, its checks or its evaluation; the
  // history says what each waits for.
  return `${launches} to start, tried again until ${waiting === 1 ? "it can" : "they can"}, ${checked}.`;
}

// Why launches are held for an agent's quota, one line per agent, while Autopilot runs: a
// launch held for a quota that is not known records nothing when Autopilot's catch-up holds it,
// so this is where it is said (#346). `nowSecs` is the clock, for when a check is made again.
export function autopilotQuotaHoldSays(ap, nowSecs = Date.now() / 1000) {
  if (!ap?.enabled || ap.paused) return [];
  const holds = Array.isArray(ap.quotaHolds) ? ap.quotaHolds : [];
  return holds.map((hold) => {
    const why = hold.unknown
      ? `its quota is unknown: ${hold.detail}`
      : `its quota is ${hold.detail}`;
    const again = hold.retryAt ? ` It is ${formatRetry(hold.retryAt, nowSecs)}.` : "";
    return `Launches that need ${hold.agent} are held: ${why.replace(/[.\s]+$/, "")}.${again}`;
  });
}

// Why launches are held for the disk, while Autopilot runs: under the space Postil keeps
// free, each would fail making its worktree, so they wait queued (#368); a catch-up records
// nothing then, so this is where it is said. With none queued, none is said to start.
export function autopilotDiskHoldSays(ap) {
  if (!ap?.enabled || ap.paused || !ap.diskHold?.detail) return null;

  const why = ap.diskHold.detail.replace(/[.\s]+$/, "");
  if (!(ap.pendingCount > 0)) return `Launches are held: ${why}. Ending threads frees some.`;

  return `Launches are held: ${why}. They start once there is room; ending threads frees some.`;
}

// That the daily limit on launches is reached, and when the next may start, while Autopilot runs: a
// catch-up records nothing then. `nowSecs` is the clock.
export function autopilotDailyHoldSays(ap, nowSecs = Date.now() / 1000) {
  if (!ap?.enabled || ap.paused || !ap.dailyHold) return null;

  const { limit, until } = ap.dailyHold;
  const minutes = Math.max(1, Math.ceil((until - nowSecs) / 60));
  const wait = minutes < 60 ? `${minutes} min` : `${Math.ceil(minutes / 60)} h`;

  return `Launches are held: Autopilot is at your daily limit of ${limit}. The next may start in ${wait}.`;
}

// What the catch-up of the rules turned on would launch first in each repository, held for
// the disk, while Autopilot runs: a catch-up queues and records nothing, so this is where it
// is said, for as long as the hold lasts, and that it is tried again (#381). The scheduler
// tries it at each retry of the queue, every 30 seconds (`PENDING_RETRY`).
export function autopilotCatchUpHeldSays(ap) {
  if (!ap?.enabled || ap.paused) return [];
  const held = Array.isArray(ap.catchUpHeld) ? ap.catchUpHeld : [];
  return held.map((launch) => {
    const item = [launch.repoName, launch.number ? `#${launch.number}` : ""]
      .filter(Boolean)
      .join(" ");
    const what = [item, launch.title].filter(Boolean).join(" · ");
    const rule = autopilotRule(launch.rule);
    const by = rule ? ` (${rule})` : "";

    return `Catching up on what was open when Autopilot was turned on waits for disk space, from ${what}${by}. Nothing is queued for it: it is tried again every 30 seconds while Autopilot runs.`;
  });
}

// One launch that waits in the queue: the item, then the rule and why it would launch, then
// what it waits for and since when. The row opens its item.
function queuedRow(sheet, ap, queued, openItem) {
  const item = [queued.repoName, queued.number ? `#${queued.number}` : ""]
    .filter(Boolean)
    .join(" ");
  const rule = autopilotRule(queued.rule);
  const title = [item, queued.title].filter(Boolean).join(" · ") || rule;
  const row = el("button", "sheet-row hub-ap-entry hub-ap-queued");
  row.type = "button";
  row.dataset.focusKey = `ap-queued:${queued.repoPath ?? ""}:${queued.number ?? ""}:${queued.rule ?? ""}`;
  const text = el("span", "hub-ap-text");
  const name = el("span", "hub-ap-title", title);
  name.title = title;
  const why = el("span", "hub-ap-why");
  why.title = [rule, queued.reason].filter(Boolean).join(" · ");
  if (rule) why.append(el("span", "hub-ap-rule", rule));
  if (rule && queued.reason) why.append(" · ");
  if (queued.reason) {
    why.append(
      fillInlineMarkdown(el("span", "hub-ap-detail"), queued.reason, {
        files: false,
        links: false,
      }),
    );
  }

  text.append(name, why);
  const waits = !ap.enabled ? "Waiting: off" : ap.paused ? "Waiting: paused" : "Waiting to start";
  row.append(
    dot("you"),
    text,
    el("span", "sheet-row-say hub-ap-outcome tone-you", waits),
    el("span", "sheet-row-say num", formatAge(queued.queuedAt ?? "")),
  );
  row.addEventListener("click", () => {
    sheet.close();
    openItem(queued);
  });

  return row;
}

// `ap` is `api/autopilot`'s state, or null before it is read; `rules` the settings' own part;
// `openItem` opens the issue or pull request an entry is about.
export function fillAutopilot(sheet, { ap, rules, busy, change, openRules, openItem }) {
  sheet.heading.textContent = !ap
    ? "Autopilot"
    : !ap.enabled
      ? "Autopilot is off"
      : ap.paused
        ? "Autopilot is paused"
        : "Autopilot is on";

  // What turning it on would take up, then what waits in the queue and what becomes of it,
  // over the history of what was done.
  const rows = [];
  const turnOn = ap && !ap.enabled ? autopilotTurnOnSays(rules) : null;
  if (turnOn) rows.push(el("p", "hub-ap-note", turnOn));
  const paused = autopilotPausedSays(ap);
  if (paused) rows.push(el("p", "hub-ap-note hub-ap-paused-note", paused));
  const disk = autopilotDiskHoldSays(ap);
  if (disk) rows.push(el("p", "hub-ap-note hub-ap-disk-note tone-you", disk));
  const daily = autopilotDailyHoldSays(ap);
  if (daily) rows.push(el("p", "hub-ap-note hub-ap-daily-note tone-you", daily));
  for (const held of autopilotCatchUpHeldSays(ap)) {
    rows.push(el("p", "hub-ap-note hub-ap-catch-up-note tone-you", held));
  }

  for (const held of autopilotQuotaHoldSays(ap)) {
    rows.push(el("p", "hub-ap-note hub-ap-quota-note tone-you", held));
  }

  const queue = autopilotQueueSays(ap);
  if (queue) {
    rows.push(el("p", "hub-ap-note hub-ap-queue-note", queue));
    rows.push(...queuedOf(ap).map((queued) => queuedRow(sheet, ap, queued, openItem)));
  }

  const entries = (ap?.entries ?? [])
    .slice(0, 12)
    .map((entry) => autopilotRow(sheet, entry, openItem));
  rows.push(...entries);
  if (entries.length === 0 && !queue) {
    rows.push(el("p", "sheet-none", autopilotIdle(ap, rules)));
  }

  sheet.body.replaceChildren(...rows);
  const actions = [pill("Rules", openRules, { key: "ap-rules", icon: "sliders" })];
  if (ap?.enabled) {
    const off = pill("Turn off", () => change({ enabled: false, paused: false }), {
      key: "ap-off",
      disabled: busy,
    });
    off.title = AUTOPILOT_OFF_SAYS;
    actions.push(
      off,
      pill(ap.paused ? "Resume" : "Pause", () => change({ paused: !ap.paused }), {
        main: true,
        key: "ap-pause",
        disabled: busy,
      }),
    );
  } else if (ap) {
    actions.push(
      pill("Turn on", () => change({ enabled: true, paused: false }), {
        main: true,
        key: "ap-on",
        disabled: busy,
      }),
    );
  }

  sheet.foot.replaceChildren(...actions);
}

// Events the engineer must act on: drawn red. An agent that waits for their answer, whose
// stage was stopped as nobody answered it, or that ran a merge, a push, a GitHub write or a
// destructive command without asking Postil, is one (src/hub/events.rs).
const ALERTS = new Set([
  "prCiFailed",
  "prConflicting",
  "prChangesRequested",
  "agentWaits",
  "agentStopped",
  "agentUnasked",
]);

// Whether Activity's `event` says something the engineer must act on: its words are drawn
// red. That follows the entry, never its item: "Issue updated" of a P0 item is no alarm (#364).
export function eventIsAlert(event) {
  return ALERTS.has(event.eventKind);
}

// The tone of the dot of Activity's `event`: read, at rest; an alert, failed; else at work.
// It follows the entry alone: a P0 item does not colour its entries' dots (owner, #364).
export function eventDotTone(event) {
  if (event.read) return "rest";

  return eventIsAlert(event) ? "fail" : "work";
}

export function fillEvents(sheet, { events, openEvent, markAllRead }) {
  const unread = events.filter((event) => !event.read);
  const shown = (unread.length > 0 ? unread : events).slice(0, 20);
  const rows = shown.map((event) => {
    const row = el("button", `sheet-row hub-event-row${event.read ? " is-read" : ""}`);
    row.type = "button";
    const alert = eventIsAlert(event);
    const title = `${event.repoName} #${event.number} · ${event.title}`;

    // The item in three parts (#362): the title is cut first, then the repository's name,
    // and never the item's number, which tells rows of one repository apart.
    const text = el("span", "sheet-row-text hub-event-item");
    text.append(
      el("span", "hub-event-repo", event.repoName),
      el("span", "hub-event-number", ` #${event.number}`),
      el("span", "hub-event-title", ` · ${event.title}`),
    );
    text.title = title;

    // A summary may quote an agent's command at length (#339): it is cut inside the row, so
    // the item and the age stay in sight, and given whole on hover.
    const say = el(
      "span",
      `sheet-row-say hub-event-say${alert ? " tone-fail" : ""}`,
      event.summary,
    );
    say.title = event.summary;
    row.append(
      dot(eventDotTone(event)),
      text,
      say,
      el("span", "sheet-row-say num", formatAge(event.timestamp ?? event.createdAt)),
    );
    row.addEventListener("click", () => {
      sheet.close();
      openEvent(event);
    });

    return row;
  });
  if (rows.length === 0) rows.push(el("p", "sheet-none", "Nothing new"));
  sheet.body.replaceChildren(...rows);
  const read = pill("Mark all read", markAllRead, {
    key: "ev-mark-all",
    disabled: unread.length === 0,
    icon: "check",
  });
  sheet.foot.replaceChildren(read);
}
