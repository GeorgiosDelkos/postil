// The runs behind the work tree: one summary of each, from the list of runs and from the views
// read, and what it says of itself.

import { foldRun } from "./run-fold.js";
import { isLive, openPermission, openQuestion, statusLine, statusWord } from "./run.js";

const MAX_CHAIN_STEPS = 64;

export function runNumber(id) {
  const n = Number(/^R(\d+)$/.exec(id ?? "")?.[1]);
  return Number.isFinite(n) ? n : 0;
}

export function isLiveStatus(status) {
  return (
    status === "starting" || status === "running" || status === "waiting" || status === "cancelling"
  );
}

export function summaryTitle(entry) {
  if (entry.title?.trim()) return entry.title.trim();
  if (entry.notes?.length) return entry.notes.join(" · ");
  return entry.id;
}

export function entryStatusWord(entry) {
  if (entry.entries) return statusWord(entry);
  switch (entry.status) {
    case "starting":
      return "Starting";
    case "running":
      return "Working";
    case "waiting":
      return "Needs you";
    case "cancelling":
      return "Stopping";
    case "ended":
      return entry.endReason && entry.endReason !== "end_turn" ? "Stopped" : "Done";
    case "failed":
      return "Failed";
    default:
      return "Unfinished";
  }
}

export function entryStatusTone(entry) {
  if (entry.entries) {
    const tone = statusLine(entry).tone;
    if (tone === "busy") return "live";
    return tone;
  }
  switch (entry.status) {
    case "waiting":
      return "attention";
    case "starting":
    case "running":
    case "cancelling":
      return "live";
    case "failed":
      return "failed";
    case "ended":
      return entry.endReason && entry.endReason !== "end_turn" ? "idle" : "done";
    default:
      return "idle";
  }
}

export function entryIconKind(entry) {
  switch (entry.status) {
    case "starting":
      return "starting";
    case "running":
    case "cancelling":
      return "working";
    case "waiting":
      return "needs";
    case "failed":
      return "failed";
    case "ended":
      return entry.endReason && entry.endReason !== "end_turn" ? "stopped" : "resolved";
    default:
      return "stopped";
  }
}

export function entryNeedsAttention(entry) {
  if (entry.needsAttention) return true;
  if (entry.status === "waiting") return true;

  if (entry.entries && isLive(entry)) {
    const { items } = foldRun(entry.entries);

    return Boolean(openPermission(items) || openQuestion(items));
  }

  return false;
}

// Memoizes findings/ended extraction for immutable `view.entries` arrays across frames.
const viewSummaryCache = new WeakMap();

function summarizeViewEntries(entries) {
  if (!Array.isArray(entries)) return null;

  let cached = viewSummaryCache.get(entries);
  if (cached) return cached;

  let findingsCount = 0;
  let findingsSeen = false;
  let endReason = null;
  let endedSeen = false;
  let hasProblems = false;
  let stopsHere = false;
  for (const e of entries) {
    if (e.kind === "findings") {
      findingsSeen = true;
      findingsCount += e.findings?.length ?? 0;
      if (e.problem) {
        hasProblems = true;
        if (/stops here/.test(e.problem)) stopsHere = true;
      }
    } else if (e.kind === "ended") {
      endedSeen = true;
      endReason = e.reason ?? null;
    }
  }

  cached = { findingsCount, findingsSeen, endReason, endedSeen, hasProblems, stopsHere };
  viewSummaryCache.set(entries, cached);

  return cached;
}

// Normalizes `runIndex` (from `GET /api/runs`) and `knownViews` (from `runStore`) into one
// unified map of run summaries by id, preferring live/loaded views for fresher status.
export function normalizeRuns({
  runIndex = [],
  knownViews = [],
  liveRuns = [],
  failure = () => null,
}) {
  const map = new Map();
  for (const item of runIndex) {
    map.set(item.id, {
      id: item.id,
      agent: item.agent || "",
      title: item.title ?? null,
      notes: item.notes ?? [],
      startedAt: item.startedAt ?? 0,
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
    });
  }

  const mergeView = (view) => {
    if (!view?.id) return;

    const prev = map.get(view.id);
    const sum = summarizeViewEntries(view.entries);
    const endReason = sum?.endedSeen ? sum.endReason : (prev?.endReason ?? null);
    const reviewStopped = Boolean(sum?.stopsHere) || Boolean(endReason && endReason !== "end_turn");
    map.set(view.id, {
      id: view.id,
      agent: view.agent || prev?.agent || "",
      title: view.title ?? prev?.title ?? null,
      notes: view.notes ?? prev?.notes ?? [],
      startedAt: view.startedAt ?? prev?.startedAt ?? 0,
      status: view.status,
      endReason,
      review: view.review ?? prev?.review ?? null,
      followUpOf: view.followUp?.of ?? prev?.followUpOf ?? null,
      readOnly: Boolean(view.readOnly ?? prev?.readOnly),
      analysis: Boolean(view.analysis ?? prev?.analysis),
      remember: Boolean(view.remember ?? prev?.remember),
      plan: Boolean(view.plan ?? prev?.plan),
      findingsCount: sum?.findingsSeen ? sum.findingsCount : (prev?.findingsCount ?? 0),
      reviewStopped:
        sum?.findingsSeen || sum?.endedSeen ? reviewStopped : Boolean(prev?.reviewStopped),
      hasProblems: sum?.findingsSeen ? sum.hasProblems : Boolean(prev?.hasProblems),
      needsAttention: entryNeedsAttention(view),
      problem: view.problem ?? prev?.problem ?? failure(view.id) ?? null,
      entries: view.entries ?? null,
      prompt: view.prompt,
      followUp: view.followUp,
    });
  };
  for (const view of knownViews) mergeView(view);
  for (const live of liveRuns) mergeView(live);

  return map;
}

// Walks `followUpOf` links starting from `startId` via bounded BFS to find all follow-up turns.
export function collectFollowUps(startId, childrenByParent) {
  const turns = [];
  const seen = new Set([startId]);
  const queue = [startId];
  while (queue.length > 0 && turns.length < MAX_CHAIN_STEPS) {
    const cursor = queue.shift();
    const nexts = childrenByParent.get(cursor);
    if (!nexts?.length) continue;

    const sorted = [...nexts].sort((a, b) => runNumber(a.id) - runNumber(b.id));
    for (const next of sorted) {
      if (seen.has(next.id) || turns.length >= MAX_CHAIN_STEPS) continue;

      seen.add(next.id);
      turns.push(next);
      queue.push(next.id);
    }
  }

  return turns;
}
