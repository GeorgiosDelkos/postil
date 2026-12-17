// What each note's card and detail show of the run it went to: its status, what the agent
// said about it, and the steps of the run that concern it. Plain functions of a note and a run
// view (`GET api/run`, src/run/log.rs `RunView`), kept apart from the document so `node --test`
// runs them.

import { covers } from "./note-place.js";
import {
  diffStats,
  evidence,
  foldRun,
  isAsk,
  isLive,
  isOpen,
  isResolved,
  openPermission,
  openQuestion,
  sentIn,
  statusLine,
  toolRow,
} from "./run.js";

// The run a note's status comes from, or null: the run it was marked sent in, else the live
// run when that one carries it (notes are marked sent only once the agent takes the turn).
// `runs` maps a run id to its view; `lives` are this window's runs under way, which threads
// run side by side (src/run.rs).
export function runOf(note, runs, lives) {
  const carries = (run) => isLive(run) && run.notes.includes(note.id);
  // A follow-up under way works on its thread's notes, so they show it while it runs.
  const following = lives.find((run) => run.followUp && carries(run));
  if (following) return following;
  const id = sentIn(note);
  if (id !== null) return lives.find((run) => run.id === id) ?? runs.get(id) ?? null;
  // A reviewer's run carries the notes it reviews, but they were not sent in it.
  return lives.find((run) => !run.review && carries(run)) ?? null;
}

// A note's status: `kind` names its icon and group, `label` is its words, `tone` its color.
// A note sent in a run not read yet is "Sent in R2" until it is.
export function noteStatus(note, run) {
  // The engineer's word ends the loop, whatever the run says.
  if (isResolved(note)) return { kind: "resolved", label: "Resolved", tone: "done" };
  return runStatus(note, run);
}

// A note's status from its run alone, as `noteStatus` gives it for a note not resolved: a
// resolved note's dialog still says how its run went.
export function runStatus(note, run) {
  const id = sentIn(note);
  if (run === null) {
    return id === null
      ? { kind: "open", label: "Open", tone: "idle" }
      : { kind: "sent", label: `Sent in ${id}`, tone: "idle" };
  }
  // A note the agent never took (a refused turn) is open again, though its run is known.
  if (isOpen(note) && !isLive(run)) return { kind: "open", label: "Open", tone: "idle" };
  switch (run.status) {
    case "starting":
      return { kind: "starting", label: "Starting", tone: "busy" };
    case "running":
      return { kind: "working", label: "Working", tone: "busy" };
    case "cancelling":
      return { kind: "working", label: "Stopping", tone: "busy" };
    case "waiting":
      return { kind: "needs", label: "Needs you", tone: "attention" };
    case "ended":
      if (endReason(run) !== "end_turn") {
        return { kind: "stopped", label: `Stopped in ${run.id}`, tone: "idle" };
      }
      // An answer is the reply itself: it names no note.
      if (isAsk(note)) return { kind: "answered", label: `Answered in ${run.id}`, tone: "done" };
      return agentSaid(run, note.id) === null
        ? { kind: "silent", label: `No word in ${run.id}`, tone: "idle" }
        : { kind: "addressed", label: `Addressed in ${run.id}`, tone: "done" };
    case "failed":
      return { kind: "failed", label: `Failed in ${run.id}`, tone: "failed" };
    default:
      return { kind: "stopped", label: `Unfinished in ${run.id}`, tone: "idle" };
  }
}

function endReason(run) {
  return run.entries.findLast((entry) => entry.kind === "ended")?.reason ?? null;
}

// What the agent said about note `id`: the last line of its messages that starts with the id,
// as the prompt asks it to end ("list each note id with one line on what you did", src/notes.rs
// `prompt`). Agents write that list in Markdown: `N3: …`, `- N3 — …`, `**N3**: …`, `1. [N3] …`,
// and often put the note's place in brackets after the id, as Claude did on 2026-11-23:
// "- **N1** (`src/acp.rs:36-37`): No change…". Null when no line does.
// Precompiled pattern matching any note/finding id line (`N3: …`, `- **N1** (src/a.rs:1): …`,
// `F1: accepted — …`). Parsed once per `run.entries` length and cached in `saidCache` so
// streaming frames do O(1) lookups instead of compiling regexes and re-splitting every message.
const SAID_LINE =
  /^\s*(?:[-*+]|\d+[.)])?\s*(?:\*\*|__|\x60)?\[?([A-Za-z][A-Za-z0-9]*(?:[-_][A-Za-z0-9]+)*)\]?(?:\*\*|__|\x60)?(?:\s*\([^)]*\))?\s*(?::\*\*|:__|[:.)\-–—])\s*(?:\*\*|__)?\s*(\S.*)$/;
const SIMPLE_ID = /^[A-Za-z][A-Za-z0-9]*(?:[-_][A-Za-z0-9]+)*$/;
const saidCache = new WeakMap();

function saidMapFor(entries) {
  const cached = saidCache.get(entries);
  if (cached && cached.len === entries.length) return cached.map;
  const map = new Map();
  for (const item of foldRun(entries).items) {
    if (item.type !== "message") continue;
    for (const text of item.text.split("\n")) {
      const match = SAID_LINE.exec(text);
      if (match) map.set(match[1], match[2].trim());
    }
  }
  saidCache.set(entries, { len: entries.length, map });
  return map;
}

function escapeRegExp(text) {
  return String(text).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

export function agentSaid(run, id) {
  if (SIMPLE_ID.test(id)) {
    return saidMapFor(run.entries).get(id) ?? null;
  }
  const escaped = escapeRegExp(id);
  const line = new RegExp(
    String.raw`^\s*(?:[-*+]|\d+[.)])?\s*(?:\*\*|__|\x60)?\[?${escaped}\]?(?:\*\*|__|\x60)?` +
      String.raw`(?:\s*\([^)]*\))?\s*(?::\*\*|:__|[:.)\-–—])\s*(?:\*\*|__)?\s*(\S.*)$`,
  );
  let said = null;
  for (const item of foldRun(run.entries).items) {
    if (item.type !== "message") continue;
    for (const text of item.text.split("\n")) {
      const match = line.exec(text);
      if (match) said = match[1].trim();
    }
  }
  return said;
}

// The run's plan as steps done of steps, or null when it has none.
export function planProgress(run) {
  const { plan } = foldRun(run.entries);
  if (!plan?.length) return null;
  return { done: plan.filter((step) => step.status === "completed").length, total: plan.length };
}

// The steps of `run` that concern `note`, in order: its tool calls on the note's file (any file
// in a folder note's folder, note-place.js `covers`), and the plan steps that name the note's
// id. Each is `{ kind: "tool", verb, target, state, running }` (run.js `toolRow`) or
// `{ kind: "step", text, status }`.
export function noteHistory(note, run) {
  const { plan, items } = foldRun(run.entries);
  const live = isLive(run);
  const steps = [];
  for (const item of items) {
    if (item.type === "tool" && touches(item, note)) {
      steps.push({ kind: "tool", ...toolRow(item, live) });
    }
  }
  const named = new RegExp(String.raw`\b${escapeRegExp(note.id)}\b`);
  for (const step of plan ?? []) {
    if (named.test(step.content))
      steps.push({ kind: "step", text: step.content, status: step.status });
  }
  return steps;
}

function touches(tool, note) {
  return (
    tool.places.some((place) => covers(note, place.path)) ||
    tool.output.some((part) => part.type === "diff" && covers(note, part.path))
  );
}

// Lines added and removed on the note's file, or in its folder, over the whole run, or null
// when none.
export function fileStats(note, run) {
  return diffStats(fileDiffs(note, run));
}

// The diffs the run's finished tool calls made to the note's file, or in its folder, in order.
export function fileDiffs(note, run) {
  return foldRun(run.entries)
    .items.filter((item) => item.type === "tool" && item.status === "completed")
    .flatMap((tool) =>
      tool.output.filter((part) => part.type === "diff" && covers(note, part.path)),
    );
}

// The files the run's finished tool calls changed under a folder note's folder, each once, in
// the order first changed: `{ path, added, removed }`. A folder note's dialog lists these
// rather than the diffs, which would be unlabeled and, for a large folder, unbounded.
export function changedFiles(note, run) {
  const byPath = new Map();
  for (const diff of fileDiffs(note, run)) {
    byPath.set(diff.path, [...(byPath.get(diff.path) ?? []), diff]);
  }
  return [...byPath].map(([path, diffs]) => ({ path, ...diffStats(diffs) }));
}

// The tray's groups, each in the tray's order: the notes of the live run, the open ones, the
// ones whose run is over, newest run first, and the resolved ones last. `statusOf(note)`
// gives a note's status.
export function groupNotes(notes, statusOf) {
  const inRun = [];
  const open = [];
  const done = [];
  const resolved = [];
  for (const note of notes) {
    const { kind } = statusOf(note);
    if (["starting", "working", "needs"].includes(kind)) inRun.push(note);
    else if (kind === "open") open.push(note);
    else if (kind === "resolved") resolved.push(note);
    else done.push(note);
  }
  const number = (note) => Number(sentIn(note)?.slice(1) ?? 0);
  done.sort((a, b) => number(b) - number(a));
  return { inRun, open, done, resolved };
}

// The runs of the thread run `id` is in, among `views` (every run read so far): the run of
// notes it started from, then its follow-ups in the order they were sent (src/run.rs,
// `follow_up`). A follow-up whose earlier run is not read yet starts a thread of its own
// until it is.
export function threadOf(id, views) {
  const roots = rootsOf(views);
  const root = roots.get(id);
  if (root === undefined) return [];
  return views
    .filter((view) => !view.review && roots.get(view.id) === root)
    .sort((a, b) => runNumber(a) - runNumber(b));
}

// Each thread's latest run among `views`, by the id of the run it started from. The Run tab
// reads it once per draw, rather than `threadOf` once per card.
export function latestOfThreads(views) {
  const roots = rootsOf(views);
  const latest = new Map();
  for (const view of views) {
    if (view.review) continue;
    const root = roots.get(view.id);
    const known = latest.get(root);
    if (!known || runNumber(view) > runNumber(known)) latest.set(root, view);
  }
  return latest;
}

// The id of the run each of `views` started its thread from, by id. A follow-up names an
// older run, so each walk ends; the count only stops a log edited into a loop.
function rootsOf(views) {
  const byId = new Map(views.map((view) => [view.id, view]));
  const roots = new Map();
  for (const view of views) {
    let at = view;
    for (let seen = 0; at.followUp && byId.has(at.followUp.of) && seen < views.length; seen += 1) {
      at = byId.get(at.followUp.of);
    }
    roots.set(view.id, at.id);
  }
  return roots;
}

const runNumber = (view) => Number(view.id.slice(1));

// The latest review of run `id` among `views` (every run read so far; src/review.rs): its
// stages, reviewer 1 first, and each finding with the judge's verdict. Null when the run was
// never reviewed. A run reviewed twice shows its second review: a chain starts at reviewer 1.
//
// A verdict is `{ word, text }`: "accepted" or "rejected" with the judge's line about it
// (`agentSaid`, the judge answers "F1: accepted - ..."), "answered" for a line that says
// neither, "judging" while the judge runs, "waiting" before it starts, "no word" when it
// ended without a line, and "not judged" when a single reviewer only proposed or the review
// stopped before its judge (a stage failed or was stopped). A finding keeps the team memory it
// names (`memory`). `notices` are the stages' memory notices, each once: why a stage's team
// memory could not be checked, or why its agent got no team memory.
export function reviewOf(id, views) {
  const stages = views
    .filter((view) => view?.review?.of === id)
    .sort((a, b) => runNumber(a) - runNumber(b));
  const start = stages.findLastIndex((view) => view.review.reviewer === 1);
  if (start < 0) return null;
  const chain = stages.slice(start);
  const reviewers = chain[0].review.reviewers;
  // A stage that did not end well, or a proposer whose findings say why it stopped the
  // review, ends the chain before its judge.
  const stopped = chain.some(
    (view) => (!isLive(view) && view.status !== "ended") || stageLog(view.entries).stopped,
  );
  const judge = chain.find((view) => reviewers > 1 && view.review.reviewer === reviewers) ?? null;
  const verdict = (finding) => {
    if (reviewers === 1) return { word: "not judged", text: "" };
    if (!judge) {
      const last = chain.at(-1);
      // Between stages the next reviewer is about to start; a stopped chain has no judge.
      return !stopped && (isLive(last) || chain.length < reviewers)
        ? { word: "waiting", text: "" }
        : { word: "not judged", text: `the review stopped after ${last.id}` };
    }
    const said = agentSaid(judge, finding.id);
    if (said !== null) {
      const word = /^(accepted|rejected)\b/i.exec(said)?.[1]?.toLowerCase() ?? "answered";
      return { word, text: said };
    }
    return { word: isLive(judge) ? "judging" : "no word", text: "" };
  };
  const findings = chain.flatMap((view) =>
    stageLog(view.entries).findings.flatMap((entry) =>
      entry.findings.map((finding) => ({ ...finding, from: view.id, verdict: verdict(finding) })),
    ),
  );
  const problems = chain.flatMap((view) =>
    stageLog(view.entries)
      .findings.filter((entry) => entry.problem)
      .map((entry) => `${view.id}: ${entry.problem}`),
  );
  const notices = [...new Set(chain.map((view) => view.memoryNotice).filter(Boolean))];
  return { stages: chain, reviewers, findings, problems, notices, stopped };
}

// What `reviewOf` reads of a stage's log: its findings entries, and whether the log itself
// ends the chain. Read once per entries list, which is replaced, not changed, when it grows
// (run.js, `foldRun`): every draw of Reviews asks for each reviewed run's review, and a
// stage's log is long.
const stageLogs = new WeakMap();
function stageLog(entries) {
  let log = stageLogs.get(entries);
  if (!log) {
    const findings = entries.filter((entry) => entry.kind === "findings");
    log = {
      findings,
      stopped:
        findings.some((entry) => /stops here/.test(entry.problem ?? "")) ||
        entries.some((entry) => entry.kind === "ended" && entry.reason !== "end_turn"),
    };
    stageLogs.set(entries, log);
  }
  return log;
}

// Why a failed run failed, from its log, or null.
export function runFailure(run) {
  return run.entries.findLast((entry) => entry.kind === "failed")?.error ?? null;
}

// A short human-readable explanation when a reviewer stage did not finish cleanly, or null.
export function stageReason(stage) {
  if (!stage || isLive(stage)) return null;
  if (stage.status === "failed") return runFailure(stage) ?? "The agent failed before finishing.";
  if (stage.status === "unfinished") return statusLine(stage).text;
  if (stage.status !== "ended") return null;
  const reason = stage.entries?.findLast((entry) => entry.kind === "ended")?.reason;
  if (reason === "end_turn") return null;
  if (reason === "cancelled") {
    const entries = stage.entries ?? [];
    if (entries.some((entry) => entry.kind === "cancelRequested")) return "Stopped by you.";
    const perms = new Map();
    for (const entry of entries) {
      if (entry.kind === "permission") perms.set(entry.request, entry);
    }
    const rejected = entries.findLast((entry) => {
      if (entry.kind !== "answer" || !entry.option) return false;
      const perm = perms.get(entry.request);
      if (!perm) return false;
      const picked = perm.options?.find((opt) => opt.id === entry.option);
      return (
        picked?.kind === "reject_once" ||
        picked?.kind === "reject_always" ||
        /reject/i.test(entry.option)
      );
    });
    if (rejected) {
      const perm = perms.get(rejected.request);
      const what = perm?.title ? `permission for ${perm.title}` : "a tool permission";
      return `Stopped after rejecting ${what}.`;
    }
    return "Stopped before finishing.";
  }
  return statusLine(stage).text;
}

// Overall state of a peer review: distinguishes live, failed, stopped, unreadable, findings,
// and clean runs so a stopped or failed review is never mislabeled as Clean.
export function reviewOutcome(review) {
  const stages = review?.stages ?? [];
  const live = stages.some((stage) => isLive(stage));
  const failed = stages.some((stage) => stage.status === "failed");
  const stopped =
    Boolean(review?.stopped) ||
    stages.some(
      (stage) =>
        (!isLive(stage) && stage.status !== "ended") ||
        stage.entries?.some((entry) => entry.kind === "ended" && entry.reason !== "end_turn"),
    );
  const found = review?.findings?.length ?? 0;
  const hasProblems = Boolean(review?.problems?.length);
  if (live) {
    return {
      icon: "working",
      tone: "busy",
      label: "Reviewing…",
      emptyMessage: "Review in progress…",
    };
  }
  if (failed) {
    return {
      icon: "failed",
      tone: "failed",
      label: found > 0 ? `${found} ${found === 1 ? "finding" : "findings"} · Failed` : "Failed",
      emptyMessage: "Review failed before finishing. Click a reviewer to inspect its log.",
    };
  }
  if (stopped) {
    return {
      icon: "stopped",
      tone: "attention",
      label: found > 0 ? `${found} ${found === 1 ? "finding" : "findings"} · Stopped` : "Stopped",
      emptyMessage: "Review stopped before finishing. Click a reviewer to inspect its log.",
    };
  }
  if (found > 0) {
    return {
      icon: "needs",
      tone: "attention",
      label: found === 1 ? "1 finding" : `${found} findings`,
      emptyMessage: "",
    };
  }
  if (hasProblems) {
    return {
      icon: "needs",
      tone: "attention",
      label: "Unreadable",
      emptyMessage: "A reviewer's findings could not be read. Click a reviewer to inspect its log.",
    };
  }
  return {
    icon: "resolved",
    tone: "done",
    label: "Clean",
    emptyMessage: "No issues raised by reviewers.",
  };
}

// What the run and note dialogs show of a review (`reviewOf`), as plain data to compare:
// each stage's status and each finding with its verdict's word. A stage's entries are left
// out, and so is the judge's line (the verdict's text), which grows with every token while
// the judge writes it: a reviewer that streams leaves the dialogs alone until something shown
// changes. The note dialog, which shows the judge's line, adds it for its own findings.
export function reviewKey(review) {
  if (!review) return null;
  return [
    review.stages.map((stage) => [
      stage.id,
      stage.agent,
      stage.review.reviewer,
      stage.status,
      statusLine(stage),
      stageReason(stage),
    ]),
    review.findings.map(({ id, note, text, fix, path, line, memory, verdict }) => [
      id,
      note,
      text,
      fix,
      path,
      line,
      memory ?? null,
      verdict.word,
    ]),
    review.problems,
    review.notices,
  ];
}

// The agent's reply in a run: its messages, joined. Joined once per fold (run.js, `foldRun`,
// whose items are one list per entries list): each frame of a streaming run asks several
// times, for the dialogs' keys and for the text they write in place, and a reply is long.
const replies = new WeakMap();
export function replyText(run) {
  const { items } = foldRun(run.entries);
  let text = replies.get(items);
  if (text === undefined) {
    text = items
      .filter((item) => item.type === "message")
      .map((item) => item.text.trim())
      .join("\n\n");
    replies.set(items, text);
  }
  return text;
}

// What the run's author's report entries say (src/report.rs), logged with its end when its
// turn ended well: `{report, problem}`, one of them null; null for a run with neither entry.
export function reportOf(run) {
  const entry = run.entries.findLast(
    (entry) => entry.kind === "report" || entry.kind === "noReport",
  );
  if (!entry) return null;
  return { report: entry.report ?? null, problem: entry.problem ?? null };
}

// What the run dialog says about a run's report, or null when there is nothing to say: that
// the agent gave none, or that parts of it were left out.
export function reportNotice(run) {
  const entry = reportOf(run);
  if (!entry) return null;
  if (!entry.report) return `No report from the agent: ${entry.problem}`;
  const { cut } = entry.report;
  if (cut === 0) return null;
  return `${cut} ${cut === 1 ? "part" : "parts"} of the agent's report could not be used`;
}

// `text` without the author's report block, which the run dialog does not show as prose:
// `block` is the block's text as src/report.rs read it from the reply, so the page removes
// exactly what was read and never finds another block by a rule of its own. Its last
// occurrence that starts a line, after blanks at most, as the server's block does; the text
// as it was when there is none.
export function withoutReport(text, block) {
  if (!block) return text;
  for (let at = text.lastIndexOf(block); at !== -1; at = text.lastIndexOf(block, at - 1)) {
    const lineStart = text.lastIndexOf("\n", at - 1) + 1;
    if (/^[ \t]*$/.test(text.slice(lineStart, at))) {
      const before = text.slice(0, at).trimEnd();
      const after = text.slice(at + block.length).trim();
      return [before, after].filter(Boolean).join("\n\n");
    }
    if (at === 0) break;
  }
  return text;
}

// The reply as the run dialog shows it: without the report block when the run has a report.
export function replyShown(run) {
  const text = replyText(run);
  const report = reportOf(run)?.report;
  return report ? withoutReport(text, report.block) : text;
}

// What the run dialog draws of a report entry: whether there is one, and what its notice says.
function reportShown(entry) {
  if (!entry) return null;
  return [entry.report !== null, entry.report?.cut ?? 0, entry.problem];
}

// Whether follow-up `turn` went to a fresh agent, told the thread first, rather than to the
// thread's kept agent. A kept agent's prompt is the engineer's words, then a blank line and a
// reminder to end with a report (src/run.rs, `follow_up`). A fresh agent's prompt starts with
// a fixed sentence about the thread (`fresh_follow_up`), which words that are themselves that
// whole sentence would match: no engineer writes that.
export function freshAgent(turn) {
  const words = turn.followUp.text;
  return turn.prompt !== words && !turn.prompt.startsWith(`${words}\n\n`);
}

// What the run dialog shows of a thread (`threadOf`), as one string, but for the text the
// agent streams: its replies and thoughts, which the dialog writes in place. The dialog is
// built again only when this changes, so while the agent writes its step cards, Changes and
// Review keep their clicks and its follow-up box keeps the focus.
export function threadKey(thread) {
  return `[${thread.map(shownOnce).join(",")}]`;
}

// Narrow digest of a live run shown alongside a read-only PR review detail. On the Review & Diff
// tab, streaming tool calls and agent text are not rendered, so only stop-button state and open
// permission/question prompts should invalidate the view. On the Audit Log tab, `includeActivity`
// also tracks the lifecycle stepper's activity line.
export function prLiveRunKey(liveRun, { includeActivity = false } = {}) {
  if (!liveRun) return null;
  const items = isLive(liveRun) ? foldRun(liveRun.entries).items : null;
  return [
    liveRun.id,
    liveRun.status,
    liveRun.status === "cancelling" ? (liveRun.forceIn ?? 0) === 0 : null,
    items ? (openPermission(items)?.request ?? null) : null,
    items ? (openQuestion(items)?.request ?? null) : null,
    includeActivity ? liveRunActivity(liveRun) : null,
  ];
}

// A turn's part of the key, as JSON. A turn is a view of the run the store never changes: a
// run that goes on gets a new view with each fetch, and one no longer live keeps its view
// while the store holds it (run-store.js). So the part is worked out once per view, not again
// for each draw of each dialog and view that shows the turn, nor, for an ended turn, for each
// chunk a later turn streams.
const turnsShown = new WeakMap();
function shownOnce(turn) {
  let shown = turnsShown.get(turn);
  if (shown === undefined) {
    shown = JSON.stringify(turnShown(turn));
    turnsShown.set(turn, shown);
  }
  return shown;
}

function turnShown(turn) {
  const live = isLive(turn);
  const { plan, items } = foldRun(turn.entries);
  const report = reportOf(turn);
  return [
    turn.id,
    turn.agent,
    turn.status,
    statusLine(turn),
    turn.startedAt,
    turn.problem ?? null,
    turn.memoryNotice ?? null,
    turn.review ?? null,
    turn.followUp ?? null,
    turn.followUp ? freshAgent(turn) : null,
    turn.analysis ?? null,
    turn.remember ?? null,
    turn.draft ?? null,
    plan,
    items.map((item) => itemShown(item, live)),
    // Whether the reply shows at all: its text is written in place.
    replyText(turn) !== "",
    turn.entries.some((entry) => entry.kind === "snapshot"),
    // Arrives as the turn ends: the reply is drawn without its block, and a notice may show.
    // What the dialog draws of it, not the report whole, which can be tens of KB.
    reportShown(report),
    // The Checks rows: a command that arrives after its call started changes which claim it
    // matches, which the step cards above do not show. The call's id is the step a row opens.
    evidence(report?.report ?? null, items).map((row) => [
      row.command,
      row.claim,
      row.state,
      row.item?.id ?? null,
    ]),
  ];
}

// What a step card shows of an item, its streamed text left out. A tool's output is not on
// its card, and can be large.
function itemShown(item, live) {
  switch (item.type) {
    case "message":
    case "thought":
      return [item.type];
    case "tool":
      return [item.id, item.title, toolRow(item, live)];
    default:
      return item;
  }
}

// What the note dialog shows, as one string: the dialog is drawn again only when it changes.
// A run's entries come many a second while the agent writes, and most change nothing the
// dialog shows; drawing it again on each would scroll it, take its focus, drop a click whose
// press and release land on two nodes, and reset the two-click Delete. `review` is the run's
// review (`reviewOf`); `shown` is the rest the dialog shows that the note and run do not hold
// (whether it can be sent, the agent, the reviewers, whether a run is under way).
export function noteDialogKey(note, run, review, shown) {
  if (!run) return JSON.stringify([note, shown]);
  const question = isLive(run) ? openQuestion(foldRun(run.entries).items) : null;
  return JSON.stringify([
    note,
    shown,
    run.id,
    run.agent,
    run.status,
    run.notes,
    run.problem ?? null,
    run.memoryNotice ?? null,
    runFailure(run),
    statusLine(run),
    runStatus(note, run),
    agentSaid(run, note.id),
    question?.request ?? null,
    // A finished tool call's diffs do not change, so their count and size stand for them.
    fileDiffs(note, run).length,
    fileStats(note, run),
    noteHistory(note, run),
    reviewKey(review),
    review?.findings
      .filter((finding) => finding.note === note.id)
      .map((finding) => finding.verdict.text) ?? null,
    // An ask's dialog shows the answer whole, which grows as the agent writes it.
    isAsk(note) ? replyText(run) : null,
  ]);
}

// What the top of a run's dialog and of its Runs detail says before anything else, as a pull
// request's page on GitHub leads with its checks and its merge box (owner, 2026-12-09): how the
// run stands, how far it got, and what came of it, so nobody scrolls past every step to learn
// it. `run` is the turn shown (the thread's latest), `review` its thread's review
// (`reviewOf`) or null. Returns `{ tone, text, progress, facts }`: `tone` and `text` as
// `statusLine` gives them; `progress` the bar's fill from 0 to 1, or null while a live run
// has no plan to measure by; `facts` each a `{ label, tone }`, for its plan, its steps, its
// checks and its review, each only when it has one.
export function runSummary(run, review = null) {
  const { plan, items } = foldRun(run.entries);
  const live = isLive(run);
  const { tone, text } = statusLine(run);
  const done = plan?.filter((step) => step.status === "completed").length ?? 0;
  let progress = 1;
  if (live) progress = plan?.length ? done / plan.length : null;
  const facts = [];
  if (plan?.length) {
    const finished = done === plan.length;
    facts.push({
      label: `Plan ${done} of ${plan.length}`,
      tone: finished ? "done" : live ? "busy" : "idle",
    });
  }
  const tools = items.filter((item) => item.type === "tool");
  if (tools.length) {
    const failed = tools.filter((tool) => toolRow(tool, live).state === "failed").length;
    const steps = `${tools.length} ${tools.length === 1 ? "step" : "steps"}`;
    // A step that failed is how an agent works (a test run before its fix): only the run's
    // own status says whether it failed, so the count is plain.
    facts.push({ label: failed ? `${steps} · ${failed} failed` : steps, tone: "idle" });
  }
  const rows = evidence(reportOf(run)?.report ?? null, items);
  const claimed = rows.filter((row) => row.claim !== null);
  const counted = claimed.length ? claimed : rows;
  if (counted.length) {
    facts.push(checksFact(claimed.length ? "Checks" : "Commands", counted, live));
  }
  if (review) facts.push(reviewFact(review));
  return { tone, text, progress, facts };
}

// The fact that sums up checks `rows` (run.js, `evidence`): how many passed and how many did
// not, worst first, toned by the worst. A check the author claims that the log does not show
// is "not found in the log", as the Checks rows say it.
function checksFact(name, rows, live) {
  const count = (state) => rows.filter((row) => row.state === state).length;
  const failed = count("failed");
  const missing = count("not-seen");
  const stale = count("stale");
  const unfinished = count("unfinished");
  const passed = count("passed");
  const parts = [];
  if (failed) parts.push(`${failed} failed`);
  if (missing) parts.push(`${missing} not found in the log`);
  if (stale) parts.push(`${stale} before later edits`);
  if (unfinished) parts.push(`${unfinished} ${live ? "running" : "unfinished"}`);
  if (passed) parts.push(`${passed} passed`);
  let tone = "done";
  // A check claimed but not in the log is the author's word unbacked, not a failure.
  if (failed) tone = "failed";
  else if (unfinished && live) tone = "busy";
  else if (missing || stale || unfinished) tone = "attention";
  return { label: `${name} · ${parts.join(", ")}`, tone };
}

// The fact that sums up a thread's review: its findings and their verdicts, or that it is
// still under way.
function reviewFact(review) {
  const live = review.stages.some((stage) => isLive(stage));
  const found = review.findings.length;
  if (found === 0) {
    const outcome = reviewOutcome(review);
    if (live) return { label: "Review under way", tone: "busy" };
    if (outcome.tone === "failed") return { label: "Review · failed", tone: "failed" };
    if (outcome.label === "Stopped") return { label: "Review · stopped", tone: "attention" };
    if (outcome.label === "Unreadable") return { label: "Review · unreadable", tone: "attention" };
    return { label: "Review · nothing found", tone: "done" };
  }
  const words = (word) => review.findings.filter((finding) => finding.verdict.word === word).length;
  const accepted = words("accepted");
  const rejected = words("rejected");
  const parts = [`${found} ${found === 1 ? "finding" : "findings"}`];
  if (accepted) parts.push(`${accepted} accepted`);
  if (rejected) parts.push(`${rejected} rejected`);
  return { label: `Review · ${parts.join(", ")}`, tone: live ? "busy" : "attention" };
}

// The same summary for a pipeline (src/run/pipeline.rs, `PipelineRun`): its status, a bar with
// one segment per stage, toned by the stage's status, and the stage under way. Returns
// `{ tone, text, progress, segments, facts }`, `segments` each a tone.
export function pipelineSummary(pipeline) {
  const stages = pipeline.stages ?? [];
  const STAGE_TONES = {
    completed: "done",
    skipped: "idle",
    running: "busy",
    failed: "failed",
    pending: "pending",
  };
  const segments = stages.map((stage) => STAGE_TONES[stage.status] ?? "pending");
  const finished = stages.filter((stage) => ["completed", "skipped"].includes(stage.status)).length;
  const STATUS = {
    running: ["busy", "Working"],
    awaitingGate: ["attention", "Waiting for your approval"],
    needsDecision: ["attention", "Needs your decision"],
    completed: ["done", "Completed"],
    failed: ["failed", "Failed"],
    stopped: ["idle", "Stopped"],
  };
  const [tone, text] = STATUS[pipeline.status] ?? ["idle", pipeline.status];
  const facts = [];
  if (stages.length) {
    const current = stages[pipeline.currentStage];
    const where =
      pipeline.status === "running" && current
        ? `Stage ${pipeline.currentStage + 1} of ${stages.length} · ${current.label}`
        : `${finished} of ${stages.length} stages done`;
    facts.push({ label: where, tone: pipeline.status === "running" ? "busy" : "idle" });
  }
  const failedStage = stages.find((stage) => stage.status === "failed");
  if (failedStage) {
    facts.push({ label: `${failedStage.label} failed`, tone: "failed" });
  }
  const found = pipeline.findings?.length ?? 0;
  if (found) {
    facts.push({ label: `${found} ${found === 1 ? "finding" : "findings"}`, tone: "attention" });
  }
  // Only a pipeline still going runs on with nothing to measure by: one with no stages that
  // ended is full.
  const going = ["running", "awaitingGate"].includes(pipeline.status);
  let progress = going ? null : 1;
  if (stages.length) progress = finished / stages.length;
  return { tone, text, progress, segments, facts };
}

// Concise, human-readable activity description for a live agent run (e.g. active tool call or
// running step count) so the engineer sees what is happening right now instead of "Working".
export function liveRunActivity(run) {
  if (!run) return "Starting agent…";
  if (run.status === "waiting") return "Waiting for your answer…";
  if (run.status === "cancelling") return "Stopping…";
  if (!run.entries?.length) return "Starting agent…";
  const { items } = foldRun(run.entries);
  const tools = items.filter((item) => item.type === "tool");
  const active = [...tools]
    .reverse()
    .find((t) => (t.status === "in_progress" || t.status === "pending") && t.title?.trim());
  if (active) {
    const title = active.title.trim().replace(/\s+/g, " ");
    return title.length > 72 ? `${title.slice(0, 71)}…` : title;
  }
  if (tools.length > 0) {
    const edits = tools.filter((t) => t.tool === "edit").length;
    const cmds = tools.filter((t) => t.tool === "execute").length;
    const parts = [`${tools.length} ${tools.length === 1 ? "step" : "steps"}`];
    if (edits > 0) parts.push(`${edits} ${edits === 1 ? "edit" : "edits"}`);
    if (cmds > 0) parts.push(`${cmds} ${cmds === 1 ? "command" : "commands"}`);
    return parts.join(" · ");
  }
  if (items.some((i) => i.type === "message")) return "Writing response…";
  const hasThought = items.some((i) => i.type === "thought");
  return hasThought ? "Reasoning…" : "Starting agent…";
}

function prNumFromUrl(url) {
  const m = /\/pull\/(\d+)/.exec(url ?? "");
  return m ? Number(m[1]) : null;
}

// End-to-end engineering lifecycle model for a pipeline (`Issue -> PR -> Merge` or `PR Review ->
// Merge`). Tells the engineer exactly which milestone they are in, what is happening right now,
// and what action comes next — replacing the flat full-width "Working" / "Completed" bar.
export function lifecycleSummary(
  pipeline,
  { thread = null, liveRun = null, postFixReview = null, hubItem = null } = {},
) {
  const stages = pipeline.stages ?? [];
  const isReadOnlyPr = pipeline.kind === "pullRequest" && !pipeline.writablePr;
  const isWritablePr = pipeline.kind === "pullRequest" && Boolean(pipeline.writablePr);
  const pr = thread?.pullRequest ?? null;
  const prNumber =
    prNumFromUrl(pr?.url) ?? (pipeline.kind === "pullRequest" ? pipeline.number : null);
  const prOpen = pr?.state === "open";
  const prMerged = pr?.state === "merged";
  const prClosed = pr?.state === "closed";
  const prDraft = pr ? pr.isDraft !== false : false;
  const threadApplied = !pr && thread?.state === "applied";
  const threadDiscarded = !pr && thread?.state === "discarded";
  const ahead = Boolean(prOpen && pr?.lastPushed && thread?.tip && pr.lastPushed !== thread.tip);
  const currentStage = stages[pipeline.currentStage] ?? null;
  const failedStage = stages.find((stage) => stage.status === "failed") ?? currentStage;
  const stageLabel = currentStage
    ? `Stage ${pipeline.currentStage + 1}/${stages.length} · ${currentStage.label}`
    : null;
  const liveText = liveRun ? liveRunActivity(liveRun) : null;
  const postFixLive = Boolean(
    postFixReview?.live || postFixReview?.stages?.some((stage) => isLive(stage)),
  );
  const postFixOutcome =
    postFixReview && !postFixLive
      ? (postFixReview.outcome ??
        (postFixReview.stages?.length ? reviewOutcome(postFixReview) : null))
      : null;
  const postFixFailed = postFixOutcome?.tone === "failed";
  const postFixStopped = postFixOutcome?.icon === "stopped";
  const postFixFindings = postFixReview?.findings?.length ?? postFixReview?.findingsCount ?? 0;
  const isFollowUpLive = Boolean(liveRun) && !postFixLive && pipeline.status !== "running";

  const facts = [];
  if (stageLabel && pipeline.status === "running") {
    facts.push({ label: stageLabel, tone: "busy" });
  }
  const found = pipeline.findings?.length ?? 0;
  if (found > 0) {
    facts.push({ label: `${found} ${found === 1 ? "finding" : "findings"}`, tone: "attention" });
  }
  if (prNumber) {
    const draftSuffix = pr && prDraft && prOpen ? " · draft" : "";
    facts.push({ label: `PR #${prNumber}${draftSuffix}`, tone: prMerged ? "done" : "idle" });
  }

  if (isReadOnlyPr) {
    let reviewState = "upcoming";
    let reviewDetail = "";
    let headline = "Reviewing pull request";
    let tone = "busy";
    let activity = liveText ?? stageLabel ?? "Inspecting pull request diff";
    if (prMerged || prClosed) {
      reviewState = pipeline.prReviewSubmitted ? "done" : "upcoming";
      reviewDetail = pipeline.prReviewSubmitted ? "Submitted" : "";
      headline = prMerged ? "PR merged" : "PR closed on GitHub";
      tone = prMerged ? "done" : "idle";
      activity = prMerged
        ? "Lifecycle complete"
        : "This PR was closed on GitHub; clean up the worktree when ready";
    } else if (pipeline.status === "failed") {
      reviewState = "failed";
      reviewDetail = "Failed";
      headline = "PR review failed";
      tone = "failed";
      activity = "Retry the failed stage or discard";
    } else if (pipeline.status === "stopped") {
      reviewState = "attention";
      reviewDetail = "Stopped";
      headline = "PR review stopped";
      tone = "attention";
      activity = "Retry to continue reviewing";
    } else if (pipeline.status === "running") {
      reviewState = "active";
      reviewDetail = currentStage?.label ?? "Auditing";
    } else if (pipeline.prReviewSubmitted) {
      reviewState = "done";
      reviewDetail = "Submitted";
      headline = "Review submitted · PR open";
      tone = "idle";
      activity = "Waiting for PR to be merged on GitHub";
    } else {
      reviewState = "attention";
      reviewDetail = "Submit review";
      headline = "Ready to submit PR review";
      tone = "attention";
      activity =
        found > 0
          ? `${found} finding${found === 1 ? "" : "s"} ready — pick comments & submit`
          : "No blocking findings — submit approval or comment";
    }
    const mergeState = prMerged
      ? "done"
      : prClosed
        ? "failed"
        : reviewState === "done"
          ? "attention"
          : "upcoming";
    return {
      tone,
      headline,
      activity,
      facts,
      steps: [
        { id: "prOpen", label: "PR Open", state: "done", detail: prNumber ? `#${prNumber}` : "" },
        { id: "review", label: "Review", state: reviewState, detail: reviewDetail },
        {
          id: "merge",
          label: "Merge",
          state: mergeState,
          detail: prMerged
            ? "Merged"
            : prClosed
              ? "Closed"
              : reviewState === "done"
                ? "Open on GitHub"
                : "",
        },
      ],
    };
  }

  // Issue -> PR -> Review & CI -> Merge (also covers writable Fix PR runs).
  const hasPr = Boolean(pr) || isWritablePr;
  let implState = "done";
  let implDetail = "Ready";
  if (pipeline.status === "failed") {
    implState = "failed";
    implDetail = "Failed";
  } else if (pipeline.status === "stopped") {
    implState = "attention";
    implDetail = "Stopped";
  } else if (pipeline.status === "awaitingGate") {
    implState = "attention";
    implDetail = "Plan Gate";
  } else if (pipeline.status === "needsDecision") {
    implState = "attention";
    implDetail = "Needs decision";
  } else if (pipeline.status === "running" || (isFollowUpLive && !hasPr)) {
    implState = "active";
    implDetail = isFollowUpLive ? "Follow-up" : (currentStage?.label ?? "Working");
  } else if (threadApplied) {
    implDetail = "Applied locally";
  } else if (threadDiscarded) {
    implState = "attention";
    implDetail = "Discarded";
  }

  let openPrState = "upcoming";
  let openPrDetail = "";
  if (hasPr) {
    openPrState = "done";
    openPrDetail = prNumber ? `#${prNumber}` : "Open";
  } else if (implState === "done" && !threadApplied && !threadDiscarded) {
    if (postFixLive) {
      openPrState = "active";
      openPrDetail = "Pre-PR review";
    } else if (postFixFailed) {
      openPrState = "failed";
      openPrDetail = "Review failed";
    } else {
      openPrState = "attention";
      openPrDetail = "Open draft PR";
    }
  }

  const hasConflicts = String(hubItem?.mergeable ?? "").toUpperCase() === "CONFLICTING";
  const checks = hubItem?.checks ?? [];
  const hasFailingCi =
    hubItem?.checksState === "failing" ||
    checks.some((c) => {
      const conc = String(c?.conclusion ?? "").toUpperCase();
      return (
        conc === "FAILURE" ||
        conc === "TIMED_OUT" ||
        conc === "CANCELLED" ||
        conc === "STARTUP_FAILURE"
      );
    });
  const hasRunningCi =
    hubItem?.checksState === "pending" ||
    checks.some((c) => {
      const st = String(c?.status ?? "").toUpperCase();
      return st === "IN_PROGRESS" || st === "QUEUED" || st === "PENDING";
    });

  let reviewCiState = "upcoming";
  let reviewCiDetail = "";
  if (hasPr && implState === "done") {
    if (prMerged) {
      reviewCiState = "done";
      reviewCiDetail = "Passed";
    } else if (prClosed) {
      reviewCiState = "done";
      reviewCiDetail = "Closed";
    } else if (isFollowUpLive) {
      reviewCiState = "active";
      reviewCiDetail = "Follow-up";
    } else if (postFixLive) {
      reviewCiState = "active";
      reviewCiDetail = "Final review";
    } else if (postFixFailed) {
      reviewCiState = "failed";
      reviewCiDetail = "Review failed";
    } else if (postFixStopped) {
      reviewCiState = "attention";
      reviewCiDetail = "Review stopped";
    } else if (postFixFindings > 0) {
      reviewCiState = "attention";
      reviewCiDetail = `${postFixFindings} ${postFixFindings === 1 ? "finding" : "findings"}`;
    } else if (ahead) {
      reviewCiState = "attention";
      reviewCiDetail = "Review & push";
    } else if (hasConflicts) {
      reviewCiState = "failed";
      reviewCiDetail = "Conflicts";
    } else if (hasFailingCi) {
      reviewCiState = "failed";
      reviewCiDetail = "CI failing";
    } else if (pr && prDraft) {
      reviewCiState = "attention";
      reviewCiDetail = "Draft PR";
    } else if (hubItem?.reviewDecision === "CHANGES_REQUESTED") {
      reviewCiState = "attention";
      reviewCiDetail = "Changes requested";
    } else if (hasRunningCi) {
      reviewCiState = "active";
      reviewCiDetail = "CI running";
    } else if (prOpen || isWritablePr) {
      reviewCiState = "done";
      reviewCiDetail = "Ready";
    }
  }

  let mergeState = "upcoming";
  let mergeDetail = "";
  if (prMerged) {
    mergeState = "done";
    mergeDetail = "Merged";
  } else if (prClosed) {
    mergeState = "failed";
    mergeDetail = "Closed";
  } else if (reviewCiState === "done" && (prOpen || isWritablePr)) {
    mergeState = "attention";
    mergeDetail = "Ready to merge";
  }

  let tone = "idle";
  let headline = isWritablePr ? "Pull request open" : "Work item ready";
  let activity = liveText ?? "";

  if (implState === "failed") {
    tone = "failed";
    headline = `${failedStage?.label ?? "Stage"} failed`;
    activity = "Inspect the error and retry or discard";
  } else if (pipeline.status === "awaitingGate") {
    tone = "attention";
    headline = "Waiting for Plan Gate approval";
    activity = "Review the architecture plan and approve to start coding";
  } else if (pipeline.status === "needsDecision") {
    tone = "attention";
    headline = "Needs your decision";
    activity = "Answer the agent's question below to continue";
  } else if (threadDiscarded) {
    tone = "idle";
    headline = "Worktree discarded";
    activity = "Changes were discarded; delete this item or re-run from Triage";
  } else if (threadApplied) {
    tone = "done";
    headline = "Applied to local working tree";
    activity = "Changes were applied locally without opening a PR";
  } else if (implState === "attention") {
    tone = "attention";
    headline = "Pipeline stopped";
    activity = "Retry to resume or discard";
  } else if (implState === "active") {
    tone = "busy";
    headline = isFollowUpLive
      ? "Running follow-up turn"
      : currentStage
        ? `${currentStage.label} (${pipeline.currentStage + 1}/${stages.length})`
        : isWritablePr
          ? "Fixing pull request"
          : "Implementing issue";
    activity = liveText ?? "Working in isolated worktree…";
  } else if (openPrState === "active") {
    tone = "busy";
    headline = "Running pre-PR review";
    activity = liveText ?? "Reviewing changes before opening a draft PR";
  } else if (openPrState === "failed") {
    tone = "failed";
    headline = "Pre-PR review failed";
    activity = "Inspect the review error or open a draft PR";
  } else if (openPrState === "attention") {
    tone = "attention";
    headline = "Ready to open draft PR";
    activity = "Run an optional pre-PR Review or click Open PR to push a draft PR";
  } else if (prMerged) {
    tone = "done";
    headline = "PR merged";
    activity = "Lifecycle complete";
  } else if (prClosed) {
    tone = "attention";
    headline = `PR #${prNumber ?? ""} closed on GitHub`.trim();
    activity = ahead
      ? "Local unpushed commits were kept — apply locally or clean up worktree"
      : "Closed without merging — clean up the worktree when ready";
  } else if (reviewCiState === "active") {
    tone = "busy";
    headline = isFollowUpLive
      ? "Running follow-up turn"
      : postFixLive
        ? "Running final review"
        : "CI checks running";
    activity = isFollowUpLive
      ? (liveText ?? "Applying follow-up instructions…")
      : postFixLive
        ? (liveText ?? "Reviewing changes before pushing")
        : "Waiting for GitHub Actions checks to finish";
  } else if (reviewCiState === "failed") {
    tone = "failed";
    headline = postFixFailed
      ? "Final review failed"
      : hasConflicts
        ? "PR has merge conflicts"
        : "CI checks failing";
    activity = postFixFailed
      ? "Inspect the review error or re-run Final Review"
      : hasConflicts
        ? "Resolve conflicts with base branch before merging"
        : "Fix failing CI checks and push updates";
  } else if (postFixStopped) {
    tone = "attention";
    headline = "Final review stopped";
    activity = "Re-run Final Review or push updates to the PR";
  } else if (postFixFindings > 0) {
    tone = "attention";
    headline = `Final review found ${postFixFindings} ${postFixFindings === 1 ? "issue" : "issues"}`;
    activity = "Fix findings below before pushing or marking ready";
  } else if (ahead) {
    tone = "attention";
    headline = "Unpushed fixes ready to review & push";
    activity = "Run Final Review or click Push Updates to update the PR";
  } else if (reviewCiState === "attention") {
    tone = "attention";
    headline = pr && prDraft ? "Draft PR open — review & mark ready" : "PR awaiting review fixes";
    activity =
      pr && prDraft
        ? "Complete review and click Mark Ready to trigger CI"
        : "Address review feedback and push updates";
  } else if (mergeState === "attention") {
    tone = "done";
    headline = `PR #${prNumber ?? ""} ready to merge`.trim();
    activity = "Click Merge to complete the lifecycle and remove from Postil";
  }

  return {
    tone,
    headline,
    activity,
    facts,
    steps: [
      { id: "triage", label: "Triage", state: "done", detail: "" },
      {
        id: "implement",
        label: isWritablePr ? "Fix" : "Implement",
        state: implState,
        detail: implDetail,
      },
      { id: "openPr", label: "Open PR", state: openPrState, detail: openPrDetail },
      { id: "reviewCi", label: "Review & CI", state: reviewCiState, detail: reviewCiDetail },
      { id: "merge", label: "Merge", state: mergeState, detail: mergeDetail },
    ],
  };
}
