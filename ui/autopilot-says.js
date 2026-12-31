// What the page says of Autopilot, as rules of its state (`ap`, `api/autopilot`'s reply, or null
// before it is read): whether it runs, what holds its launches back, what waits, and what came of
// what it did. The sheet that shows them is autopilot-sheet.js.

import { formatRetry } from "./usage.js";

// "off", "paused" or "on".
export function autopilotState(ap) {
  if (!ap?.enabled) return "off";

  return ap.paused ? "paused" : "on";
}

// The issue or pull request `entry` is about: its repository, number and title, as far as known.
export function autopilotItemTitle({ repoName, number, title }) {
  const item = [repoName, number ? `#${number}` : ""].filter(Boolean).join(" ");
  return [item, title].filter(Boolean).join(" · ");
}

const withoutStop = (text) => text.replace(/[.\s]+$/, "");

// What the sheet says when Autopilot has done nothing: on with no rule it never will, and with
// one it waits for news, since it leaves alone what was there before.
export function autopilotIdle(ap, rules) {
  if (!ap) return "Reading…";
  if (!ap.enabled || !rules) return "Nothing done yet";

  return rulesOn(rules).length > 0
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

// The rules of `rules`, the settings' own part, that are on, in the words of `RULES`.
export function rulesOn(rules) {
  const label = rules.autoImplementLabel?.trim();

  return [
    rules.autoReviewPrs && RULES.reviewPr,
    rules.autoPlanHighPriorityIssues && RULES.planIssue,
    rules.autoFixMyFailingCi && RULES.fixFailingCi,
    label && `${RULES.implementEasyIssue} (${label})`,
  ].filter(Boolean);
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

// What came of a rule's match, and its colour: sage for what was started, steel for what waits
// by itself, orange for what waits for the engineer or is left to them, red for what failed,
// grey for what was passed over.
const OUTCOMES = {
  launched: ["Started", "work"],
  deferredQuota: ["Waiting for quota", "info"],
  deferredConcurrency: ["Waiting for a free slot", "info"],
  deferredPlanGate: ["Waiting for your approval", "you"],
  deferredUnknownUser: ["Waiting for your GitHub sign-in", "you"],
  deferredEvaluation: ["Waiting for its evaluation", "info"],
  deferredCiFix: ["Waiting for the fix of its checks", "info"],
  deferredChecks: ["Waiting for its checks", "info"],
  deferredDisk: ["Waiting for disk space", "you"],
  deferredDailyLimit: ["Waiting for the daily limit", "info"],
  deferredFirstCommit: ["Waiting for a first commit", "you"],
  // Also an issue that repeats another open one, which that one covers.
  skippedDuplicate: ["Skipped: already covered", "rest"],
  skippedOutOfTries: ["Left for you to fix", "you"],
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
  askedFirst: ["Stopped to ask you", "you"],
  failed: ["Failed", "fail"],
};

// The colour a name this page has no words for suggests, the first that fits.
const OUTCOME_TONES = [
  [/fail|error/i, "fail"],
  [/block/i, "you"],
  [/defer|wait|queue/i, "info"],
  [/skip|drop/i, "rest"],
];

// `{ words, tone }` for an entry's outcome. One this page does not know is said by its name,
// in the colour its name suggests.
export function autopilotOutcome(outcome) {
  const known = Object.hasOwn(OUTCOMES, outcome) ? OUTCOMES[outcome] : null;
  if (known) return { words: known[0], tone: known[1] };

  const words = plainWords(outcome) || "Noted";
  const suggested = OUTCOME_TONES.find(([pattern]) => pattern.test(words));

  return { words, tone: suggested ? suggested[1] : "work" };
}

// Whether an entry's reason is drawn as Markdown. The server writes its own reasons with
// `code` in them; a failure's is an error's own words, whose `*` and `_` (a glob, a file's
// name) mean nothing and must show as they are.
export function autopilotReasonIsMarkdown(outcome) {
  return outcome !== "failed";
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

  const on = rulesOn(rules);

  return on.length === 0
    ? "No rule is on: turned on, it would do nothing. Choose them under Rules first."
    : `Turned on, it first takes up what is open now under: ${on.join(", ")}. Change them under Rules first.`;
}

// The launches that wait in Autopilot's queue, as `api/autopilot` lists them; an older server
// gives only their count.
export function queuedOf(ap) {
  return Array.isArray(ap?.pending) ? ap.pending : [];
}

const waits = ({ outcome }) => (outcome ?? "").startsWith("deferred");

const sameItem = (a, b) => a.repoPath === b.repoPath && a.kind === b.kind && a.number === b.number;

// What the sheet lists: `queued`, the launches that wait, each with `wait`, the newest entry of
// the history that says what for, if any; and `done`, the history without what is no news any
// more. That is a wait or a dropped launch its item has gone on from, a wait its queued launch
// says, and the start of a pipeline whose end is said.
export function autopilotRows(ap) {
  const entries = ap?.entries ?? [];
  const pending = queuedOf(ap);
  const queued = pending.map((launch) => {
    const last = entries.find((entry) => sameItem(entry, launch) && entry.rule === launch.rule);
    return { ...launch, wait: last && waits(last) ? last : null };
  });

  const isNews = (entry, at) => {
    const newer = entries.slice(0, at);
    if (waits(entry)) return ![...newer, ...pending].some((other) => sameItem(other, entry));

    if (entry.outcome === "droppedPending") {
      // The two rules for an issue stand in for each other; a pull request's review and its fix
      // are different work, so one of them lost is said whatever the other did.
      const instead = (other) =>
        sameItem(other, entry) && (other.rule === entry.rule || entry.kind === "issue");
      const taken = (other) => other.outcome === "launched" && other.revision === entry.revision;

      return !(
        [...newer, ...pending].some(instead) ||
        entries.some((other) => instead(other) && taken(other))
      );
    }

    // Each commit that fails after the last try is recorded: the newest says it for them all.
    if (entry.outcome === "skippedOutOfTries") {
      return !newer.some((other) => other.outcome === entry.outcome && sameItem(other, entry));
    }

    const ended = ({ repoPath, pipelineId }) =>
      repoPath === entry.repoPath && pipelineId === entry.pipelineId;

    return entry.outcome !== "launched" || !entry.pipelineId || !newer.some(ended);
  };

  return { queued, done: entries.filter(isNews) };
}

// What a queued launch's row says, and its colour: what it waits for, or, paused or off, why it
// would launch, which is then for the engineer to turn on.
export function autopilotQueuedSays(state, { reason, wait }) {
  if (state === "off") return { words: "Waiting: off", reason, tone: "you" };

  if (state === "paused") return { words: "Waiting: paused", reason, tone: "you" };

  if (!wait) return { words: "Waiting to start", reason, tone: "info" };

  return {
    ...autopilotOutcome(wait.outcome),
    reason: (wait.detail ?? "").replace(/^Deferred: /, "") || reason,
  };
}

// How many launches wait in the queue: what the button's corner, its label and the sheet's list
// all count.
export function autopilotWaiting(ap) {
  return Math.max(ap?.pendingCount ?? 0, queuedOf(ap).length);
}

// The colour of that count: orange once a launch waits for the engineer, else steel.
export function autopilotWaitingTone(ap) {
  const state = autopilotState(ap);
  const isYours = (launch) => autopilotQueuedSays(state, launch).tone === "you";

  return state !== "on" || autopilotRows(ap).queued.some(isYours) ? "you" : "info";
}

// What the dock's Autopilot button says: its state and, running, the pipelines in hand, or
// what waits in its queue while it is paused or off.
export function autopilotDockLabel(ap) {
  const state = autopilotState(ap);
  const waiting = autopilotWaiting(ap);
  if (state === "on") {
    const inHand = (ap?.activeCount ?? 0) + waiting;

    return inHand > 0 ? `Autopilot: ${inHand} in hand` : "Autopilot: active";
  }

  return waiting > 0 ? `Autopilot: ${state} · ${waiting} waiting` : `Autopilot: ${state}`;
}

// What a pause holds back, and for how long: it is saved, so it holds in every window and after
// a restart, until Resume. Off, there is no pause to speak of.
export function autopilotPausedSays(ap) {
  if (autopilotState(ap) !== "paused") return null;
  return "Paused in every Postil window, and after a restart too, until Resume: nothing new starts. What it started goes on to its end.";
}

// What becomes of the queued launches, said over their list: they start once Autopilot runs
// again, each checked first against its item as it then stands.
export function autopilotQueueSays(ap) {
  const waiting = autopilotWaiting(ap);
  if (!ap || waiting === 0) return null;

  const one = waiting === 1;
  const launches = one ? "1 launch waits" : `${waiting} launches wait`;
  const start = one ? "it starts" : "they start";
  const checked =
    "each checked first against its item as it then stands, and dropped if it no longer applies";
  if (!ap.enabled) {
    return `${launches} for Autopilot to be turned on. Then ${start}, ${checked}.`;
  }

  if (ap.paused) {
    return `${launches} for Resume. Resumed, ${start} within the limits, ${checked}. Turned off, ${one ? "it waits" : "they wait"} until Autopilot is on again.`;
  }

  // Running, what waits is tried again for room, quota, its checks or its evaluation; each
  // launch's own row says which (`autopilotQueuedSays`).
  return `${launches} to start, tried again until ${one ? "it can" : "they can"}, ${checked}.`;
}

// Why launches are held for an agent's quota, one line per agent, while Autopilot runs: a
// launch held for a quota that is not known records nothing when Autopilot's catch-up holds it,
// so this is where it is said (#346). `nowSecs` is the clock, for when a check is made again.
export function autopilotQuotaHoldSays(ap, nowSecs = Date.now() / 1000) {
  if (autopilotState(ap) !== "on") return [];
  const holds = Array.isArray(ap.quotaHolds) ? ap.quotaHolds : [];
  return holds.map((hold) => {
    const why = hold.unknown
      ? `its quota is unknown: ${hold.detail}`
      : `its quota is ${hold.detail}`;
    const again = hold.retryAt ? ` It is ${formatRetry(hold.retryAt, nowSecs)}.` : "";
    return `Launches that need ${hold.agent} are held: ${withoutStop(why)}.${again}`;
  });
}

// Why launches are held for the disk, while Autopilot runs: under the space Postil keeps
// free, each would fail making its worktree, so they wait queued (#368); a catch-up records
// nothing then, so this is where it is said. With none queued, none is said to start.
export function autopilotDiskHoldSays(ap) {
  if (autopilotState(ap) !== "on" || !ap.diskHold?.detail) return null;

  const held = `Launches are held: ${withoutStop(ap.diskHold.detail)}.`;

  return ap.pendingCount > 0
    ? `${held} They start once there is room; ending threads frees some.`
    : `${held} Ending threads frees some.`;
}

// That the daily limit on launches is reached, and when the next may start, while Autopilot runs: a
// catch-up records nothing then. `nowSecs` is the clock.
export function autopilotDailyHoldSays(ap, nowSecs = Date.now() / 1000) {
  if (autopilotState(ap) !== "on" || !ap.dailyHold) return null;

  const { limit, until } = ap.dailyHold;
  const minutes = Math.max(1, Math.ceil((until - nowSecs) / 60));
  const wait = minutes < 60 ? `${minutes} min` : `${Math.ceil(minutes / 60)} h`;

  return `Launches are held: Autopilot is at your daily limit of ${limit}. The next may start in ${wait}.`;
}

// What the catch-up of the rules turned on would launch first in each repository, held for the
// disk, for a first commit or behind a plan to answer, while Autopilot runs: a catch-up queues and
// records nothing, so this is where it is said, for as long as the hold lasts, and that it is tried
// again (#381). The scheduler tries it at each retry of the queue, every 30 seconds
// (`PENDING_RETRY`).
export function autopilotCatchUpHeldSays(ap) {
  if (autopilotState(ap) !== "on") return [];
  const held = Array.isArray(ap.catchUpHeld) ? ap.catchUpHeld : [];
  return held.map((launch) => {
    const what = autopilotItemTitle(launch);
    const rule = autopilotRule(launch.rule);
    const by = rule ? ` (${rule})` : "";
    if (launch.behindPlanOf) {
      const plan = autopilotItemTitle({ repoName: launch.repoName, number: launch.behindPlanOf });

      return `${what}${by} waits until you answer the plan of ${plan}: one plan at a time in each project.`;
    }

    if (launch.needsCommit) {
      return `${what}${by} waits for the project's first commit, which an agent's branch starts from. Commit once there, or start work on it yourself and Postil offers to.`;
    }

    return `Catching up on what was open when Autopilot was turned on waits for disk space, from ${what}${by}. Nothing is queued for it: it is tried again every 30 seconds while Autopilot runs.`;
  });
}
