import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";

import {
  commentTarget,
  commentsPrompt,
  isLatestEdit,
  placeComments,
  runComments,
} from "./run-comments.js";

beforeEach(() => {
  globalThis.fetch = async (_route, { body }) =>
    new Response(JSON.stringify({ done: true, text: JSON.parse(body).now }));
});

const index = [
  { id: "R1", agent: "Claude", startedAt: 1 },
  { id: "R2", agent: "Claude", startedAt: 2, followUpOf: "R1" },
  { id: "R3", agent: "Codex", startedAt: 3, review: { of: "R1", reviewer: 2, reviewers: 2 } },
  { id: "R4", agent: "Grok", startedAt: 4, followUpOf: "R2" },
];
const targetOf = (from, options = {}) =>
  commentTarget(from, {
    index,
    pipelines: [],
    recordOf: () => ({ mode: "work", state: "open" }),
    busyThread: () => "",
    ...options,
  });

test("comments on any run of a thread go to its latest turn, a review's run included", () => {
  const target = { thread: "R1", started: 1, after: "R4", agent: "Grok", busy: "" };
  for (const from of ["R1", "R2", "R3", "R4"]) assert.deepEqual(targetOf(from), target);
});

test("a pipeline's comments go on from its implementer, once it is not at work", () => {
  const stages = [{ runId: "R1" }, { runId: "R5" }, { runId: "R6" }];
  const pipeline = { id: "R1", status: "completed", implementRunId: "R5", stages };
  const runs = [
    { id: "R1", agent: "Planner", startedAt: 1 },
    { id: "R5", agent: "Builder", startedAt: 5 },
    { id: "R6", agent: "Judge", startedAt: 6 },
  ];
  const target = targetOf("R6", { index: runs, pipelines: [pipeline] });
  assert.deepEqual([target.thread, target.after, target.agent], ["R1", "R5", "Builder"]);
  assert.equal(target.busy, "");

  const atWork = { ...pipeline, status: "running" };
  assert.match(targetOf("R5", { index: runs, pipelines: [atWork] }).busy, /still at work/);
});

test("only the last run that could edit left the files as they are", () => {
  const latest = (to, runs, pipelines = []) => isLatestEdit(to, { index: runs, pipelines });
  assert.equal(latest("R2", index), false, "R4 follows it");
  assert.equal(latest("R4", index), true);

  const proposed = { id: "R2", review: { of: "R1", reviewer: 1, reviewers: 2 } };
  const judged = { id: "R3", review: { of: "R1", reviewer: 2, reviewers: 2 } };
  assert.equal(
    latest("R1", [{ id: "R1" }, proposed, { id: "R9" }]),
    true,
    "R9 is of another thread",
  );
  assert.equal(latest("R1", [{ id: "R1" }, proposed, judged]), false);

  const lane = { id: "R1", stages: [{ runId: "R1" }, { runId: "R2" }] };
  assert.equal(latest("R1", [{ id: "R1" }, { id: "R2" }], [lane]), false);
  assert.equal(latest("R1", [{ id: "R1" }, { id: "R2", readOnly: true }], [lane]), true);
});

test("a thread that ended, only reads or has no record takes no comments; one being read does", () => {
  for (const record of [
    { mode: "work", state: "applied" },
    { mode: "work", state: "discarded" },
    { mode: "read", state: "open" },
    null,
  ]) {
    assert.equal(targetOf("R1", { recordOf: () => record }), null);
  }

  assert.equal(targetOf("R1", { recordOf: () => undefined }).thread, "R1");
  assert.equal(targetOf("R9"), null, "a run not listed");
});

test("comments are kept per project and thread, and one edited while it was sent stays", () => {
  let repo = "/a";
  const comments = runComments({ repo: () => repo });
  const target = targetOf("R1");
  const at = { path: "a.rs", line: 2, snippet: "two" };
  comments.save(target, { ...at, body: "One" });
  comments.save(target, { ...at, body: "Two" });
  const sent = comments.list(target);
  assert.deepEqual(
    sent.map(({ body }) => body),
    ["One", "Two"],
  );

  comments.save(target, { ...at, id: sent[1].id, body: "Two, edited" });
  comments.remove(target, sent);
  assert.deepEqual(
    comments.list(target).map(({ body }) => body),
    ["Two, edited"],
  );

  // Sent from another window while it was edited here, with another written since.
  comments.remove(target, comments.list(target));
  comments.save(target, { ...at, body: "Three" });
  comments.save(target, { ...at, id: sent[0].id, body: "One, edited" });
  assert.deepEqual(
    comments.list(target).map(({ body }) => body),
    ["Three", "One, edited"],
  );
  comments.remove(target, comments.list(target).slice(1));

  assert.deepEqual(comments.list({ ...target, started: 9 }), [], "a later thread given its id");
  repo = "/b";
  assert.deepEqual(comments.list(target), []);
  comments.forgetEnded({ R1: { state: "applied" } }, index);
  repo = "/a";
  assert.equal(comments.list(target).length, 1, "another project's R1 ended");
  comments.forgetEnded({ R1: { state: "open" } }, index);
  assert.equal(comments.list(target).length, 1);
  comments.forgetEnded({ R1: { state: "applied" } }, index);
  assert.deepEqual(comments.list(target), []);
});

test("a comment follows its line, and one whose line is gone is on none", () => {
  const lines = ["}", "moved", "}", "}"].map((text, i) => ({ text, new: i + 5, old: null }));
  const files = [{ path: "a.rs", hunks: [{ lines: [...lines, { text: "old", new: null }] }] }];
  const on = (id, line, snippet, path = "a.rs") => ({ id, line, snippet, path });
  const placed = placeComments(
    [
      on(1, 2, "moved"),
      on(2, 8, "}"),
      on(3, 5, "gone"),
      on(4, 1, "old"),
      on(5, 6, "moved", "b.rs"),
    ],
    files,
  );
  assert.deepEqual(
    [...placed],
    [
      [1, 6],
      [2, 8],
    ],
  );
});

test("the follow-up names each comment's line and quotes it, whatever it holds", () => {
  const comments = [
    { id: 1, path: "a.md", line: 3, snippet: "a ```` fence", body: "Shorter." },
    { id: 2, path: "b.rs", line: 9, snippet: "  \r", body: "Remove it." },
  ];
  assert.equal(
    commentsPrompt(
      comments,
      new Map([
        [1, 4],
        [2, 9],
      ]),
    ),
    [
      "I read your changes. Address these 2 comments on them:",
      "`a.md:4`\n\n`````\na ```` fence\n`````\n\nShorter.",
      "`b.rs`, near line 9 (it may have moved or changed since)\n\nRemove it.",
    ].join("\n\n---\n\n"),
  );
});
