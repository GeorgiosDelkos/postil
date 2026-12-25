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

  // Another file is asked for though the last one failed, or it would look like one with none.
  memories.ask("b.rs");
  assert.equal(replies[4].url, "api/memory/marks?path=b.rs");

  // Come back to, the one that failed still waits, whatever was opened between.
  memories.ask("a.rs");
  assert.equal(replies.length, 5);
  t.mock.timers.tick(RETRY_AFTER_MS);

  // An answer for a file left meanwhile is not the new file's.
  memories.ask("a.rs");
  memories.ask("src/b c.rs");
  replies[5].answer(found);
  await settle();
  assert.deepEqual(memories.of("src/b c.rs"), []);
  assert.deepEqual(memories.of("a.rs"), []);
  assert.equal(replies[6].url, "api/memory/marks?path=src%2Fb%20c.rs");

  memories.ask(null);
});

// Runs `run({ replies, page, loads, memories })` with `fetch` held until a test answers it, a fake
// document `page`, and mock time.
async function withLoads(t, run) {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: RETRY_AFTER_MS });
  const replies = [];
  t.mock.method(globalThis, "fetch", () => {
    const { promise, resolve } = Promise.withResolvers();
    replies.push((body) => resolve({ ok: true, json: async () => body }));

    return promise;
  });
  const listeners = new Set();
  const page = {
    hidden: false,
    addEventListener: (_type, listener) => listeners.add(listener),
    removeEventListener: (_type, listener) => listeners.delete(listener),
    setHidden(hidden) {
      this.hidden = hidden;
      for (const listener of listeners) listener();
    },
  };
  const previous = globalThis.document;
  globalThis.document = page;
  try {
    const loads = [];
    const memories = fileMemories({ onChange: () => {}, onLoad: (load) => loads.push(load) });
    await run({ replies, page, loads, memories, settle });
    memories.ask(null);
  } finally {
    globalThis.document = previous;
  }
}

async function settle() {
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));
}

const found = { state: "ready", memories: [memory("a", "gotcha", 1)] };

test("a load is timed until its memories are in, and a file read again keeps that time", (t) =>
  withLoads(t, async ({ replies, loads, memories }) => {
    memories.ask("a.rs");
    t.mock.timers.tick(30);
    replies[0]({ state: "pending" });
    await settle();
    assert.deepEqual(loads.at(-1), { path: "a.rs", state: "loading", waitedMs: 30 });

    // Read again meanwhile: the engineer has waited since the first ask.
    memories.ask("a.rs");
    t.mock.timers.tick(200);
    replies[1](found);
    await settle();
    const ready = { path: "a.rs", state: "ready", tookMs: 230, count: 1 };
    assert.deepEqual(loads.at(-1), ready);

    // hippius-mem's answer is kept by now, and comes at once.
    const before = loads.length;
    memories.ask("a.rs");
    t.mock.timers.tick(2);
    replies[2](found);
    await settle();
    assert.deepEqual(loads.slice(before), [ready]);
  }));

test("a load the window was hidden during has no time", (t) =>
  withLoads(t, async ({ replies, page, loads, memories }) => {
    memories.ask("a.rs");
    page.setHidden(true);
    t.mock.timers.tick(60_000);
    page.setHidden(false);
    replies[0](found);
    await settle();
    assert.equal(loads.at(-1).state, "ready");
    assert.equal(loads.at(-1).tookMs, null);
  }));

test("a failed load says why, and is asked again once hippius-mem is ready", (t) =>
  withLoads(t, async ({ replies, loads, memories }) => {
    memories.ask("a.rs");
    replies[0]({ state: "failed", error: "no answer" });
    await settle();
    assert.deepEqual(loads.at(-1), { path: "a.rs", state: "failed", problem: "no answer" });

    // Read again soon after: nothing is asked for, until hippius-mem is found ready.
    memories.ask("a.rs");
    assert.equal(replies.length, 1);
    memories.askIfFailed();
    assert.equal(replies.length, 2);

    // Read again before the answer: the load goes on, though the failure is recent.
    memories.ask("a.rs");
    assert.equal(replies.length, 3);
    replies[2](found);
    await settle();
    assert.deepEqual([loads.at(-1).path, loads.at(-1).state], ["a.rs", "ready"]);

    memories.askIfFailed();
    assert.equal(replies.length, 3, "nothing to ask again for");
  }));
