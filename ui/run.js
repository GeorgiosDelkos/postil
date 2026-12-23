// The rules of the send step and the run panel, apart from the document so `node --test`
// runs them. A run comes from `GET api/run` (src/run/log.rs, `RunView`): its entries are the
// lines of its log, append-only, and the panel folds them into what it shows.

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

// Folds a run's entries into what the panel shows: the latest plan, and the items in the
// order they happened. Consecutive message parts form one message, and so do thought parts;
// a tool call's changes are applied to the call; an answer is set on its request.
// Folds are kept per entries list: the page folds a run on every draw, for every note sent
// in it, and a run's entries list is replaced, not changed, when it grows. The result must not
// be changed by its callers.
const folds = new WeakMap();

// Maps an extended entries array back to the prefix array it was built from via `appendEntries`,
// so `startsWith` can verify incremental extensions in O(1) instead of scanning all elements.
const entryParents = new WeakMap();

export function appendEntries(base, added) {
  if (added.length === 0) return base;

  const next = base.concat(added);

  // Truncate the parent chain at depth 8 (matching `startsWith`'s hop bound) so older
  // intermediate arrays are not pinned in memory for the lifetime of the run.
  let node = base;
  for (let hops = 0; node && hops < 7; hops += 1) node = entryParents.get(node);
  if (node) entryParents.delete(node);
  entryParents.set(next, base);

  return next;
}

// Recent fold states kept for incremental extension: up to 3 live runs can stream side by
// side, so a single slot would evict one run on every chunk of another and fall back to O(N^2)
// full re-folds.
const MAX_RECENT_FOLDS = 8;
const recentFolds = [];

export function foldRun(entries) {
  let fold = folds.get(entries);
  if (!fold) {
    let base = null;
    for (let i = recentFolds.length - 1; i >= 0; i -= 1) {
      if (startsWith(entries, recentFolds[i].entries)) {
        base = recentFolds[i];
        recentFolds.splice(i, 1);
        break;
      }
    }

    const next = foldMore(base ?? emptyFold(), entries);
    recentFolds.push(next);
    if (recentFolds.length > MAX_RECENT_FOLDS) recentFolds.shift();
    fold = { plan: next.plan, items: next.items, completedEdits: next.completedEdits };
    folds.set(entries, fold);
  }
  return fold;
}

// Whether `entries` begins with every entry of `prefix`, the same objects in the same order.
function startsWith(entries, prefix) {
  const len = prefix.length;
  if (len === 0 || len > entries.length) return false;

  // O(1) fast path when `entries` was extended from `prefix` via `appendEntries`.
  let ancestor = entryParents.get(entries);
  for (let hops = 0; ancestor && hops < 8; hops += 1) {
    if (ancestor === prefix) return true;
    if (ancestor.length < len) break;
    ancestor = entryParents.get(ancestor);
  }

  // Fast reject on endpoints before scanning the full prefix.
  if (entries[0] !== prefix[0] || entries[len - 1] !== prefix[len - 1]) return false;

  for (let i = 1; i < len - 1; i += 1) {
    if (entries[i] !== prefix[i]) return false;
  }

  return true;
}

// The tool kinds that change files: a check that passed before one of these ended is stale,
// and `completedEdits` counts how many have finished.
// An execute call can change files too (a formatter); Postil cannot see into it, so the
// stale state says "an edit after it" and claims no more.
const EDITS = new Set(["edit", "delete", "move"]);

function isCompletedEdit(tool) {
  return tool.status === "completed" && EDITS.has(tool.tool);
}

function emptyFold() {
  return {
    entries: [],
    plan: null,
    items: [],
    completedEdits: 0,
    // Item indices: of each tool call by id, and of each permission request and question by
    // request number.
    tools: new Map(),
    // Item index of each message by the agent's message id.
    messages: new Map(),
    permissions: new Map(),
    // A cancel can log a request's answer before the request itself (src/run/log.rs).
    early: new Map(),
  };
}

// Whether `part`, a later part of the message `open` with steps drawn between the two, goes on
// in its sentence rather than starting a new block: the agent's parts keep their own spaces, so
// text that follows a finished sentence with none is a block of its own. So is a fenced one, which
// is read only where it starts a line. src/run/log.rs (`carries_on`) has the same rule.
function carriesOn(open, part) {
  return !part.startsWith("```") && (!/[.:!?`]$/.test(open) || /^\s/.test(part));
}

// Folds the entries of `entries` after those of `base` into a copy of `base`'s items. The
// maps of `base` are taken over and changed, so `base` must not be extended again; its items
// are not: one is copied before it changes, as a fold already returned must stay as it was
// (`followRun` in app.js compares the fold before an update with the one after).
function foldMore(base, entries) {
  const { tools, messages, permissions, early } = base;
  const shared = base.items.length;
  const items = base.items.slice();
  const copied = new Set();
  const own = (index) => {
    if (index < shared && !copied.has(index)) {
      items[index] = { ...items[index] };
      copied.add(index);
    }
    return items[index];
  };
  let plan = base.plan;
  let completedEdits = base.completedEdits;

  // A part joins the item before it when both are of one type and one message: the agent's
  // message id when it sends one, else parts in a row are one message. A part with the id of
  // an earlier message joins that one across the steps between them, when it carries on
  // mid-sentence: the calls of agents that run in the background land there. A notice that
  // the agent sent something unreadable is no step between parts: the message goes on across
  // it, as `messages` in src/run/log.rs folds it (Grok sends one mid-reply, issue #293).
  const append = (type, text, message) => {
    let before = items.length - 1;
    while (items[before]?.aside) before -= 1;
    const last = items[before];
    let open = last?.type === type && last.message === message ? before : undefined;
    if (open === undefined && message) {
      const earlier = messages.get(message);
      if (earlier !== undefined && carriesOn(items[earlier].text, text)) open = earlier;
    }

    if (open === undefined) {
      open = items.length;
      items.push({ type, text, message });
    } else {
      own(open).text += text;
    }

    if (message) messages.set(message, open);
  };

  // A tool call's final status ends it; `endedAt` is the index of the entry that said so. The
  // items keep the order the calls started in, so this is the only record of the order they
  // ended in: an edit started before a check and finished after it makes the check stale.
  // A call that ended keeps the entry that first said so: one reported again, or completed a
  // second time, after an edit must still read as stale. A status that is not final clears it.
  const ended = (previous, status, at) =>
    status === "completed" || status === "failed" ? (previous ?? at) : null;
  for (let at = base.entries.length; at < entries.length; at += 1) {
    const entry = entries[at];
    switch (entry.kind) {
      case "message":
        append("message", entry.text, entry.message);
        break;
      case "thought":
        append("thought", entry.text);
        break;
      case "tool": {
        // An agent may report the same call twice; the second report replaces the first.
        const known = tools.get(entry.id);
        const tool = {
          type: "tool",
          id: entry.id,
          title: entry.title,
          tool: entry.tool,
          status: entry.status,
          places: entry.places,
          output: entry.output,
          // An execute call's command line and exit code, when the agent reports them
          // (src/run/log.rs).
          command: entry.command ?? null,
          exit: entry.exit ?? null,
          endedAt: ended(known === undefined ? null : items[known].endedAt, entry.status, at),
        };
        if (known === undefined) {
          tools.set(entry.id, items.length);
          items.push(tool);
        } else {
          if (isCompletedEdit(items[known])) completedEdits -= 1;
          items[known] = tool;
        }

        if (isCompletedEdit(tool)) completedEdits += 1;
        break;
      }
      case "toolUpdate": {
        if (!tools.has(entry.id)) {
          // A change to a call the log never started: shown, under its id.
          tools.set(entry.id, items.length);
          items.push({
            type: "tool",
            id: entry.id,
            title: entry.id,
            tool: "other",
            status: "pending",
            places: [],
            output: [],
            command: null,
            exit: null,
            endedAt: null,
          });
        }

        const tool = own(tools.get(entry.id));
        const wasEdit = isCompletedEdit(tool);
        for (const field of ["title", "tool", "status", "places", "output", "command", "exit"]) {
          if (entry[field] !== null && entry[field] !== undefined) tool[field] = entry[field];
        }

        if (entry.status !== null && entry.status !== undefined) {
          tool.endedAt = ended(tool.endedAt, entry.status, at);
        }

        const isEdit = isCompletedEdit(tool);
        if (wasEdit !== isEdit) completedEdits += isEdit ? 1 : -1;
        break;
      }
      case "plan":
        plan = entry.steps;
        break;
      case "permission": {
        const call = tools.get(entry.toolCall);
        permissions.set(entry.request, items.length);
        items.push({
          type: "permission",
          request: entry.request,
          title: entry.title ?? (call === undefined ? null : items[call].title) ?? "A tool call",
          options: entry.options,
          // `undefined` while open; then the chosen option's id, or `null` when cancelled.
          answer: early.get(entry.request),
        });
        break;
      }
      case "question":
        // Numbered with the permission requests (src/acp.rs, "Permission requests").
        permissions.set(entry.request, items.length);
        items.push({
          type: "question",
          request: entry.request,
          message: entry.message,
          fields: entry.fields,
          // `undefined` while open; then `{ content }`, the form's values or `null` for a
          // skip, or `null` when closed unanswered (the run stopped, or the agent withdrew it).
          answer: early.get(entry.request),
        });
        break;
      case "answer": {
        const request = permissions.get(entry.request);
        if (request === undefined) early.set(entry.request, entry.option);
        else own(request).answer = entry.option;
        break;
      }
      case "reply": {
        const question = permissions.get(entry.request);
        if (question !== undefined) own(question).answer = { content: entry.content };
        break;
      }
      case "unreadable":
        items.push({
          type: "notice",
          text: `The agent sent something Postil could not read: ${entry.problem}`,
          aside: true,
        });
        break;
      case "unasked":
        // A call a gate of Postil's would have refused, which the agent ran without asking:
        // its own permission mode or rules let it through (src/run/events.rs).
        items.push({
          type: "notice",
          text: `The agent ran ${entry.call} without asking Postil, so Postil could not refuse it.`,
        });
        break;
      case "reportAsked":
        // Its turn ended well with no report, and Postil asked once more (src/run/events.rs,
        // `ask_for_report`): the run goes on with that turn.
        items.push({
          type: "notice",
          text: `The agent ended its turn with no report (${entry.problem}), so Postil asked it for one.`,
        });
        break;
      case "goOnAsked":
        // The agent ended its turn on a call Postil refused, and Postil asked it to go on
        // without it (src/run/events.rs, `ask_to_go_on`): the run goes on with that turn.
        items.push({
          type: "notice",
          text: `The agent stopped when Postil refused ${entry.refused}, so Postil asked it to go on without it.`,
        });
        break;
      case "failed":
        items.push({ type: "error", text: entry.error });
        break;
      // `started`, `cancelRequested` and `ended` show in the status line.
      default:
        break;
    }
  }

  return { entries, plan, items, completedEdits, tools, messages, permissions, early };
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

// What a turn's checks show (docs/review-assist.md, "Evidence on the run"): each command the
// author's report (src/report.rs) says it ran, against the execute calls the log holds, then
// every other command the turn ran. Pure: `report` is the turn's report or null, `items` its
// folded items (`foldRun`).
//
// A row is `{command, claim, state, item}`: `claim` is what the author says came of it,
// "passed" or "failed", or null for a command it did not name; `item` is the execute call that
// is the evidence, or null. `state` is the log's, never the author's:
// - `failed`: the call failed, or exited non-zero whatever its status (Grok ends such a
//   command as completed). A failure an edit followed is still failed (owner, 2026-11-25).
// - `unfinished`: the call had not ended when the turn did.
// - `stale`: it passed, and an edit, delete or move ended after it.
// - `passed`: it passed, and no such edit ended after it.
// - `not-seen`: no call ran the command the author names.
// A claim is matched by the last execute call whose command equals it once trimmed and with
// its spaces collapsed, and without a command kept (the agent gave none), by its title
// alone or in backticks. Nothing looser: a claim shown as seen must have been run as said.
export function evidence(report, items) {
  const calls = items.filter((item) => item.type === "tool");
  const runs = calls.filter((call) => call.tool === "execute");
  const lastEdit = Math.max(
    -1,
    ...calls
      .filter((call) => EDITS.has(call.tool) && call.status === "completed")
      .map((edit) => edit.endedAt ?? -1),
  );
  const stateOf = (run) => {
    if (run.status === "failed" || (run.exit ?? 0) !== 0) return "failed";
    if (run.status !== "completed" || run.endedAt === null) return "unfinished";
    return lastEdit > run.endedAt ? "stale" : "passed";
  };

  // The forms of each run's command a claim may match, made once: `evidence` runs on every
  // redraw of the dialog and the card.
  const forms = runs.map((run) =>
    run.command === null || run.command === undefined
      ? [spaced(run.title), spaced(run.title).replace(/^`(.*)`$/, "$1")]
      : [spaced(run.command)],
  );
  const claimed = new Set();
  const rows = (report?.checks ?? []).map((check) => {
    const wanted = spaced(check.command);
    const same = runs.filter((_, i) => forms[i].includes(wanted));
    for (const run of same) claimed.add(run);
    const item = same.at(-1) ?? null;
    const state = item ? stateOf(item) : "not-seen";

    return { command: check.command, claim: check.result, state, item };
  });
  for (const run of runs) {
    if (claimed.has(run)) continue;
    rows.push({ command: run.command ?? run.title, claim: null, state: stateOf(run), item: run });
  }

  return rows;
}

const spaced = (text) => text.trim().replace(/\s+/g, " ");

// The evidence states from worst to best, as the run's card ranks them (owner, 2026-11-25).
const WORST_FIRST = ["failed", "not-seen", "stale", "unfinished", "passed"];

// The mark a card shows for each evidence state (the worst of a turn's claimed checks), and
// its tooltip.
export const CHECK_MARKS = {
  failed: "×",
  "not-seen": "?",
  stale: "~",
  unfinished: "…",
  passed: "✓",
};
export const CHECK_TITLES = {
  failed: "A check the agent claims failed in the log",
  "not-seen": "A check the agent claims is not in the log",
  stale: "A check passed, then a file was edited after it",
  unfinished: "A check the agent claims had not ended",
  passed: "Every check the agent claims passed in the log",
};

// What a Checks row says of each evidence state. "An edit after it" rather than "stale": a
// formatter run as a command also changes files, unseen, so the row claims only what the log
// shows.
export const CHECK_WORDS = {
  passed: "passed",
  failed: "failed",
  stale: "passed, an edit after it",
  unfinished: "unfinished",
  "not-seen": "not found in the log",
};

// The worst state among the checks the author claimed, or null when it claimed none: the
// card shows the evidence for what the report says, not for every command the agent tried.
export function worstEvidence(rows) {
  const claimed = rows.filter((row) => row.claim !== null).map((row) => row.state);
  return WORST_FIRST.find((state) => claimed.includes(state)) ?? null;
}

// Lines added and removed by the diffs among `output`, a tool call's output or any list of
// parts, or `null` when it has none. Each diff part is counted once: a run's entries keep their
// objects from fetch to fetch, so streaming frames do not count every finished edit again,
// whatever list the parts come in (status.js, `fileStats`, makes a new one per call).
const countedDiffs = new WeakMap();
export function diffStats(output) {
  let stats = null;
  for (const part of output) {
    if (part.type !== "diff") continue;

    let counted = countedDiffs.get(part);
    if (!counted) {
      counted = { added: 0, removed: 0 };
      for (const line of partLines(part)) {
        if (line.kind === "add") counted.added += 1;
        else if (line.kind === "del") counted.removed += 1;
      }
      countedDiffs.set(part, counted);
    }

    stats ??= { added: 0, removed: 0 };
    stats.added += counted.added;
    stats.removed += counted.removed;
  }
  return stats;
}

// A diff part's lines, computed once per part: a run's entries keep their objects from fetch
// to fetch, and the panel asks again on every update.
const computed = new WeakMap();
export function partLines(part) {
  let lines = computed.get(part);
  if (!lines) {
    lines = diffLines(part.oldText ?? "", part.newText);
    computed.set(part, lines);
  }
  return lines;
}

// The most edits diffLines looks for before it gives up and counts every line as changed.
// Its time grows with the lines times the edits, so this bounds it to a few million steps
// for files of thousands of lines; an agent's edit changes far fewer lines. Arbitrary.
export const MAX_EDITS = 1000;

// A line diff of two texts: each line `same`, `del` or `add`, in order, with the removed
// lines of a change before the added ones. Myers' O((N+M)D) algorithm ("An O(ND) Difference
// Algorithm and Its Variations", 1986), keeping each round's frontier for the walk back, so
// a small change in a large file is cheap where a table of every line pair was not.
export function diffLines(oldText, newText) {
  const before = splitLines(oldText);
  const after = splitLines(newText);
  const n = before.length;
  const m = after.length;
  const offset = n + m + 1;
  const reach = new Int32Array(2 * offset + 1);

  // trace[d] is the frontier before round d, over diagonals -d-1..d+1.
  const trace = [];
  for (let d = 0; d <= Math.min(n + m, MAX_EDITS); d += 1) {
    trace.push(reach.slice(offset - d - 1, offset + d + 2));
    for (let k = -d; k <= d; k += 2) {
      const down = k === -d || (k !== d && reach[offset + k - 1] < reach[offset + k + 1]);
      let x = down ? reach[offset + k + 1] : reach[offset + k - 1] + 1;
      let y = x - k;
      while (x < n && y < m && before[x] === after[y]) {
        x += 1;
        y += 1;
      }

      reach[offset + k] = x;
      if (x >= n && y >= m) return walkBack(trace, before, after);
    }
  }

  return [
    ...before.map((text) => ({ kind: "del", text })),
    ...after.map((text) => ({ kind: "add", text })),
  ];
}

// The edit script, from the frontiers diffLines kept, read from the end back to the start.
function walkBack(trace, before, after) {
  const lines = [];
  let x = before.length;
  let y = after.length;
  for (let d = trace.length - 1; d >= 0; d -= 1) {
    const frontier = trace[d];
    const at = (k) => frontier[k + d + 1];
    const k = x - y;
    const down = k === -d || (k !== d && at(k - 1) < at(k + 1));
    const previousK = down ? k + 1 : k - 1;
    const previousX = at(previousK);
    const previousY = previousX - previousK;
    while (x > previousX && y > previousY) {
      x -= 1;
      y -= 1;
      lines.push({ kind: "same", text: before[x] });
    }

    if (d > 0) {
      if (down) {
        y -= 1;
        lines.push({ kind: "add", text: after[y] });
      } else {
        x -= 1;
        lines.push({ kind: "del", text: before[x] });
      }
    }
  }

  return lines.reverse();
}

function splitLines(text) {
  if (text === "") return [];

  const lines = text.split("\n");
  if (lines.at(-1) === "") lines.pop();

  return lines;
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
  // view's, see app.js), Escape dismisses that: it must not close the changes view beside it,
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
