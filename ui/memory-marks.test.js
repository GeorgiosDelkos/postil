import assert from "node:assert/strict";
import test from "node:test";

import {
  RETRY_AFTER_MS,
  fileMemories,
  memoriesInOrder,
  memoryMarks,
  memoryTicks,
} from "./memory-marks.js";

const memory = (id, noteType, line) => ({ id, noteType, line, summary: `about ${id}` });

test("a line with several memories shows the most urgent one's look and lists them all", () => {
  const marks = memoryMarks(
    [memory("a", "reference", 3), memory("b", "decision", 3), memory("c", "gotcha", 3)],
    10,
  );

  assert.deepEqual([...marks.keys()], [2]);
  const mark = marks.get(2);
  assert.equal(mark.look.tone, "warning");
  assert.deepEqual(
    mark.memories.map(({ id }) => id),
    ["c", "b", "a"],
  );
  assert.equal(mark.label, "Gotcha: about c\n\nDecision: about b\n\nReference: about a");
});

test("a memory of the whole file, or past the end of one that shrank, marks no line", () => {
  const marks = memoryMarks(
    [memory("a", "gotcha", null), memory("b", "gotcha", 11), memory("c", "gotcha", 10)],
    10,
  );

  assert.deepEqual([...marks.keys()], [9]);
});

test("lines whose ticks would cover each other share one, with the memories of all", () => {
  const marks = memoryMarks(
    [memory("low", "decision", 40), memory("b", "gotcha", 12), memory("a", "decision", 10)],
    50,
  );
  const ticks = memoryTicks(marks, (line) => line * 3, 10);

  assert.deepEqual(
    ticks.map(({ lines, top, mark }) => [lines, top, mark.look.tone]),
    [
      [[9, 11], 27, "warning"],
      [[39], 117, "important"],
    ],
  );
  assert.deepEqual(
    ticks[0].mark.memories.map(({ id }) => id),
    ["b", "a"],
  );
});

test("the header lists memories down the file, and those on no line of it last", () => {
  const listed = memoriesInOrder(
    [
      memory("whole", "gotcha", null),
      memory("past", "decision", 11),
      memory("low", "gotcha", 9),
      memory("why", "decision", 2),
      memory("trap", "gotcha", 2),
    ],
    10,
  );

  assert.deepEqual(
    listed.map(({ id, line }) => [id, line]),
    [
      ["trap", 2],
      ["why", 2],
      ["low", 9],
      ["whole", null],
      ["past", null],
    ],
  );
});

test("a kind this Postil does not know still shows, behind the ones it does", () => {
  const mark = memoryMarks([memory("a", "omen", 1), memory("b", "context", 1)], 1).get(0);

  assert.equal(mark.look.word, "Context");
  assert.match(mark.label, /Team memory: about a$/);
});

test("the memories known stay while the file is read again, and go with another file", async (t) => {
  t.mock.timers.enable({ apis: ["Date"], now: RETRY_AFTER_MS });
  const replies = [];
  t.mock.method(globalThis, "fetch", (url) => {
    const { promise, resolve } = Promise.withResolvers();
    replies.push({ url, answer: (body) => resolve({ ok: true, json: async () => body }) });

    return promise;
  });
  const settle = () => new Promise((resolve) => setImmediate(resolve));

  let changes = 0;
  const memories = fileMemories({ onChange: () => (changes += 1) });
  const lines = () => memories.of("a.rs").map(({ line }) => line);
  const found = { state: "ready", memories: [memory("a", "gotcha", 1)] };

  memories.ask("a.rs");
  replies[0].answer(found);
  await settle();
  assert.deepEqual(lines(), [1]);
  assert.equal(changes, 1);

  // Read again: kept meanwhile, and the same answer draws nothing anew.
  memories.ask("a.rs");
  assert.deepEqual(lines(), [1]);
  replies[1].answer(found);
  await settle();
  assert.equal(changes, 1);

  // No answer: the text may have moved, so the memory leaves its line, and stays known.
  memories.ask("a.rs");
  replies[2].answer({ state: "failed", error: "no answer" });
  await settle();
  assert.deepEqual(lines(), [null]);
  assert.equal(changes, 2);

  // Not asked again at once, unless the engineer pulled anew, or once the wait is over.
  memories.ask("a.rs");
  assert.equal(replies.length, 3);
  memories.ask("a.rs", { now: true });
  replies[3].answer({ state: "failed", error: "no answer" });
  await settle();
  t.mock.timers.tick(RETRY_AFTER_MS);

  // An answer for a file left meanwhile is not the new file's.
  memories.ask("a.rs");
  memories.ask("src/b c.rs");
  replies[4].answer(found);
  await settle();
  assert.deepEqual(memories.of("src/b c.rs"), []);
  assert.deepEqual(memories.of("a.rs"), []);
  assert.equal(replies[5].url, "api/memory/marks?path=src%2Fb%20c.rs");

  memories.ask(null);
});
