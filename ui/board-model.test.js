import assert from "node:assert/strict";
import test from "node:test";

import {
  BOARD_COLUMNS,
  boardOf,
  columnOf,
  dropsOf,
  stepOnBoard,
  stepsOf,
  tonesOf,
} from "./board-model.js";
import { buildUnifiedHubModel } from "./hub-model.js";
import { STAGE_ICON, lanesOf } from "./line-model.js";

const REPO = { path: "/r", name: "r", selected: true, exists: true };

function hubItem(kind, number, extra = {}) {
  return {
    repoPath: "/r",
    repoName: "r",
    kind,
    number,
    title: `Item ${number}`,
    url: `https://github.com/o/r/${kind === "issue" ? "issues" : "pull"}/${number}`,
    createdAt: "2026-12-01T00:00:00Z",
    updatedAt: "2026-12-01T00:00:00Z",
    priority: "P2",
    priorityScore: 10,
    checks: [],
    ...extra,
  };
}

// The lanes the Hub draws of `items`, as GitHub lists them.
const lanesFrom = (items) =>
  lanesOf(buildUnifiedHubModel({ hubView: { repos: [REPO], items } }), { nowMs: Date.now() });

// What each column that has a card holds, by the cards' ids.
const heldBy = (columns) =>
  Object.fromEntries(
    columns
      .filter(({ cards }) => cards.length > 0)
      .map(({ id, cards }) => [id, cards.map(({ lane }) => lane.id)]),
  );

const lane = (id, extra = {}) => ({
  id,
  group: "next",
  tone: "rest",
  stage: "triage",
  score: 0,
  since: 1,
  ...extra,
});

test("every stage an item can be at has a column", () => {
  const placed = BOARD_COLUMNS.flatMap(({ stages }) => stages);
  assert.deepEqual(placed.toSorted(), Object.keys(STAGE_ICON).toSorted());
});

test("finished work is done, whatever stage it ended at", () => {
  assert.equal(columnOf(lane("a", { group: "done", stage: "merge" })), "done");
  assert.equal(columnOf(lane("b", { stage: "merge" })), "merge");
});

test("an issue that goes on in its pull request is one card, which names the issue", () => {
  const lanes = lanesFrom([
    hubItem("issue", 3, { linkedPr: { number: 7 } }),
    hubItem("pullRequest", 7, { linkedIssues: [3], isDraft: false }),
    hubItem("issue", 4),
  ]);
  const columns = boardOf(lanes);
  assert.deepEqual(heldBy(columns), { triage: ["issue:/r::4"], review: ["pr:/r::7"] });
  assert.equal(columns.find(({ id }) => id === "review").cards[0].from, "#3");
});

test("an issue an agent is writing has a card, and what work came from has none", () => {
  const columns = boardOf([
    lane("new", { source: true, writing: { id: 1 }, group: "work", tone: "work" }),
    lane("notes", { source: true, group: "done" }),
  ]);
  assert.deepEqual(heldBy(columns), { triage: ["new"] });
});

test("a column leads with what waits for the engineer, then the agents' work", () => {
  const lanes = [
    lane("next"),
    lane("work", { group: "work", tone: "work" }),
    lane("you", { group: "you", tone: "you" }),
    lane("fail", { group: "you", tone: "fail" }),
  ];
  const [triage] = boardOf(lanes);
  assert.deepEqual(
    triage.cards.map((card) => card.lane.id),
    ["fail", "you", "work", "next"],
  );
  assert.deepEqual(heldBy(boardOf(lanes, { onlyMine: true })), { triage: ["fail", "you"] });
});

test("a column's line joins neighbours in one light", () => {
  const cards = ["you", "rest", "rest", "you"].map((tone) => ({ lane: { tone } }));
  assert.deepEqual(tonesOf(cards), [
    { tone: "you", count: 1 },
    { tone: "rest", count: 2 },
    { tone: "you", count: 1 },
  ]);
});

test("an issue not started may be dropped where it can start, and no further", () => {
  const [issue] = lanesFrom([hubItem("issue", 4)]);
  assert.deepEqual(
    [...dropsOf(issue)],
    [
      ["plan", { stageId: "plan", says: "Plan it" }],
      // A lane is picked and started in Triage: Build itself has nothing to show yet.
      ["build", { stageId: "triage", says: "Pick a lane" }],
    ],
  );
});

test("work under way may be dropped on the steps it reached, not on those skipped or to come", () => {
  const stages = [
    { id: "triage", title: "Triage", state: "done" },
    { id: "plan", title: "Plan", state: "skipped" },
    { id: "implement", title: "Implement", state: "active" },
    { id: "review_ci", title: "Review & CI", state: "upcoming" },
  ];
  const work = lane("w", { kind: "issue", stage: "implement", item: { timeline: { stages } } });
  assert.deepEqual([...dropsOf(work)], [["triage", { stageId: "triage", says: "Go to Triage" }]]);
  assert.deepEqual(
    stepsOf(work).map(({ id }) => id),
    ["triage", "implement", "review_ci"],
  );
  assert.equal(dropsOf({ ...work, group: "done" }).size, 0);
});

test("a drop on Build opens the build, not the pull request it opened after", () => {
  const stages = [
    { id: "implement", title: "Implement", state: "done" },
    { id: "open_pr", title: "Open PR", state: "done" },
    { id: "review_ci", title: "Review & CI", state: "active" },
  ];
  const dropOn = (shown) =>
    dropsOf(
      lane("w", { kind: "issue", stage: "review_ci", item: { timeline: { stages: shown } } }),
    );
  assert.deepEqual(dropOn(stages).get("build"), { stageId: "implement", says: "Go to Implement" });
  assert.deepEqual(dropOn(stages.slice(1)).get("build"), {
    stageId: "open_pr",
    says: "Go to Open PR",
  });
});

test("the arrows go down a column and across to the next one with a card", () => {
  const counts = [3, 0, 1, 0];
  const go = (at, row, key) => stepOnBoard(counts, { at, row }, key);
  assert.deepEqual(go(0, 2, "ArrowRight"), { at: 2, row: 0 }, "over the empty one");
  assert.deepEqual(go(2, 0, "ArrowLeft"), { at: 0, row: 0 });
  assert.deepEqual(go(0, 0, "End"), { at: 0, row: 2 });
  assert.deepEqual(go(0, 1, "ArrowUp"), { at: 0, row: 0 });
  assert.deepEqual(
    [go(2, 0, "ArrowRight"), go(0, 0, "ArrowLeft"), go(0, 2, "ArrowDown"), go(0, 0, "a")],
    [null, null, null, null],
  );
});
