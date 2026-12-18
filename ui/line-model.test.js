import assert from "node:assert/strict";
import test from "node:test";

import {
  clockText,
  doneLaneOf,
  laneOf,
  plainTitle,
  laneTag,
  lanesOf,
  moodOf,
  pastOf,
  placeOnLine,
  secondsOf,
  shortAge,
} from "./line-model.js";

const NOW = 1_800_000_000;
const nowMs = NOW * 1000;

function stage(id, state, extra = {}) {
  return { id, title: id, state, headline: `${id} says`, ...extra };
}

function item(number, stages, extra = {}) {
  return {
    id: `issue:/r::${number}`,
    kind: "issue",
    number,
    title: `Item ${number}`,
    repoName: "r",
    hubItem: { createdAt: "2026-12-01T00:00:00Z", priorityScore: 10 },
    timeline: {
      stages,
      isActive: stages.some((each) => each.state === "active"),
      needsAttention: stages.some((each) => ["attention", "failed"].includes(each.state)),
      defaultStageId: stages[0]?.id,
    },
    ...extra,
  };
}

test("the axis runs from its oldest age to Now, recent minutes wider than old ones", () => {
  assert.equal(placeOnLine(0, 1440), 1);
  assert.equal(placeOnLine(1440, 1440), 0);
  assert.equal(placeOnLine(9999, 1440), 0, "older than the axis sits at its end");
  assert.equal(placeOnLine(-5, 1440), 1, "a clock behind the server's is now");
  assert.ok(1 - placeOnLine(60, 1440) > 60 / 1440);
});

test("ages and clocks read in one short word", () => {
  assert.deepEqual([0.5, 12, 180, 4000].map(shortAge), ["now", "12m", "3h", "2d"]);
  assert.deepEqual([7, 760, 3729, -3].map(clockText), ["0:07", "12:40", "1:02:09", "0:00"]);
});

test("a time is read as seconds or as GitHub's date, and neither is null", () => {
  assert.equal(secondsOf(12), 12);
  assert.equal(secondsOf("1970-01-01T00:01:00Z"), 60);
  for (const none of [0, null, undefined, "", "soon"]) assert.equal(secondsOf(none), null);
});

test("a lane's group is who has the next move", () => {
  const groups = [
    ["failed", "you", "fail"],
    ["attention", "you", "you"],
    ["active", "work", "work"],
    ["upcoming", "next", "rest"],
  ].map(([state, group, tone]) => {
    const lane = laneOf(item(1, [stage("triage", "done"), stage("plan", state)]), { nowMs });
    assert.deepEqual([lane.group, lane.tone], [group, tone], state);
    return lane;
  });
  assert.equal(groups[1].stage, "plan");
});

test("a lane names its stages to come and leaves out what is skipped", () => {
  const lane = laneOf(
    item(1, [
      stage("triage", "done"),
      stage("plan", "skipped"),
      stage("implement", "active"),
      stage("open_pr", "upcoming"),
      stage("merge", "upcoming"),
    ]),
    { nowMs },
  );
  assert.deepEqual(
    lane.next.map((each) => each.id),
    ["open_pr", "merge"],
  );
});

test("the past is the pipeline's stages, each run once, oldest first", () => {
  const runs = new Map([["R2", { id: "R2", startedAt: NOW - 50, endedAt: null }]]);
  const past = pastOf(
    item(1, [], {
      pipeline: {
        stages: [
          { kind: "implement", agent: "Claude", status: "running", runId: "R2" },
          {
            kind: "plan",
            agent: "Codex",
            status: "completed",
            runId: "R1",
            startedAt: NOW - 500,
            endedAt: NOW - 100,
          },
          { kind: "judge", agent: "Claude", status: "pending", runId: null },
        ],
      },
      liveRun: { id: "R2", status: "running", startedAt: NOW - 50 },
    }),
    runs,
  );
  assert.deepEqual(
    past.map((span) => [span.stage, span.from, span.to, span.live]),
    [
      ["plan", NOW - 500, NOW - 100, false],
      ["implement", NOW - 50, null, true],
    ],
  );
});

test("a lane waits since the last thing that happened to it", () => {
  const pipeline = {
    status: "awaitingGate",
    stages: [
      { kind: "plan", status: "completed", runId: "R1", startedAt: NOW - 900, endedAt: NOW - 300 },
    ],
  };
  const lane = laneOf(item(1, [stage("plan", "attention")], { pipeline }), { nowMs });
  assert.equal(lane.since, NOW - 300);
  assert.equal(lane.ask, "Approve");
});

test("lanes come broken first, then waiting, at work, next, and done newest first", () => {
  const flatItems = [
    item(1, [stage("triage", "upcoming")]),
    item(2, [stage("implement", "active")]),
    item(3, [stage("plan", "attention")]),
    item(4, [stage("review_ci", "failed")]),
  ];
  const done = ["R8", "R9"].map((id) => ({ key: `thread:${id}`, kind: "thread", label: id }));
  const runById = new Map([
    ["R8", { endedAt: NOW - 900 }],
    ["R9", { endedAt: NOW - 100 }],
  ]);
  const lanes = lanesOf({ flatItems }, { done, runById, nowMs });
  assert.deepEqual(lanes.map(laneTag), ["#4", "#3", "#2", "#1", "R9", "R8"]);
  assert.equal(moodOf(lanes), "fail");
  assert.equal(moodOf(lanes.slice(1)), "you");
  assert.equal(moodOf(lanes.slice(2)), "work");
});

test("a pull request its issue speaks for has no lane, unless the two are in other groups", () => {
  const pr = (state) =>
    item(7, [stage("review_ci", state)], {
      id: "pr:/r::7",
      kind: "pr",
      parentIssueId: "issue:/r::1",
    });
  const issue = item(1, [stage("review_ci", "attention")], { linkedPrItem: { number: 7 } });
  assert.equal(lanesOf({ flatItems: [issue, pr("attention")] }, { nowMs }).length, 1);
  assert.equal(lanesOf({ flatItems: [issue, pr("active")] }, { nowMs }).length, 2);
  // An agent fixes the pull request under its issue: what it waits for is in hand.
  const busy = item(1, [stage("review_ci", "active")], { linkedPrItem: { number: 7 } });
  const lanes = lanesOf({ flatItems: [busy, pr("failed")] }, { nowMs });
  assert.deepEqual(
    lanes.map((lane) => [lane.id, lane.group]),
    [["issue:/r::1", "work"]],
  );
});

test("a finished pipeline ended when the last of its runs did", () => {
  const node = {
    key: "pipeline:R1",
    kind: "pipeline",
    label: "Cache it",
    children: [{ meta: { runId: "R2" } }],
  };
  const runById = new Map([
    ["R1", { startedAt: 100, endedAt: 200 }],
    ["R2", { startedAt: 210, endedAt: 300 }],
  ]);
  assert.equal(doneLaneOf(node, runById).ended, 300);
  assert.equal(doneLaneOf(node).ended, null, "unknown runs have no time");
});

test("finished work says how it ended", () => {
  const lane = (sub, tone) => doneLaneOf({ key: "thread:R1", kind: "thread", sub, tone });
  const said = [
    lane("Issue #4 · PR merged", "done"),
    lane("Issue #4 · Discarded", "done"),
    lane("Issue #4 · Failed", "failed"),
    lane("Claude · Stopped", "done"),
    lane("Claude · Applied", "done"),
    lane(undefined, undefined),
  ].map(({ why, tone }) => [why, tone]);
  assert.deepEqual(said, [
    ["PR merged", "done"],
    ["Discarded", "rest"],
    ["Failed", "fail"],
    ["Stopped", "rest"],
    ["Applied", "done"],
    ["Done", "done"],
  ]);
});

test("a title shows its code without the marks", () => {
  assert.equal(plainTitle("`<` should be ``a`` in `b c`"), "< should be a in b c");
  assert.equal(plainTitle("a ` left open"), "a ` left open");
  assert.equal(plainTitle(undefined), "");
});
