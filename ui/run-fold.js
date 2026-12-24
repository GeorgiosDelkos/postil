// A run's entries, the lines of its log, folded into the items the page shows. Apart from the
// document, so `node --test` runs it.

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
export const EDITS = new Set(["edit", "delete", "move"]);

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
