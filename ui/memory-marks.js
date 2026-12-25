// The team's memories tied to the open file, as marks in the code and a count in its header
// (docs/review-assist.md, "Marks in the code"). src/memory/marks.rs says which line each is on.

import { pollMemory } from "./memory.js";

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

// The memories tied to the open file. `ask(path)` asks for them when the file is shown, or read
// again since its lines may have moved; those known stay until the answer is in. `of(path)` are
// those known, none for another file. `onChange()` is called when they change. An answer that
// is not ready changes nothing: a file without marks is the normal case, and the Memory tab says
// why hippius-mem cannot be asked.
export function fileMemories({ onChange }) {
  let held = { path: null, memories: [] };
  let stop = null;

  function ask(path) {
    stop?.();
    stop = null;
    if (path !== held.path) held = { path, memories: [] };
    if (path === null) return;

    stop = pollMemory(`api/memory/marks?path=${encodeURIComponent(path)}`, {
      onReply(reply) {
        if (reply.state !== "ready") return;
        if (JSON.stringify(reply.memories) === JSON.stringify(held.memories)) return;

        held = { path, memories: reply.memories };
        onChange();
      },
    });
  }

  return { ask, of: (path) => (path === held.path ? held.memories : []) };
}
