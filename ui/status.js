// What each note's card and detail show of the run it went to: its status, what the agent
// said about it, and the steps of the run that concern it. Plain functions of a note and a run
// view (`GET api/run`, src/run/log.rs `RunView`), kept apart from the document so `node --test`
// runs them.

import { countText } from "./dom.js";
import { covers } from "./note-place.js";
import { diffStats } from "./line-diff.js";
import { foldRun } from "./run-fold.js";
import { evidence } from "./run-checks.js";
import {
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
import {
  agentSaid,
  endReason,
  escapeRegExp,
  replyText,
  reportOf,
  runFailure,
} from "./run-reply.js";
import { reviewKey, reviewOutcome, WAITS_FOR_YOU } from "./run-review.js";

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

// The files a run's tool calls have changed so far, each once.
export function changedPaths(run) {
  const paths = foldRun(run.entries ?? [])
    .items.filter((item) => item.type === "tool")
    .flatMap((tool) => tool.output.filter((part) => part.type === "diff").map((part) => part.path));
  return [...new Set(paths)];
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

// What a follow-up box says while the run's agent is not started in its repository (OpenCode
// where it would run the repository's code; src/run/start.rs), or null. A follow-up goes to
// the same agent, refused too until the engineer fixes the cause, which can be theirs (their
// OpenCode configuration) or the worktree's: the box stays open, and says so (issue #381).
export function notStartedWarning(run) {
  if (!run?.entries?.some((entry) => entry.kind === "agentNotStarted")) return null;
  return `${run.agent} is not started in this repository: a follow-up is refused too until that is fixed. Fix it and send again, or start a new run with another agent.`;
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
    turn.effort ?? null,
    turn.review ?? null,
    turn.followUp ?? null,
    turn.followUp ? freshAgent(turn) : null,
    turn.sessionNotice ?? null,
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

// What a turn of a thread of several says above itself in its dialog's Conversation, so each
// reply can be told from the others (issue #263): who asked it and in which run. A follow-up is
// the engineer's words ("You · R2"); the turn the thread started from names its notes
// ("Notes N1 N3 · R1") or the prompt it was given. Null for a turn started from neither.
export function turnLabel(turn) {
  if (turn.followUp) return `You · ${turn.id}`;

  const notes = turn.notes ?? [];
  if (notes.length)
    return `${notes.length === 1 ? "Note" : "Notes"} ${notes.join(" ")} · ${turn.id}`;

  return turn.prompt ? `Prompt · ${turn.id}` : null;
}

// Whether `item`, one of a run's `foldRun` items, is a step: a call of a tool. Every count of a
// run's steps is of these, in the Hub, the Runs view and the run's dialog alike.
export const isStep = (item) => item.type === "tool";

// Whether `item` is listed in the Steps tab of its run's dialog, where what the agent thought and
// what it asked stand between the steps: all but the agent's messages and, while the run goes on
// (`live`), a permission or a question not answered yet, which shows above the tabs.
export function isListed(item, live) {
  if (item.type === "message") return false;
  const asking = item.type === "permission" || item.type === "question";
  return !(live && asking && item.answer === undefined);
}

// What the top of a run's dialog and of its Runs detail says before anything else, as a pull
// request's page on GitHub leads with its checks and its merge box (owner, 2026-12-09): how the
// run stands, how far it got, and what came of it, so nobody scrolls past every step to learn
// it. `run` is the turn shown (the thread's latest), `review` its thread's review
// (`reviewOf`) or null. `thread`, the thread's turns with `run` last, is the dialog's: its steps
// (`isStep`) are counted over them all, as its Steps tab counts them, and say how many turns they
// are in when more than one (issue #263). Without it, the Runs view's, they are `run`'s. Returns
// `{ tone, text, progress, facts }`: `tone` and `text` as `statusLine` gives them; `progress`
// the bar's fill from 0 to 1, or null while a live run has no plan to measure by; `facts`
// each a `{ label, tone }`, for its plan, its steps, its checks and its review, each only when
// it has one; and `failure`, why a failed run failed (`runFailure`), null for any other.
export function runSummary(run, review = null, thread = null) {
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

  let count = 0;
  let failed = 0;
  for (const turn of thread ?? [run]) {
    const going = isLive(turn);
    const steps = (turn === run ? items : foldRun(turn.entries).items).filter(isStep);
    count += steps.length;
    failed += steps.filter((step) => toolRow(step, going).state === "failed").length;
  }

  if (count) {
    let steps = countText(count, "step");
    if (thread && thread.length > 1) steps += ` in ${thread.length} turns`;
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
  const failure = run.status === "failed" ? runFailure(run) : null;

  return { tone, text, progress, facts, failure };
}

// The fact that sums up checks `rows` (run-checks.js, `evidence`): how many passed and how many did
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
  const outcome = reviewOutcome(review);
  const waits = outcome === WAITS_FOR_YOU;
  const found = review.findings.length;
  if (found === 0) {
    if (waits) return { label: "Review · waits for you", tone: "attention" };
    if (live) return { label: "Review under way", tone: "busy" };
    if (outcome.tone === "failed") return { label: "Review · failed", tone: "failed" };
    if (outcome.label === "Stopped") return { label: "Review · stopped", tone: "attention" };
    if (outcome.label === "Unreadable") return { label: "Review · unreadable", tone: "attention" };

    return { label: "Review · nothing found", tone: "done" };
  }

  const words = (word) => review.findings.filter((finding) => finding.verdict.word === word).length;
  const accepted = words("accepted");
  const rejected = words("rejected");
  const parts = [countText(found, "finding")];
  if (accepted) parts.push(`${accepted} accepted`);
  if (rejected) parts.push(`${rejected} rejected`);

  if (waits) parts.push("waits for you");

  const { tone } = outcome;

  return {
    label: `Review · ${parts.join(", ")}`,
    tone: ["busy", "done"].includes(tone) ? tone : "attention",
  };
}

// The step `run` is at, or undefined between two.
function stepUnderWay(run) {
  return foldRun(run?.entries ?? []).items.findLast(
    (item) =>
      item.type === "tool" &&
      (item.status === "in_progress" || item.status === "pending") &&
      item.title?.trim(),
  );
}

const DOING = {
  read: "Reading files…",
  edit: "Editing files…",
  delete: "Deleting files…",
  move: "Moving files…",
  search: "Searching…",
  execute: "Running a command…",
  think: "Thinking…",
  fetch: "Fetching…",
};

// What a live run does now, in a word or two, for a card with its steps under it: those say which
// command or file it is at (`liveRunActivity` names it, where nothing else does).
export function liveRunDoing(run) {
  const step = run?.status === "running" ? stepUnderWay(run) : null;

  return step ? (DOING[step.tool] ?? "Working…") : liveRunActivity(run);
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
  const active = stepUnderWay(run);
  if (active) {
    const title = active.title.trim().replace(/\s+/g, " ");

    return title.length > 72 ? `${title.slice(0, 71)}…` : title;
  }

  if (tools.length > 0) {
    const edits = tools.filter((t) => t.tool === "edit").length;
    const cmds = tools.filter((t) => t.tool === "execute").length;
    const parts = [countText(tools.length, "step")];
    if (edits > 0) parts.push(countText(edits, "edit"));
    if (cmds > 0) parts.push(countText(cmds, "command"));

    return parts.join(" · ");
  }

  if (items.some((i) => i.type === "message")) return "Writing response…";

  const hasThought = items.some((i) => i.type === "thought");

  return hasThought ? "Reasoning…" : "Starting agent…";
}
