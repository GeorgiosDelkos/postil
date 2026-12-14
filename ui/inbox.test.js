import assert from "node:assert/strict";
import { test } from "node:test";

import { DONE_SHOWN, groupInbox, inboxSummary, runTitle } from "./inbox.js";

const pipeline = (id, status) => ({
  id,
  status,
  kind: "pullRequest",
  number: 7,
  title: `Pipeline ${id}`,
  stages: [],
});

const thread = (id, { live = false, needsAttention = false } = {}) => {
  const root = { id, agent: "claude", prompt: `Fix ${id}\nmore`, entries: [], live };
  return { id, root, latest: root, live, needsAttention };
};

test("the inbox groups what waits on the engineer, what is under way, and what is done", () => {
  const groups = groupInbox({
    pipelines: [
      pipeline("p1", "awaitingGate"),
      pipeline("p2", "running"),
      pipeline("p3", "failed"),
    ],
    threads: [
      thread("r1", { live: true, needsAttention: true }),
      thread("r2", { live: true }),
      thread("r3"),
    ],
  });
  assert.deepEqual(
    groups.needsYou.map((item) => item.id),
    ["p1", "r1"],
  );
  assert.deepEqual(
    groups.working.map((item) => item.id),
    ["p2", "r2"],
  );
  assert.deepEqual(
    groups.done.map((item) => item.id),
    ["p3", "r3"],
  );
  assert.equal(groups.needsYou[0].sub, "PR #7 · Plan Gate");
  assert.equal(groups.done[0].sub, "PR #7 · Failed");
});

test("Done lists only the latest, and counts them all", () => {
  const threads = Array.from({ length: DONE_SHOWN + 3 }, (_, i) => thread(`R${i + 1}`));
  const { done, doneCount } = groupInbox({ threads });
  assert.equal(done.length, DONE_SHOWN);
  assert.equal(doneCount, DONE_SHOWN + 3);
  assert.equal(done[0].id, `R${DONE_SHOWN + 3}`);
});

test("Done puts a run that just ended before older pipelines", () => {
  const pipelines = Array.from({ length: DONE_SHOWN }, (_, i) =>
    pipeline(`R${i + 1}`, "completed"),
  );
  const { done } = groupInbox({ pipelines, threads: [thread("R40")] });
  assert.equal(done[0].id, "R40");
  assert.equal(done.length, DONE_SHOWN);
});

test("a pipeline's status reads as Runs words it", () => {
  const { done } = groupInbox({ pipelines: [pipeline("R2", "stopped")] });
  assert.equal(done[0].sub, "PR #7 · Stopped");
  const { needsYou } = groupInbox({ pipelines: [pipeline("R3", "needsDecision")] });
  assert.equal(needsYou.length, 1);
  assert.equal(needsYou[0].sub, "PR #7 · Needs Decision");
});

test("a thread still loading is left out; one that could not be read says so", () => {
  const loading = groupInbox({ threads: [{ id: "R9", root: null }] });
  assert.equal(loading.needsYou.length + loading.working.length + loading.done.length, 0);
  const { done } = groupInbox({ threads: [{ id: "R9", root: null, problem: "500" }] });
  assert.deepEqual(
    done.map((item) => [item.id, item.sub]),
    [["R9", "Could not be read"]],
  );
});

test("a run's title is the first line it was asked, else its notes, else its id", () => {
  assert.equal(runTitle({ id: "r1", prompt: "  Fix the parser\nthen test" }), "Fix the parser");
  assert.equal(runTitle({ id: "r1", prompt: "", notes: ["N1", "N2"] }), "N1 · N2");
  assert.equal(runTitle({ id: "r1" }), "r1");
});

test("the summary in Code counts what needs the engineer and what works", () => {
  assert.equal(inboxSummary({ needsYou: [1], working: [1, 2] }), "1 needs you · 2 working");
  assert.equal(inboxSummary({ needsYou: [1, 2], working: [] }), "2 need you");
  assert.equal(inboxSummary({ needsYou: [], working: [] }), "");
});
