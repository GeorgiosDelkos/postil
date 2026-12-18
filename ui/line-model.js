// Pure logic of the timeline, the Hub's first screen: every open item is one lane, its past to
// the left of the Now line and the stages still to come to the right. This module says which
// group a lane is in, what it did when, and where a time sits on the axis; line-view.js draws
// it. Kept free of DOM globals so `node --test` tests it directly.

import { prNumberOf } from "./runs-overview.js";

// A title without the marks of its inline code, for where Markdown is not drawn. A note's first
// line is its work's title, and an issue's may name code as well.
export function plainTitle(title) {
  return String(title ?? "").replace(/(`+)([^`]+)\1(?!`)/g, (_, _ticks, code) => code.trim());
}

// The spans the axis can show, in minutes, with the ages its ticks name.
export const LINE_RANGES = [
  { id: "1h", label: "Last hour", minutes: 60, ticks: [60, 30, 10] },
  { id: "1d", label: "Last day", minutes: 1440, ticks: [1440, 720, 180, 60, 15] },
  { id: "1w", label: "Last week", minutes: 10_080, ticks: [10_080, 4320, 1440, 360, 60] },
];

export const LINE_GROUPS = [
  { id: "you", label: "You", tone: "you" },
  { id: "work", label: "Agents", tone: "work" },
  { id: "next", label: "Up next", tone: "rest" },
  { id: "done", label: "Done", tone: "done" },
];

// One icon per stage, wherever a stage shows: on a lane, over an item, on its button.
export const STAGE_ICON = {
  triage: "compass",
  plan: "plan",
  implement: "bolt",
  fix: "bolt",
  run: "terminal",
  open_pr: "pr",
  publish: "rocket",
  launch: "play",
  apply_or_pr: "gitMerge",
  review_ci: "shieldCheck",
  peer_review: "shieldCheck",
  merge: "gitMerge",
  notes: "note",
};

// What a lane's button says while its stage waits for the engineer, one word or two.
const ASK = {
  triage: "Look",
  plan: "Approve",
  implement: "Look",
  fix: "Look",
  run: "Look",
  open_pr: "Open PR",
  publish: "Publish",
  launch: "Start",
  apply_or_pr: "Finish",
  review_ci: "Review",
  peer_review: "Review",
  merge: "Merge",
  notes: "Send",
};

export function rangeOf(id) {
  return LINE_RANGES.find((range) => range.id === id) ?? LINE_RANGES[1];
}

// Where an age of `minutes` sits between the axis's left end (0) and Now (1). Recent minutes
// get more room than old ones, the more so the longer the span, and the ticks say which is
// which; an age past the span sits at its left end.
export function placeOnLine(minutes, rangeMinutes) {
  const age = Math.min(Math.max(minutes, 0), rangeMinutes);
  return 1 - Math.pow(age / rangeMinutes, rangeMinutes > 2000 ? 0.36 : 0.5);
}

// An age in one short word: now, 12m, 3h, 2d.
export function shortAge(minutes) {
  if (minutes < 1) return "now";
  if (minutes < 60) return `${Math.floor(minutes)}m`;
  if (minutes < 1440) return `${Math.floor(minutes / 60)}h`;
  return `${Math.floor(minutes / 1440)}d`;
}

// A running clock: 0:07, 12:40, 1:02:09.
export function clockText(seconds) {
  const total = Math.max(0, Math.floor(seconds));
  const two = (n) => String(n).padStart(2, "0");
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const tail = `${hours ? two(minutes) : minutes}:${two(total % 60)}`;
  return hours ? `${hours}:${tail}` : tail;
}

// Unix seconds of `value`, which is seconds already or GitHub's date text; null for neither.
export function secondsOf(value) {
  if (typeof value === "number") return value > 0 ? value : null;
  if (!value) return null;
  const ms = Date.parse(value);
  return Number.isNaN(ms) ? null : Math.floor(ms / 1000);
}

// The stage of the item's timeline that a pipeline's `stage` is part of. The Hub's summary of
// another repository's pipeline has the stage's label alone.
function timelineStageOf(stage, pipeline) {
  const name = `${stage.kind ?? ""} ${stage.label ?? ""}`.toLowerCase();
  if (/\bplan|architect/.test(name)) return "plan";
  if (/implement|fix/.test(name) && !/review/.test(name)) {
    return pipeline?.writablePr ? "fix" : "implement";
  }
  if (/review|judge/.test(name)) return "review_ci";
  return "implement";
}

const LIVE_RUN = new Set(["starting", "running", "waiting", "cancelling"]);

// What worked on the item when, oldest first: `{ stage, from, to, agent, live, failed }` in Unix
// seconds. `to` is null for one whose end was not recorded, and such a one is drawn as a point.
export function pastOf(item, runById = new Map()) {
  const spans = [];
  const add = (span) => {
    if (span.from) spans.push(span);
  };
  for (const pipeline of [item.pipeline, item.prReviewPipeline]) {
    for (const stage of pipeline?.stages ?? []) {
      const run = stage.runId ? runById.get(stage.runId) : null;
      const live = stage.status === "running";
      add({
        stage: timelineStageOf(stage, pipeline),
        from: stage.startedAt ?? run?.startedAt ?? null,
        to: live ? null : (stage.endedAt ?? run?.endedAt ?? null),
        agent: stage.agent ?? "",
        live,
        failed: stage.status === "failed",
        runId: stage.runId ?? null,
      });
    }
  }
  const held = new Set(spans.map((span) => span.runId).filter(Boolean));
  const runs = [item.kind === "thread" ? runById.get(item.threadId) : null];
  runs.push(item.latestRun, item.liveRun, ...(item.postFixReview?.stages ?? []));
  for (const run of runs) {
    if (!run?.id || held.has(run.id)) continue;
    held.add(run.id);
    const live = LIVE_RUN.has(run.status);
    add({
      stage: run.review ? "review_ci" : item.kind === "thread" ? "run" : "implement",
      from: run.startedAt ?? null,
      to: live ? null : (run.endedAt ?? null),
      agent: run.agent ?? "",
      live,
      failed: run.status === "failed",
      runId: run.id,
    });
  }
  // The pipeline and the pull request's review may both hold one stage.
  const seen = new Set();
  return spans
    .filter((span) => {
      const key = span.runId ?? `${span.stage}:${span.from}`;
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    })
    .toSorted((a, b) => a.from - b.from);
}

function groupOf(stage, timeline) {
  if (stage?.state === "failed" || stage?.state === "attention") return "you";
  if (timeline?.isActive) return "work";
  return timeline?.needsAttention ? "you" : "next";
}

function askOf(item, stage, run) {
  if (run?.status === "waiting") return "Answer";
  if (stage.state === "failed") return stage.id === "review_ci" ? "Fix" : "Look";
  if (stage.id === "plan" && item.pipeline?.status !== "awaitingGate") {
    return item.kind === "plan" ? "Draft" : "Look";
  }
  return ASK[stage.id] ?? "Look";
}

// The lane of unified item `item` (hub-model.js), whose `timeline` is built.
export function laneOf(item, { nowMs = Date.now(), runById = new Map() } = {}) {
  const now = nowMs / 1000;
  const stages = (item.timeline?.stages ?? []).filter((stage) => stage.state !== "skipped");
  const working = stages.find((stage) => stage.state === "active");
  const waiting =
    stages.find((stage) => stage.state === "failed") ??
    stages.find((stage) => stage.state === "attention");
  const fallback = stages.find((stage) => stage.id === item.timeline?.defaultStageId) ?? stages[0];
  const stage = waiting ?? working ?? fallback ?? { id: "triage", state: "upcoming", title: "" };
  const group = groupOf(stage, item.timeline);
  const tone =
    group === "work"
      ? "work"
      : group === "next"
        ? "rest"
        : stage.state === "failed"
          ? "fail"
          : "you";
  const past = pastOf(item, runById);
  const live = past.findLast((span) => span.live) ?? null;
  const born =
    secondsOf(item.hubItem?.createdAt) ??
    secondsOf(item.plan?.createdAt) ??
    secondsOf(item.thread?.createdAt) ??
    past[0]?.from ??
    null;
  // It has waited since the last thing that happened to it.
  const ends = past.map((span) => span.to ?? span.from);
  const since = live?.from ?? (ends.length > 0 ? Math.max(...ends) : born);
  const at = stages.indexOf(stage);
  return {
    id: item.id,
    item,
    kind: item.kind,
    number: item.number ?? null,
    title: plainTitle(item.title),
    repoName: item.repoName ?? "",
    group,
    tone,
    stage: stage.id,
    stageTitle: stage.title ?? "",
    why: stage.headline ?? item.timeline?.headline ?? "",
    ask: group === "you" ? askOf(item, stage, item.liveRun) : "Open",
    agent: live?.agent || item.liveRun?.agent || past.at(-1)?.agent || "",
    past,
    born,
    since: since === null ? null : Math.min(since, now),
    liveFrom: group === "work" ? (live?.from ?? item.liveRun?.startedAt ?? null) : null,
    next: stages
      .slice(at + 1)
      .filter((each) => each.state === "upcoming")
      .map((each) => ({ id: each.id, title: each.title })),
    score: item.hubItem?.priorityScore ?? 0,
    ended: null,
  };
}

// A finished piece of work, from a node of the work tree (work-tree.js): where it ended is all
// its lane says.
export function doneLaneOf(node, runById = new Map()) {
  const id = node.key.split(":")[1] ?? "";
  const run = runById.get(id);
  const runs = [run, ...(node.children ?? []).map((child) => runById.get(child.meta?.runId))];
  const ended = Math.max(0, ...runs.map((each) => each?.endedAt ?? each?.startedAt ?? 0));
  // "Issue #12 · Discarded": the kind shows as the lane's icon, so the outcome alone is said.
  const why = (node.sub ?? "").split(" · ").slice(1).join(" · ") || node.sub || "Done";
  const tone =
    node.tone === "failed" ? "fail" : /discarded|closed|stopped/i.test(why) ? "rest" : "done";
  return {
    id: `done:${node.key}`,
    item: null,
    node,
    kind: node.kind === "pipeline" ? "issue" : "thread",
    number: null,
    title: plainTitle(node.label ?? id),
    repoName: "",
    group: "done",
    tone,
    stage: "merge",
    stageTitle: "Done",
    why,
    ask: "Open",
    agent: run?.agent ?? "",
    past: [],
    born: run?.startedAt ?? null,
    since: ended || null,
    liveFrom: null,
    next: [],
    score: 0,
    ended: ended || null,
  };
}

// The lanes in the order they are drawn and stepped through: what waits for the engineer first
// (broken before waiting, then by priority, then by how long), the agents' work by when it
// began, what could start by priority, and what is done by when it ended, newest first.
export function orderLanes(lanes) {
  const rank = new Map(LINE_GROUPS.map((group, index) => [group.id, index]));
  const compare = (a, b) => {
    if (a.group !== b.group) return rank.get(a.group) - rank.get(b.group);
    if (a.group === "done") return (b.ended ?? 0) - (a.ended ?? 0);
    if (a.group === "work") return (a.liveFrom ?? 0) - (b.liveFrom ?? 0);
    if (a.tone !== b.tone) return a.tone === "fail" ? -1 : 1;
    return b.score - a.score || (a.since ?? Infinity) - (b.since ?? Infinity);
  };
  return lanes.toSorted(compare);
}

// The lanes of a Hub model. A pull request that its issue's lane already speaks for (it is the
// issue's own, and both are in the same group or an agent is on the issue) has no lane of its
// own: what waits on the pull request is what the agent is at.
export function lanesOf(model, { done = [], runById = new Map(), nowMs = Date.now() } = {}) {
  const lanes = new Map();
  for (const item of model?.flatItems ?? []) lanes.set(item.id, laneOf(item, { nowMs, runById }));
  for (const item of model?.flatItems ?? []) {
    const parent = item.parentIssueId ? lanes.get(item.parentIssueId) : null;
    const spoken = parent?.item.linkedPrItem?.number === item.number;
    if (!parent || !spoken) continue;
    if (parent.group === "work" || parent.group === lanes.get(item.id).group) {
      lanes.delete(item.id);
    }
  }
  return orderLanes([...lanes.values(), ...done.map((node) => doneLaneOf(node, runById))]);
}

// The light of the room: warm while something waits, red while the first thing is broken, calm
// otherwise.
export function moodOf(lanes) {
  const first = lanes.find((lane) => lane.group === "you");
  return first ? first.tone : "work";
}

// What a lane is called in one short breath: "#12", "P3", "Notes", "R7".
export function laneTag(lane) {
  if (lane.number !== null) return `#${lane.number}`;
  if (lane.kind === "plan") return lane.item?.plan?.id ?? "Plan";
  if (lane.kind === "open-notes") return "Notes";
  if (lane.node) return lane.node.key.split(":")[1] ?? "";
  return lane.item?.threadId ?? prNumberOf(lane.item?.hubItem?.url ?? "") ?? "";
}
