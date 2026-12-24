// The runs behind the work tree: one summary of each, from the list of runs and from the views
// read, and what it says of itself.

import { foldRun } from "./run-fold.js";
import { isLive, openPermission, openQuestion, statusLine, statusWord } from "./run.js";

// How many follow-ups of one run are listed.
const FOLLOW_UPS_LISTED = 64;

export function runNumber(id) {
  return Number(/^R(\d+)$/.exec(id ?? "")?.[1] ?? 0);
}

// What a run says of itself by its status, from its summary alone.
const STANDINGS = {
  starting: { word: "Starting", tone: "live", icon: "starting" },
  running: { word: "Working", tone: "live", icon: "working" },
  waiting: { word: "Needs you", tone: "attention", icon: "needs" },
  cancelling: { word: "Stopping", tone: "live", icon: "working" },
  failed: { word: "Failed", tone: "failed", icon: "failed" },
};
const DONE = { word: "Done", tone: "done", icon: "resolved" };
const STOPPED = { word: "Stopped", tone: "idle", icon: "stopped" };
const UNFINISHED = { word: "Unfinished", tone: "idle", icon: "stopped" };

const endedBadly = (run) => Boolean(run.endReason) && run.endReason !== "end_turn";

function standingOf(run) {
  if (run.status === "ended") return endedBadly(run) ? STOPPED : DONE;

  return STANDINGS[run.status] ?? UNFINISHED;
}

// The word for how `run` stands. One whose log is read (`entries`) says more: why it ended.
export function runWord(run) {
  return run.entries ? statusWord(run) : standingOf(run).word;
}

// The tone and the icon of `run`.
export function runMark(run) {
  if (run.needsAttention) return { tone: "attention", icon: "needs" };

  const { tone, icon } = standingOf(run);
  if (!run.entries) return { tone, icon };

  const said = statusLine(run).tone;

  return { tone: said === "busy" ? "live" : said, icon };
}

// Whether a run waits for the engineer: `view` is the run as its view gives it.
export function waitsForYou(view) {
  if (view.needsAttention || view.status === "waiting") return true;
  if (!view.entries || !isLive(view)) return false;

  const { items } = foldRun(view.entries);

  return Boolean(openPermission(items) || openQuestion(items));
}

// What the log of a run says of its findings and its end, kept per log: a view's `entries` are
// never changed in place. `findingsCount` is null when it has none, `ended` when it goes on.
const logSummaries = new WeakMap();

function summaryOfLog(entries) {
  if (!Array.isArray(entries)) return null;

  let summary = logSummaries.get(entries);
  if (summary) return summary;

  summary = { findingsCount: null, hasProblems: false, stopsHere: false, ended: null };
  for (const entry of entries) {
    if (entry.kind === "ended") summary.ended = { reason: entry.reason ?? null };
    if (entry.kind !== "findings") continue;

    summary.findingsCount += entry.findings?.length ?? 0;
    if (!entry.problem) continue;

    summary.hasProblems = true;
    if (/stops here/.test(entry.problem)) summary.stopsHere = true;
  }

  logSummaries.set(entries, summary);

  return summary;
}

// The runs by id: each entry of `runIndex` (`GET /api/runs`), under what its view says when one
// is read (`knownViews`, `liveRuns`), which is newer. `failure(id)` is why a run cannot be read.
export function summarizeRuns({ runIndex, knownViews, liveRuns, failure }) {
  const byId = new Map();
  for (const item of runIndex) byId.set(item.id, fromIndex(item));
  for (const view of [...knownViews, ...liveRuns]) {
    if (view?.id) byId.set(view.id, fromView(view, byId.get(view.id) ?? fromIndex({}), failure));
  }

  return byId;
}

function fromIndex(item) {
  return {
    id: item.id,
    agent: item.agent || "",
    title: item.title ?? null,
    notes: item.notes ?? [],
    status: item.status ?? "unfinished",
    endReason: item.endReason ?? null,
    review: item.review ?? null,
    followUpOf: item.followUpOf ?? null,
    readOnly: Boolean(item.readOnly),
    analysis: Boolean(item.analysis),
    remember: Boolean(item.remember),
    plan: Boolean(item.plan),
    findingsCount: item.findingsCount ?? 0,
    reviewStopped: Boolean(item.reviewStopped),
    hasProblems: Boolean(item.hasProblems),
    needsAttention: Boolean(item.needsAttention),
    problem: item.problem ?? null,
    entries: null,
  };
}

// `known` is what was known of the run before its view.
function fromView(view, known, failure) {
  const log = summaryOfLog(view.entries);
  const endReason = log?.ended ? log.ended.reason : known.endReason;
  const hasFindings = Boolean(log) && log.findingsCount !== null;

  return {
    id: view.id,
    agent: view.agent || known.agent,
    title: view.title ?? known.title,
    notes: view.notes ?? known.notes,
    status: view.status,
    endReason,
    review: view.review ?? known.review,
    followUpOf: view.followUp?.of ?? known.followUpOf,
    readOnly: Boolean(view.readOnly ?? known.readOnly),
    analysis: Boolean(view.analysis ?? known.analysis),
    remember: Boolean(view.remember ?? known.remember),
    plan: Boolean(view.plan ?? known.plan),
    findingsCount: hasFindings ? log.findingsCount : known.findingsCount,
    reviewStopped:
      hasFindings || log?.ended ? log.stopsHere || endedBadly({ endReason }) : known.reviewStopped,
    hasProblems: hasFindings ? log.hasProblems : known.hasProblems,
    needsAttention: waitsForYou(view),
    problem: view.problem ?? known.problem ?? failure(view.id) ?? null,
    entries: view.entries ?? null,
  };
}

const byNumber = (a, b) => runNumber(a.id) - runNumber(b.id);

// `runs` in lists by what `keyOf` gives for each, the oldest run first; those it gives nothing
// for are left out.
export function runsBy(runs, keyOf) {
  const lists = new Map();
  for (const run of runs) {
    const key = keyOf(run);
    if (!key) continue;

    if (lists.has(key)) lists.get(key).push(run);
    else lists.set(key, [run]);
  }

  for (const list of lists.values()) list.sort(byNumber);

  return lists;
}

// The follow-ups of run `id`, of those, and so on, nearest first; `followUps` are the runs by
// the one each follows.
export function followUpsOf(id, followUps) {
  const found = [];
  const seen = new Set([id]);
  const queue = [id];
  for (const from of queue) {
    for (const next of followUps.get(from) ?? []) {
      if (seen.has(next.id)) continue;
      if (found.length === FOLLOW_UPS_LISTED) return found;

      seen.add(next.id);
      found.push(next);
      queue.push(next.id);
    }
  }

  return found;
}
