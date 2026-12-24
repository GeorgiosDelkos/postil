// The rules of the send step and the run panel, apart from the document so `node --test`
// runs them. A run comes from `GET api/run` (src/run/log.rs, `RunView`): its entries are the
// lines of its log, append-only, and the panel folds them into what it shows.

import { diffStats } from "./line-diff.js";

// The notes ticked when the send step opens: the open change notes whose lines are still in
// their file. A sent note can be sent again, and an outdated one is offered, but both are left
// for the engineer to tick.
export function sendable(notes) {
  return notes
    .filter((note) => waitsToSend(note) && note.anchor === "found")
    .map((note) => note.id);
}

// Whether a note is a question, answered by an agent that only reads, in a thread of its own
// (src/notes.rs, "Asks"). An ask is never sent with change notes: the server refuses it.
export function isAsk(note) {
  return note.intent === "ask";
}

// Whether a note is a change still to be sent: what the send step's counts count.
export function waitsToSend(note) {
  return isOpen(note) && !isAsk(note);
}

// Whether a note is still to be sent. `state` is `{ kind: "open" }`,
// `{ kind: "sent", run: "R1" }` or `{ kind: "resolved", run: "R1" }`, a resolved note's run
// left out when it was never sent (src/notes.rs).
export function isOpen(note) {
  return note.state.kind === "open";
}

// Whether the engineer marked the note done.
export function isResolved(note) {
  return note.state.kind === "resolved";
}

// The run a note was sent in, or null. A resolved note keeps the run it was sent in last.
export function sentIn(note) {
  return note.state.run ?? null;
}

// What deleting `note`, one of `notes`, deletes besides it, for its confirmation: "" for
// nothing, "unapplied work" when it is the last note of a thread with commits nobody applied or
// pushed (src/run/ending.rs, `delete_runs_without_notes`), and "any unapplied work" when the
// thread was not read yet. `thread` is the record of the thread that starts with the run the
// note was sent in, null for none, undefined when not read; `sent` the ids of the notes that
// run was sent, when read; `live` whether a run of the thread is under way, which keeps it.
// The delete is told what was said, and deletes no work it was not said of.
export function workDeletedWith(note, notes, { thread, sent = [], live = false }) {
  const run = sentIn(note);
  if (run === null || isAsk(note) || live) return "";

  const keeps = (other) => sentIn(other) === run || sent.includes(other.id);
  if (notes.some((other) => other.id !== note.id && keeps(other))) return "";
  if (thread === undefined) return "any unapplied work";
  if (thread === null || (thread.state !== "open" && thread.state !== "evicted")) return "";

  const kept = thread.tip !== thread.fork && thread.pullRequest?.lastPushed !== thread.tip;

  return kept ? "unapplied work" : "";
}

// The open question, if any: the one the engineer is asked to answer.
export function openQuestion(items) {
  return items.findLast((item) => item.type === "question" && item.answer === undefined) ?? null;
}

// The open permission request, if any: the one the keys answer. The oldest when an agent has
// several open at once, the one the Run tab lists first.
export function openPermission(items) {
  return items.find((item) => item.type === "permission" && item.answer === undefined) ?? null;
}

// Whether the agent has not yet reported a tool call finished.
function underWay(tool) {
  return tool.status === "pending" || tool.status === "in_progress";
}

// The permission key a keydown means: "a", "A" (Shift-a) or "r", or null. The character
// decides, so every keyboard layout answers with the keys the buttons show, but its case does
// not: with Caps Lock on, `a` types "A", which must not allow always; only Shift does. A held
// key answers once.
export function permissionKey(event) {
  if (event.metaKey || event.ctrlKey || event.altKey || event.repeat) return null;

  const key = event.key.toLowerCase();
  if (key === "a") return event.shiftKey ? "A" : "a";
  if (key === "r" && !event.shiftKey) return "r";

  return null;
}

// Which key answers with which option: `a` allows once, `A` (Shift-a) always, `r` rejects.
// "Always" is offered only when the agent offers it (docs/design.md, "ACP integration"); a
// reject falls back to "reject always" when the agent offers no plain reject.
export function permissionKeys(options) {
  const first = (kind) => options.find((option) => option.kind === kind)?.id;
  const keys = new Map();
  const allow = first("allow_once");
  const always = first("allow_always");
  const reject = first("reject_once") ?? first("reject_always");
  if (allow !== undefined) keys.set("a", allow);
  if (always !== undefined) keys.set("A", always);
  if (reject !== undefined) keys.set("r", reject);

  return keys;
}

// The key shown on an option's button, or "" for one no key answers.
export function keyFor(keys, optionId) {
  for (const [key, id] of keys) {
    if (id === optionId) return key === "A" ? "⇧a" : key;
  }
  return "";
}

const VERBS = {
  read: "read",
  edit: "edit",
  delete: "delete",
  move: "move",
  search: "search",
  execute: "run",
  think: "think",
  fetch: "fetch",
  switch_mode: "mode",
  other: "tool",
};

// Whether a tool call acts on a file, which then names it: its title only repeats the file,
// where a command's or a search's title is what it ran.
const FILE_TOOLS = new Set(["read", "edit", "delete", "move"]);
export function onFile(tool) {
  return FILE_TOOLS.has(tool.tool);
}

// A step's key in its run, by which the run dialog opens it (`{ kind: "step", id, key }`):
// `item` is one of the run's folded items, `index` its place among them. A tool call and a
// permission request keep theirs as the run grows; any other item is known by its place.
export function stepKey(item, index) {
  if (item.type === "tool") return `tool:${item.id}`;
  if (item.type === "permission") return `permission:${item.request}`;
  return `${item.type}:${index}`;
}

// A tool call as one row: a verb, what it acts on, and its state on the right. A file tool
// names its first file; a command or a search names its title, which the agent writes. A
// call the agent never finished is running only while the run is `live`.
export function toolRow(tool, live) {
  const verb = VERBS[tool.tool] ?? "tool";
  const place = tool.places[0];
  const target = onFile(tool) && place ? place.path : tool.title;
  let state;
  // Grok ends a command that exits non-zero as completed, with the code alone saying it
  // failed (src/run/log.rs, `exit_of`).
  if (tool.status === "failed" || (tool.exit ?? 0) !== 0) state = "failed";
  else if (tool.status === "completed") {
    const stats = diffStats(tool.output);
    state = stats ? `+${stats.added} -${stats.removed}` : "done";
  } else state = live ? "" : "unfinished";

  const running = live && underWay(tool);

  return { verb, target, state, running };
}

// The mark a compact list shows for a tool call's row (`toolRow`): under way, failed, or done.
export function toolMark(row) {
  if (row.running) return "…";
  return row.state === "failed" ? "×" : "✓";
}

const REASONS = {
  end_turn: "Done",
  cancelled: "Stopped",
  max_tokens: "Stopped: out of tokens",
  max_turn_requests: "Stopped: too many steps",
  refusal: "The agent refused",
};

// The run's state in words, and its tone for the dot beside it: `busy`, `attention`,
// `done`, `failed`, or `idle`.
export function statusLine(run) {
  switch (run.status) {
    case "starting":
      return { text: `Starting ${run.agent}…`, tone: "busy" };
    case "running":
      return { text: "Working", tone: "busy" };
    case "waiting":
      return { text: "Needs you", tone: "attention" };
    case "cancelling":
      return { text: "Stopping…", tone: "busy" };
    case "ended": {
      const reason = run.entries.findLast((entry) => entry.kind === "ended")?.reason;
      return { text: REASONS[reason] ?? "Ended", tone: reason === "end_turn" ? "done" : "idle" };
    }
    case "failed":
      return { text: "Failed", tone: "failed" };
    default:
      return {
        text: "Unfinished: Postil crashed during it, or another window runs it",
        tone: "idle",
      };
  }
}

// A run's status as a status icon's kind (dom.js, `statusIcon`).
export function iconKind(run) {
  const { tone } = statusLine(run);
  const kinds = { busy: "working", attention: "needs", done: "addressed", failed: "failed" };
  return kinds[tone] ?? "stopped";
}

// A run's status in a word or two: statusLine's text, short enough for a card.
export function statusWord(run) {
  return run.status === "unfinished" ? "Unfinished" : statusLine(run).text;
}

// How full the context window of the agent session behind `context` is (an entry of
// `GET api/run/contexts`, src/run.rs `Runner::contexts`): `{ percent, high, used, size }`,
// `high` from `CONTEXT_HIGH` percent on, or null when the agent never said or the session is
// gone. Postil only shows it: a full window is not handed over to a fresh session yet
// (docs/design.md, "Context window").
export const CONTEXT_HIGH = 80;
export function contextFill(context) {
  const used = Number(context?.used);
  const size = Number(context?.size);
  if (!Number.isFinite(used) || !Number.isFinite(size) || size <= 0 || used < 0) return null;

  const percent = Math.min(100, Math.round((used / size) * 100));

  return { percent, high: percent >= CONTEXT_HIGH, used, size };
}

// Whether the run is still going: it can be stopped, and no other can start.
export function isLive(run) {
  return ["starting", "running", "waiting", "cancelling"].includes(run?.status);
}

// Whether the run took a snapshot before it started, so its changes can be shown: a run
// that only reads, or whose snapshot failed, has no changes view.
export function hasBeforeSnapshot(run) {
  return Boolean(
    run?.entries?.some((entry) => entry.kind === "snapshot" && entry.point === "before"),
  );
}

// Which Stop button the tray header shows: the live run's id, or null when there is none.
// The button is built again only when this changes, not on every update of the run: a press
// and a release on two different nodes is no click, so a Stop rebuilt as the agent writes
// would miss the engineer's click. A stopping run gets its own, which offers Force stop at
// one click: Stop asks once more (issue #364), and it is the confirmed Stop that changes it.
export function stopKey(run) {
  if (!isLive(run)) return null;

  return run.status === "cancelling" ? `${run.id}:stopping` : run.id;
}

// What Escape does in the window, when no dialog is open and the welcome screen is hidden:
// it closes or clears the nearest thing on screen, and stops the run only when nothing else
// is left. Focus mode gives way first, as what it hides cannot be seen. The changes view
// covers the file, so it closes before the file's selection clears. Its own handler takes
// Escape while it has the focus; this is for when the focus is elsewhere.
// `page` says what is open: `{ focusMode, composer, send, changes, selection, live }`, each a
// boolean. Returns the action's name, or null.
export function escapeAction({
  focusMode,
  composer,
  send,
  changes,
  changeMap,
  selection,
  live,
  typing = false,
}) {
  if (focusMode && !composer) return "leave-focus";
  if (composer) return "close-composer";
  if (send) return "close-send";
  // In another text box (the map's search or question; one in the changes view counts as the
  // view's, see page-keys.js), Escape dismisses that: it must not close the changes view beside it,
  // clear what is selected behind it, leave the map, or stop the agent without asking.
  if (typing) return null;
  if (changes) return "close-changes";
  // The change map's own esc: back to the repository's map, before a run would be stopped.
  if (changeMap) return "leave-change-map";
  if (selection) return "clear-selection";
  if (live) return "stop";

  return null;
}

// Seconds as `m:ss`, or `h:mm:ss` from an hour on.
export function elapsed(seconds) {
  const s = Math.max(0, Math.floor(seconds));
  const pad = (n) => String(n).padStart(2, "0");
  const hours = Math.floor(s / 3600);
  const minutes = Math.floor((s % 3600) / 60);

  return hours > 0 ? `${hours}:${pad(minutes)}:${pad(s % 60)}` : `${minutes}:${pad(s % 60)}`;
}

// The prompt's lines, each with its kind for coloring: a note's heading (`[N1] path:3`), a
// quoted line of code, the line that says the code moved, or text. The format is
// src/notes.rs, `prompt`.
export function promptLines(text) {
  return text
    .replace(/\n$/, "")
    .split("\n")
    .map((line) => {
      if (/^\[N\d+\] /.test(line)) return { kind: "heading", text: line };
      if (line.startsWith("> ")) return { kind: "quote", text: line };

      // The sentences src/notes.rs `prompt` writes under a note whose target is gone.
      if (line === "(These lines are no longer in the file; they were:)")
        return { kind: "lost", text: line };
      if (/^\(This (file|folder) is no longer in the repository\.\)$/.test(line))
        return { kind: "lost", text: line };

      return { kind: "text", text: line };
    });
}
