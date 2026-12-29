// Pure logic of the timeline, the Hub's first screen: every open item is one lane, its past to
// the left of the Now line and the stages still to come to the right. This module says which
// group a lane is in, what it did when, and where a time sits on the axis; line-view.js draws
// it. Kept free of DOM globals so `node --test` tests it directly.

import { blockerOf } from "./blocked.js";
import { closedWords, isReviewAsked } from "./hub.js";
import { planTag } from "./plan-helpers.js";
import { isLive } from "./run.js";
import { written } from "./unseen.js";
import { prNumberOf } from "./runs-overview.js";
import { isItemLaneDiscarded } from "./pipeline-rules.js";

// A title without the marks of its inline code, for where Markdown is not drawn. A note's first
// line is its work's title, and an issue's may name code as well. A character that is not drawn
// is written out: anyone can name a pull request, and its title is what is read first.
export function plainTitle(title) {
  const plain = String(title ?? "").replace(/(`+)([^`]+)\1(?!`)/g, (_, _ticks, code) =>
    code.trim(),
  );

  return written(plain, true);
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

// The kind of thing each stage makes, whose ink its icon takes (ui/styles/cockpit.css,
// `data-kind`): the stage's state stays the colour of its ring.
export const STAGE_KIND = {
  triage: "issue",
  plan: "plan",
  implement: "run",
  fix: "run",
  run: "run",
  open_pr: "pr",
  publish: "plan",
  launch: "run",
  apply_or_pr: "change",
  review_ci: "review",
  peer_review: "review",
  merge: "pr",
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

// What the button of a lane at its Review stage says for the step the stage names next
// (timeline-review.js, `next`), whatever its state: a review that failed is run again, not
// fixed. A step not named here ("work", "wait", "merge", none) says what the stage's state
// does.
const REVIEW_ASK = {
  respond: "Answer",
  push: "Push",
  review: "Review",
  fix: "Fix",
  submit: "Submit",
  "fix-ci": "Fix",
  checks: "Look",
  hold: "Look",
  ready: "Mark ready",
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
    const live = isLive(run);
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
  if (stage.ask) return stage.ask;

  // The Review stage names what is next (timeline-review.js, `next`), and its headline says it:
  // the button says the same, so a reviewed draft asks to be marked ready, not reviewed again.
  // Commits GitHub does not have are pushed before anything is reviewed or fixed again.
  if (stage.id === "review_ci" && Object.hasOwn(REVIEW_ASK, stage.next ?? "")) {
    // A fix's Plan Gate is approved, as a plan's is.
    if (stage.next === "respond" && item.prReviewPipeline?.status === "awaitingGate") {
      return ASK.plan;
    }

    return REVIEW_ASK[stage.next];
  }

  if (stage.state === "failed") return stage.id === "review_ci" ? "Fix" : "Look";

  if (stage.id === "plan" && item.pipeline?.status !== "awaitingGate") {
    return item.kind === "plan" ? "Draft" : "Look";
  }

  return ASK[stage.id] ?? "Look";
}

// True while the item's agent stands still until the engineer answers, at the stage its lane
// shows: a run's question or permission request, or a Plan Gate (the issue's plan, or a fix's
// of the pull request). Read from the run and the pipeline, not from the button's word, which
// also says "Answer" for a decision a stopped review asks for (#321).
function awaitsAnswerAt(item, stage, run) {
  if (run?.status === "waiting") return true;
  if (stage.state === "failed") return false;
  if (stage.id === "plan") return item.pipeline?.status === "awaitingGate";

  return (
    stage.id === "review_ci" &&
    stage.next === "respond" &&
    item.prReviewPipeline?.status === "awaitingGate"
  );
}

// The lane of unified item `item` (hub-model.js), whose `timeline` is built.
export function laneOf(item, { nowMs = Date.now(), runById = new Map() } = {}) {
  const now = nowMs / 1000;
  const stages = (item.timeline?.stages ?? []).filter((stage) => stage.state !== "skipped");
  const working = stages.find((stage) => stage.state === "active");
  const waiting =
    stages.find((stage) => stage.id === item.timeline?.asksAt) ??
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
          : (stage.tone ?? "you");

  // A pull request whose checks fail reads as failing while it waits for the engineer,
  // whatever its stage leads with: a review to post, a fix to push.
  const checksFail =
    group === "you" && stages.some((each) => each.id === "review_ci" && each.checksFailing);
  const said = stage.headline ?? "";
  const stands = !checksFail
    ? said
    : said.startsWith("CI failing")
      ? said.replace(/^CI failing/, "Checks failing")
      : `Checks failing · ${said}`;
  const why =
    item.hubItem?.closedOnGitHub || item.hubItem?.endedAs
      ? `${closedWords(item.hubItem)} · ${stands}`
      : stands;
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

  // An issue waiting to start that something blocks says what, linked (#296). A lane pipeline
  // discarded with nothing left of it did not start the issue, as its page says (#336).
  const ownPipeline = item.pipeline && !isItemLaneDiscarded(item);
  const started = ownPipeline || item.linkedPrItem || item.hubItem?.linkedPr;
  const blocked = group === "next" && item.kind === "issue" && !started;

  return {
    id: item.id,
    item,
    kind: item.kind,
    number: item.number ?? null,
    title: plainTitle(item.title),
    repoName: item.repoName ?? "",
    group,
    tone: checksFail ? "fail" : tone,
    stage: stage.id,
    stageTitle: stage.title ?? "",
    why,
    ask: group === "you" ? askOf(item, stage, item.liveRun) : "Open",
    isAsked: group === "you" && isReviewAsked(item.linkedPrItem ?? item.hubItem),
    awaitsAnswer: group === "you" && awaitsAnswerAt(item, stage, item.liveRun),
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
    blocked: blocked ? blockerOf(item.hubItem) : null,
    ended: null,
  };
}

// What every lane of finished work has in common.
const DONE_LANE = {
  group: "done",
  stage: "merge",
  stageTitle: "Done",
  ask: "Open",
  liveFrom: null,
  next: [],
  score: 0,
};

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
    ...DONE_LANE,
    id: `done:${node.key}`,
    item: null,
    node,
    kind: node.kind === "pipeline" ? "issue" : "thread",
    number: null,
    title: plainTitle(node.label ?? id),
    repoName: "",
    tone,
    why,
    agent: run?.agent ?? "",
    past: [],
    born: run?.startedAt ?? null,
    since: ended || null,
    ended: ended || null,
  };
}

// The lanes in the order they are drawn: what waits for the engineer first (what waits for an
// answer, as `waitsForAnswer` reads it, then broken before waiting, then what someone asks the
// engineer to review, then by priority, then by how long), the agents' work by when it began,
// what could start by priority (the blocked after the ready, #296), and what is done by when it
// ended, newest first. Space and Next step through `nextLanes` instead, which puts every
// repository's answers first.
export function orderLanes(lanes) {
  const rank = new Map(LINE_GROUPS.map((group, index) => [group.id, index]));
  const compare = (a, b) => {
    if (a.group !== b.group) return rank.get(a.group) - rank.get(b.group);
    if (a.group === "done") return (b.ended ?? 0) - (a.ended ?? 0);
    if (a.group === "work") return (a.liveFrom ?? 0) - (b.liveFrom ?? 0);
    if (Boolean(a.blocked) !== Boolean(b.blocked)) return a.blocked ? 1 : -1;
    if (waitsForAnswer(a) !== waitsForAnswer(b)) return waitsForAnswer(a) ? -1 : 1;
    if ((a.tone === "fail") !== (b.tone === "fail")) return a.tone === "fail" ? -1 : 1;
    if (Boolean(a.isAsked) !== Boolean(b.isAsked)) return a.isAsked ? -1 : 1;

    return b.score - a.score || (a.since ?? Infinity) - (b.since ?? Infinity);
  };
  return lanes.toSorted(compare);
}

// True for a lane whose agent stands still until the engineer answers: a run's question or
// permission request, or a Plan Gate (`awaitsAnswer`, set by laneOf). Such a run holds a slot
// and times out, and a gate holds its repository, while a broken lane waits harmlessly.
export function waitsForAnswer(lane) {
  return lane.group === "you" && lane.awaitsAnswer === true;
}

// The lanes that wait for the engineer in the order Space and the dock's Next step through
// them (#321): what waits for an answer, in any repository, then the broken, then the rest.
// `lanes` come as drawn (by group, then repository: line-groups.js byRepository), and that
// order breaks ties, so the open project's still come first among equals. The timeline itself
// keeps its order.
export function nextLanes(lanes) {
  const tier = (lane) => (waitsForAnswer(lane) ? 0 : lane.tone === "fail" ? 1 : 2);
  return lanes.filter((lane) => lane.group === "you").toSorted((a, b) => tier(a) - tier(b));
}

// The lane whose work made one of the open project's runs `ids`, or null: of an issue and the
// pull request its work opened, the one that waits for the engineer. The lane of the notes behind
// a pull request opens the same item, which speaks for itself.
export function laneOfRuns(lanes, ids) {
  const wanted = new Set(ids);
  const isOf = ({ item, node, source }) => {
    if (source) return false;
    if (!item) return wanted.has(node?.key.split(":")[1]);
    // Another repository's runs go by the same ids.
    if (item.isActiveRepo === false) return false;

    const held = [item.threadId, item.latestRun?.id, item.liveRun?.id];
    held.push(item.thread?.id, item.prThread?.id);
    for (const pipeline of [item.pipeline, item.prReviewPipeline, item.openedBy]) {
      held.push(pipeline?.id, pipeline?.implementRunId, ...(pipeline?.historyRunIds ?? []));
      held.push(...(pipeline?.stages ?? []).map((stage) => stage.runId));
    }

    return held.some((id) => wanted.has(id));
  };

  const found = lanes.filter(isOf);

  return found.find(({ group }) => group === "you") ?? found[0] ?? null;
}

// A lane for where another's work came from, which the Hub's model folds into that other: the
// notes a pull request was opened for, the plan an issue was published from. It ended when
// what it led to began, and opens the same item.
function sourceLaneOf(lane, { id, kind, tag, title, past = [], born, ended }) {
  return {
    ...lane,
    ...DONE_LANE,
    id: `from:${id}:${lane.id}`,
    kind,
    tag,
    source: true,
    blocked: null,
    title: plainTitle(title),
    tone: "done",
    why:
      lane.kind === "pr" ? `Led to pull request #${lane.number}` : `Led to issue #${lane.number}`,
    agent: past.at(-1)?.agent ?? "",
    past,
    born,
    since: ended,
    ended,
  };
}

// The notes behind a pull request's lane: the run that opened it is the first of a thread of
// its own (a pipeline's thread is named for the pipeline, and is the issue's work).
function notesBehind(lane, runById) {
  const { item } = lane;
  const id = item.kind === "pr" ? item.thread?.id : null;
  const ofPipeline = id === item.pipeline?.id || id === item.prReviewPipeline?.id;
  const run = id && !ofPipeline ? runById.get(id) : null;
  if (!run || item.parentIssueId || run.review) return null;

  const from = run.startedAt ?? null;
  const ended = lane.born ?? run.endedAt ?? from;
  // A thread that took up a pull request already there did not lead to it.
  if (from !== null && ended !== null && from > ended) return null;

  return sourceLaneOf(lane, {
    id: run.id,
    kind: "note",
    tag: run.id,
    title: plainTitle(run.title?.trim() || run.notes?.join(" · ") || run.id),
    past: from
      ? [
          {
            stage: "run",
            from,
            to: run.endedAt ?? null,
            agent: run.agent ?? "",
            live: false,
            failed: false,
            runId: run.id,
          },
        ]
      : [],
    born: from,
    ended,
  });
}

// The plan behind an issue's lane: the one the issue was published from. A plan made for an
// issue that was there before is a stage of the issue's own.
function planBehind(lane) {
  const { item } = lane;
  const plan = item.kind === "issue" ? item.plan : null;
  const published = (plan?.publishedIssues ?? []).some((each) => each?.number === item.number);
  if (!published || plan.sourceIssue?.number === item.number) return null;

  const born = secondsOf(plan.createdAt);
  if (born !== null && lane.born !== null && born > lane.born) return null;

  return sourceLaneOf(lane, {
    id: plan.id,
    kind: "plan",
    tag: planTag(plan.id),
    title: plainTitle(plan.title || `Plan ${plan.id}`),
    born,
    ended: lane.born ?? secondsOf(plan.updatedAt) ?? born,
  });
}

// The stages of an issue that are its pull request's.
const PULL_STAGES = new Set(["review_ci", "peer_review", "merge"]);

// The lanes of a Hub model. What one piece of work went through stands together, each lane
// under the one it came from (`from`, and how far down the line, `depth`): the notes or the
// plan, the issue, the pull request. They stand in the group of the most pressing of them
// (`shelf`).
//
// An issue whose own pull request is what waits has handed the work on: its lane rests, and the
// pull request's asks, unless the issue alone waits for the engineer. While an agent is on the
// issue, or waits there for the engineer's answer, the pull request has no lane of its own: what
// waits on it is what the agent is at. One with an agent of its own at work, or asking, keeps it.
export function lanesOf(model, { done = [], runById = new Map(), nowMs = Date.now() } = {}) {
  const lanes = new Map();
  for (const item of model?.flatItems ?? []) lanes.set(item.id, laneOf(item, { nowMs, runById }));
  for (const item of model?.flatItems ?? []) {
    const parent = item.parentIssueId ? lanes.get(item.parentIssueId) : null;
    if (!parent) continue;

    const spoken = parent.item.linkedPrItem?.number === item.number;
    const lane = lanes.get(item.id);
    const asks = Boolean(parent.item.ownRunAsks);
    const isIdle = lane.group !== "work" && !lane.awaitsAnswer;
    if (spoken && (parent.group === "work" || (asks && isIdle))) {
      lanes.delete(item.id);
      continue;
    }

    lane.from = parent.id;
    // Not while the issue waits for the engineer and its pull request does not: what the
    // issue asks (an answer, its own work to push) is not the pull request's to ask.
    const handed = lane.group === "you" || parent.group !== "you";
    if (spoken && handed && !asks && PULL_STAGES.has(parent.stage)) {
      Object.assign(parent, {
        group: "next",
        tone: "rest",
        stage: "open_pr",
        stageTitle: "Pull request",
        why: `Goes on in pull request #${item.number}`,
        handedOn: true,
        ask: "Open",
        blocked: null,
        liveFrom: null,
        next: [],
      });
    }
  }

  const sources = [];
  for (const lane of lanes.values()) {
    const source = notesBehind(lane, runById) ?? planBehind(lane);
    if (!source) continue;

    lane.from = source.id;
    sources.push(source);
  }

  const finished = done.map((node) => doneLaneOf(node, runById));

  return gathered([...lanes.values(), ...sources]).concat(orderLanes(finished));
}

// Marks the lanes of open pull requests of which the engineer began a review and did not post it,
// as `isUnposted(item)` tells: an issue's lane only where its pull request has none of its own.
export function markUnposted(lanes, isUnposted) {
  const own = new Set(lanes.filter(({ kind }) => kind === "pr").map(({ item }) => item?.hubItem));
  for (const lane of lanes) {
    const linked = lane.item?.linkedPrItem;
    const pull = linked ?? lane.item?.hubItem;
    // One GitHub lists no more is over, or was not read: its page takes no review.
    const isOpen = pull?.kind === "pullRequest" && !pull.synthetic && lane.group !== "done";
    lane.isUnposted = isOpen && !(linked && own.has(linked)) && isUnposted(pull);
  }
}

// Each lane after the one it came from, the families in the order of their most pressing lane.
function gathered(lanes) {
  const byId = new Map(lanes.map((lane) => [lane.id, lane]));
  const next = new Map();
  const firsts = [];
  for (const lane of lanes) {
    const parent = lane.from ? byId.get(lane.from) : null;
    if (!parent) {
      delete lane.from;
      firsts.push(lane);
    } else next.set(parent.id, [...(next.get(parent.id) ?? []), lane]);
  }

  const families = firsts.map((first) => {
    const members = [];
    const walk = (lane, depth) => {
      members.push(Object.assign(lane, { depth }));
      for (const child of orderLanes(next.get(lane.id) ?? [])) walk(child, depth + 1);
    };
    walk(first, 0);
    const [lead] = orderLanes(members);
    for (const member of members) member.shelf = lead.group;

    return { lead, members };
  });
  const order = new Map(orderLanes(families.map(({ lead }) => lead)).map((lane, at) => [lane, at]));

  return families
    .toSorted((a, b) => order.get(a.lead) - order.get(b.lead))
    .flatMap(({ members }) => members);
}

// The light of the room: warm while something waits, red while the first thing is broken, calm
// otherwise.
export function moodOf(lanes) {
  // The broken come first of what waits, but for one that stands under what it came from.
  const waiting = lanes.filter((lane) => lane.group === "you");
  if (waiting.some((lane) => lane.tone === "fail")) return "fail";
  return waiting[0]?.tone ?? "work";
}

// What the dock's Next says of `lane`: its ask and its tag, "Answer #13", with its repository,
// "Answer api #13", when that is not the open project or `manyRepos` are on the Hub, as the
// same number may then name an issue of each (#341).
export function nextLabel(lane, { manyRepos = false } = {}) {
  const tag = laneTag(lane);
  const named = lane.repoName && (manyRepos || lane.item?.isActiveRepo === false);
  return [lane.ask, named ? lane.repoName : "", tag].filter(Boolean).join(" ");
}

// What a lane is called in one short breath: "#12", "P3", "Notes", "R7".
export function laneTag(lane) {
  if (lane.tag) return lane.tag;
  if (lane.number !== null) return `#${lane.number}`;
  if (lane.kind === "plan") return planTag(lane.item?.plan?.id);
  if (lane.kind === "open-notes") return "Notes";
  if (lane.node) return lane.node.key.split(":")[1] ?? "";

  return lane.item?.threadId ?? prNumberOf(lane.item?.hubItem?.url ?? "") ?? "";
}
