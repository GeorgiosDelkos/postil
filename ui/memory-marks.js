// The team's memories tied to the open file, as marks in the code and a count in its header
// (docs/review-assist.md, "Marks in the code"). src/memory/marks.rs says which line each is on.

import { SOON, pollMemory, replyProblem } from "./memory.js";

// How each kind of memory looks, the most urgent first: a line with several shows the first's.
// `icon` is a name of ui-icons.js, `tone` a class of app.css.
const LOOKS = [
  { type: "gotcha", word: "Gotcha", icon: "alertTriangle", tone: "warning" },
  { type: "decision", word: "Decision", icon: "alertCircle", tone: "important" },
  { type: "convention", word: "Convention", icon: "infoCircle", tone: "info" },
  { type: "reference", word: "Reference", icon: "infoCircle", tone: "info" },
  { type: "context", word: "Context", icon: "infoCircle", tone: "info" },
];

// A kind this Postil does not know, or none.
const PLAIN = { word: "Team memory", icon: "infoCircle", tone: "info" };

// How `memory` looks: `{ word, icon, tone }`.
export function memoryLook(memory) {
  return LOOKS.find((look) => look.type === memory.noteType) ?? PLAIN;
}

const urgency = (memory) => {
  const at = LOOKS.findIndex((look) => look.type === memory.noteType);

  return at === -1 ? LOOKS.length : at;
};

// One mark for `memories`, the most urgent first: `{ memories, look, label, key }`. `label` is
// what a pointer over it reads, and `key` changes whenever anything drawn does.
export function memoryMark(memories) {
  const sorted = memories.toSorted((a, b) => urgency(a) - urgency(b));

  return {
    memories: sorted,
    look: memoryLook(sorted[0]),
    label: sorted.map((memory) => `${memoryLook(memory).word}: ${memory.summary}`).join("\n\n"),
    key: JSON.stringify(sorted.map(({ id, noteType, summary }) => [id, noteType, summary])),
  };
}

// The marks on the lines of a file of `lineCount` lines, by 0-based line. A memory of the whole
// file, or on a line past the end of a file that shrank, has none.
export function memoryMarks(memories, lineCount) {
  const byLine = new Map();
  for (const memory of memories) {
    if (!memory.line || memory.line > lineCount) continue;

    const line = memory.line - 1;
    if (!byLine.has(line)) byLine.set(line, []);
    byLine.get(line).push(memory);
  }

  return new Map([...byLine].map(([line, found]) => [line, memoryMark(found)]));
}

// Where ticks for the 0-based lines `lines` stand on an edge where line `line` is at `topOf(line)`
// px: one for each line, but one for lines closer than `gap` px to the first of them, which would
// cover each other. Each is `{ lines, top }`, down the file.
export function ticksAt(lines, topOf, gap) {
  const groups = [];
  for (const line of lines.toSorted((a, b) => a - b)) {
    const top = topOf(line);
    const last = groups.at(-1);
    if (last && top - last.top < gap) last.lines.push(line);
    else groups.push({ lines: [line], top });
  }

  return groups;
}

// The ticks for the marks `byLine` (`memoryMarks`) on such an edge (`ticksAt`), each
// `{ lines, top, mark }`.
export function memoryTicks(byLine, topOf, gap) {
  return ticksAt([...byLine.keys()], topOf, gap).map((group) => ({
    ...group,
    mark: memoryMark(group.lines.flatMap((line) => byLine.get(line).memories)),
  }));
}

// `memories` in the order the header lists them for a file of `lineCount` lines: those on a line
// down the file, the most urgent first on one line, then those of the whole file, with `line` null.
export function memoriesInOrder(memories, lineCount) {
  const placed = memories.map((memory) => ({
    ...memory,
    line: memory.line && memory.line <= lineCount ? memory.line : null,
  }));

  return placed.toSorted(
    (a, b) => (a.line ?? Infinity) - (b.line ?? Infinity) || urgency(a) - urgency(b),
  );
}

// The memories tied to the open file. `ask(path)` asks for them when the file is shown, or read
// again since its lines may have moved; those known stay until the answer is in. `of(path)` are
// those known, none for another file. `onChange()` is called when they change. With no answer,
// those known leave their lines, which may have moved, for the header alone; nothing says so, since
// a file without marks is the normal case and the Memory tab says why hippius-mem cannot be asked.
//
// Nobody clicked for these: a file whose load failed, which may have held the memory thread for
// its whole time limit, is not asked for again for RETRY_AFTER_MS, unless `now` says the engineer
// pulled anew. Another file is: it would show no memories as if it had none.
//
// `onLoad(load)` is told how the open file's load goes, for the top bar and the file's header to
// show: `{ path, state: "loading", waitedMs }` as it starts and at each pending answer, then
// `{ path, state: "ready", tookMs, count }` or `{ path, state: "failed", problem }`, or null with
// no file open. The time is what the engineer waits: from asking until the memories are on the
// page, hippius-mem's start included. It is null for a load the window was hidden during, since
// a hidden page does not ask. A file read again once its memories are known keeps the time of its
// load: hippius-mem's answer is kept by then, and says nothing of its speed.
export const RETRY_AFTER_MS = 60_000;

export function fileMemories({ onChange, onLoad = () => {} }) {
  let held = { path: null, memories: [] };
  let stop = null;
  // When and why the last load of a file failed, by its path: `{ at, problem }`.
  const failures = new Map();
  let load = null;
  // When the load under way started, or null once the window was hidden during it.
  let startedAt = null;

  // None where the tests run without a page.
  const page = globalThis.document?.addEventListener ? document : null;
  page?.addEventListener("visibilitychange", () => {
    if (page.hidden) startedAt = null;
  });

  const waited = () => (startedAt === null ? null : Date.now() - startedAt);

  function tell(next) {
    load = next;
    onLoad(load);
  }

  function hold(memories) {
    if (JSON.stringify(memories) === JSON.stringify(held.memories)) return;

    held = { ...held, memories };
    onChange();
  }

  const unplace = () => hold(held.memories.map((memory) => ({ ...memory, line: null })));

  function ask(path, { now = false } = {}) {
    stop?.();
    stop = null;
    if (path !== held.path) held = { path, memories: [] };
    if (path === null) {
      tell(null);

      return;
    }

    const failure = failures.get(path);
    if (!now && failure && Date.now() - failure.at < RETRY_AFTER_MS) {
      unplace();
      tell({ path, state: "failed", problem: failure.problem });

      return;
    }

    // An ask under way ends the pause: the next plain ask goes on with it, rather than stop it
    // and ask nothing.
    failures.delete(path);
    const isSameFile = load?.path === path;
    const known = !now && isSameFile && load.state === "ready" ? load : null;
    if (!known) {
      const goesOn = !now && isSameFile && load.state === "loading";
      if (!goesOn) startedAt = page?.hidden ? null : Date.now();
      tell({ path, state: "loading", waitedMs: waited() });
    }

    stop = pollMemory(`api/memory/marks?path=${encodeURIComponent(path)}`, {
      ...SOON,
      onReply(reply) {
        if (reply.state === "pending") {
          if (!known) tell({ path, state: "loading", waitedMs: waited() });

          return;
        }

        if (reply.state === "ready") {
          const tookMs = known ? known.tookMs : waited();
          hold(reply.memories);
          tell({ path, state: "ready", tookMs, count: reply.memories.length });
        } else {
          const problem = replyProblem(reply);
          if (reply.state === "failed") failures.set(path, { at: Date.now(), problem });
          unplace();
          tell({ path, state: "failed", problem });
        }
      },
    });
  }

  return {
    ask,
    of: (path) => (path === held.path ? held.memories : []),
    // Asks at once for the open file after a failure: hippius-mem was found ready since.
    askIfFailed() {
      if (load?.state === "failed") ask(held.path, { now: true });
    },
  };
}
