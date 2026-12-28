import assert from "node:assert/strict";
import test from "node:test";

import { buildUnifiedHubModel } from "./hub-model.js";
import { byRepository } from "./line-groups.js";
import {
  clockText,
  doneLaneOf,
  laneOf,
  laneOfRuns,
  plainTitle,
  laneTag,
  markUnposted,
  lanesOf,
  moodOf,
  nextLabel,
  nextLanes,
  orderLanes,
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

test("a blocked issue whose earlier lane was discarded still says Blocked and waits last", () => {
  const blockedBy = [{ source: "label", reference: "blocked" }];
  const hubItem = {
    kind: "issue",
    createdAt: "2026-12-01T00:00:00Z",
    priorityScore: 90,
    blockedBy,
  };
  const discarded = { id: "R4", lane: "easy", status: "failed", threadState: "discarded" };
  const flatItems = [
    item(6, [stage("triage", "upcoming")], { hubItem, pipeline: discarded }),
    item(13, [stage("triage", "upcoming")]),
  ];
  const lanes = lanesOf({ flatItems }, { nowMs });
  assert.deepEqual(lanes.map(laneTag), ["#13", "#6"]);
  assert.equal(lanes[1].blocked?.text, "Blocked");

  // A lane that still has its worktree did start the issue: it is not held back.
  const stopped = { ...discarded, status: "stopped", threadState: "open" };
  const held = laneOf(item(6, [stage("triage", "upcoming")], { hubItem, pipeline: stopped }), {
    nowMs,
  });
  assert.equal(held.blocked, null);

  // Nor is one whose pull request still stands.
  const pullRequest = { number: 9, url: "https://github.com/o/r/pull/9" };
  const opened = { ...discarded, pullRequest };
  const merged = laneOf(item(6, [stage("triage", "upcoming")], { hubItem, pipeline: opened }), {
    nowMs,
  });
  assert.equal(merged.blocked, null);
});

test("a run that waits for an answer comes first in You, before a broken lane", () => {
  const asking = item(5, [stage("implement", "attention")], {
    liveRun: { id: "R5", status: "waiting" },
  });
  asking.hubItem.priorityScore = 1;
  const flatItems = [
    item(4, [stage("review_ci", "failed")]),
    item(3, [stage("plan", "attention")]),
    asking,
  ];
  const lanes = lanesOf({ flatItems }, { nowMs });
  assert.deepEqual(
    lanes.map((lane) => [laneTag(lane), lane.ask, lane.tone]),
    [
      ["#5", "Answer", "you"],
      ["#4", "Fix", "fail"],
      ["#3", "Look", "you"],
    ],
  );
  // The room is still red: something is broken.
  assert.equal(moodOf(lanes), "fail");
});

test("an agent on the issue that asks is answered before its pull request is reviewed", () => {
  const waiting = { liveRun: { id: "R9", status: "waiting" } };
  const issue = (of) =>
    item(1, [stage("review_ci", "attention")], { linkedPrItem: { number: 7 }, ...waiting, ...of });
  const pr = (state, of) =>
    item(7, [stage("review_ci", state)], {
      id: "pr:/r::7",
      kind: "pr",
      parentIssueId: "issue:/r::1",
      ...of,
    });
  const shown = (...flatItems) =>
    lanesOf({ flatItems }, { nowMs }).map((lane) => [lane.id, lane.ask]);
  const asks = issue({ ownRunAsks: true });
  assert.deepEqual(shown(asks, pr("attention")), [["issue:/r::1", "Answer"]]);

  // One with an agent of its own at work, or one that asks as well, keeps its lane.
  assert.deepEqual(shown(asks, pr("active")), [
    ["issue:/r::1", "Answer"],
    ["pr:/r::7", "Open"],
  ]);
  const other = { liveRun: { id: "R12", status: "waiting" } };
  assert.deepEqual(shown(asks, pr("attention", other)), [
    ["issue:/r::1", "Answer"],
    ["pr:/r::7", "Answer"],
  ]);

  // The run is the pull request's own: it is what asks.
  assert.deepEqual(shown(issue({ ownRunAsks: false }), pr("attention", waiting)), [
    ["issue:/r::1", "Open"],
    ["pr:/r::7", "Answer"],
  ]);
});

test("an issue whose pull request waits rests over it, and an agent on the issue speaks for both", () => {
  const pr = (state) =>
    item(7, [stage("review_ci", state)], {
      id: "pr:/r::7",
      kind: "pr",
      parentIssueId: "issue:/r::1",
    });
  const issue = item(1, [stage("review_ci", "attention")], { linkedPrItem: { number: 7 } });
  const [over, under] = lanesOf({ flatItems: [issue, pr("attention")] }, { nowMs });
  assert.deepEqual(
    [over.id, over.group, over.tone, over.ask, over.why, over.next],
    ["issue:/r::1", "next", "rest", "Open", "Goes on in pull request #7", []],
  );
  assert.deepEqual(
    [under.id, under.from, under.group, under.shelf, over.shelf],
    ["pr:/r::7", over.id, "you", "you", "you"],
  );

  // What the issue alone asks is not the pull request's to ask: it goes on waiting.
  const [asks, checks] = lanesOf({ flatItems: [issue, pr("active")] }, { nowMs });
  assert.deepEqual(
    [asks.group, asks.ask, asks.shelf, checks.group, checks.shelf, checks.from],
    ["you", "Review", "you", "work", "you", asks.id],
  );

  // Neither waits: the pull request's lane is the one that goes on.
  const calm = item(1, [stage("review_ci", "upcoming")], { linkedPrItem: { number: 7 } });
  const [rests] = lanesOf({ flatItems: [calm, pr("active")] }, { nowMs });
  assert.deepEqual([rests.group, rests.shelf, rests.stage], ["next", "work", "open_pr"]);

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
  assert.equal(plainTitle("Bump \u202ea"), "Bump [U+202E]a");
});

test("a lane stands under the one it came from, in the group of the most pressing", () => {
  // An issue that could start, whose pull request waits for the engineer, and two others.
  const issue = item(1, [stage("triage", "upcoming")], { linkedPrItem: { number: 7 } });
  const pull = item(7, [stage("merge", "attention")], {
    id: "pr:/r::7",
    kind: "pr",
    parentIssueId: "issue:/r::1",
    hubItem: { createdAt: "2026-12-02T00:00:00Z", priorityScore: 10 },
  });
  const urgent = item(2, [stage("plan", "failed")]);
  const later = item(3, [stage("triage", "upcoming")]);
  const lanes = lanesOf({ flatItems: [later, issue, pull, urgent] }, { nowMs });
  assert.deepEqual(
    lanes.map((lane) => [laneTag(lane), lane.group, lane.shelf, lane.depth, lane.from ?? null]),
    [
      ["#2", "you", "you", 0, null],
      ["#1", "next", "you", 0, null],
      ["#7", "you", "you", 1, "issue:/r::1"],
      ["#3", "next", "next", 0, null],
    ],
  );
});

test("the notes a pull request was opened for stand over it, ended where it began", () => {
  const born = Date.parse("2026-12-02T00:00:00Z") / 1000;
  const pull = item(7, [stage("merge", "attention")], {
    id: "pr:/r::7",
    kind: "pr",
    thread: { id: "R1" },
    hubItem: { createdAt: "2026-12-02T00:00:00Z", priorityScore: 10 },
  });
  const run = { id: "R1", title: "Cap the `fee`", agent: "Claude", startedAt: born - 600 };
  const runById = new Map([["R1", { ...run, endedAt: born - 60 }]]);
  const [notes, lane] = lanesOf({ flatItems: [pull] }, { nowMs, runById });
  assert.equal(lane.from, notes.id);
  assert.deepEqual(
    [notes.kind, laneTag(notes), notes.title, notes.group, notes.shelf, notes.ended, notes.source],
    ["note", "R1", "Cap the fee", "done", "you", born, true],
  );
  assert.deepEqual(
    notes.past.map((span) => [span.stage, span.from, span.to, span.agent]),
    [["run", born - 600, born - 60, "Claude"]],
  );
  assert.equal(notes.item, pull, "it opens the pull request");

  // A pipeline's thread is the item's own work, and an issue's pull request came from the issue.
  const piped = { ...pull, pipeline: { id: "R1" } };
  assert.equal(lanesOf({ flatItems: [piped] }, { nowMs, runById }).length, 1);
  const reviewed = { ...pull, prReviewPipeline: { id: "R1" } };
  assert.equal(lanesOf({ flatItems: [reviewed] }, { nowMs, runById }).length, 1);
  assert.equal(lanesOf({ flatItems: [pull] }, { nowMs }).length, 1, "a run not known");

  // A thread that took up a pull request already there did not lead to it.
  const late = new Map([["R1", { ...run, startedAt: born + 60 }]]);
  assert.equal(lanesOf({ flatItems: [pull] }, { nowMs, runById: late }).length, 1);
});

test("the plan an issue was published from stands over it, and its pull request under", () => {
  // Before the issue was opened (`item`).
  const MADE = Date.parse("2026-11-30T00:00:00Z") / 1000;
  const plan = {
    id: "P3",
    title: "Cache it",
    createdAt: MADE,
    publishedIssues: [{ number: 1 }],
  };
  const issue = item(1, [stage("implement", "active")], { plan });
  const pull = item(7, [stage("merge", "attention")], {
    id: "pr:/r::7",
    kind: "pr",
    parentIssueId: "issue:/r::1",
  });
  const lanes = lanesOf({ flatItems: [pull, issue] }, { nowMs });
  assert.deepEqual(
    lanes.map((lane) => [laneTag(lane), lane.kind, lane.shelf, lane.depth]),
    [
      ["Plan P3", "plan", "you", 0],
      ["#1", "issue", "you", 1],
      ["#7", "pr", "you", 2],
    ],
  );
  assert.equal(lanes[0].born, MADE);

  // A plan made for an issue that was there before is a stage of the issue.
  const asked = { ...plan, sourceIssue: { number: 1 } };
  const own = lanesOf(
    { flatItems: [item(1, [stage("plan", "active")], { plan: asked })] },
    { nowMs },
  );
  assert.deepEqual(own.map(laneTag), ["#1"]);
  const after = { ...plan, createdAt: NOW };
  assert.equal(lanesOf({ flatItems: [item(1, [], { plan: after })] }, { nowMs }).length, 1);

  // The broken colours the room though it stands under what it came from.
  const failing = { ...pull, timeline: item(7, [stage("merge", "failed")]).timeline };
  assert.equal(moodOf(lanesOf({ flatItems: [failing, issue] }, { nowMs })), "fail");
});

test("a pull request whose checks fail reads as failing while it waits for the engineer", () => {
  const review = (extra) => stage("review_ci", "attention", { checksFailing: true, ...extra });
  // A review to post leads its stage, and the lane says the checks fail first.
  const posting = laneOf(item(7, [review({ headline: "PR review ready · 2 findings" })]), {
    nowMs,
  });
  assert.equal(posting.tone, "fail");
  assert.equal(posting.why, "Checks failing · PR review ready · 2 findings");

  // The stage that fails for its checks says it once, in the lane's own words.
  const failing = laneOf(
    item(7, [
      stage("review_ci", "failed", { checksFailing: true, headline: "CI failing (2 failed)" }),
    ]),
    { nowMs },
  );
  assert.deepEqual(
    [failing.tone, failing.why, failing.ask],
    ["fail", "Checks failing (2 failed)", "Fix"],
  );

  // Passing checks, and a stage of another name, change nothing.
  const passing = laneOf(item(7, [stage("review_ci", "attention")]), { nowMs });
  assert.deepEqual([passing.tone, passing.why], ["you", "review_ci says"]);
  const other = laneOf(item(7, [stage("merge", "attention", { checksFailing: true })]), { nowMs });
  assert.equal(other.tone, "you");

  // While an agent works on it the lane is the agents', whatever the checks say.
  const working = laneOf(item(7, [stage("fix", "active"), review({ state: "upcoming" })]), {
    nowMs,
  });
  assert.deepEqual([working.group, working.tone, working.why], ["work", "work", "fix says"]);

  // Up next, with nothing asked of the engineer, it rests.
  const resting = laneOf(item(7, [review({ state: "upcoming" })]), { nowMs });
  assert.deepEqual([resting.group, resting.tone], ["next", "rest"]);
});

test("a lane whose pull request waits for a push asks for it", () => {
  const waits = (extra) => laneOf(item(7, [stage("review_ci", "attention", extra)]), { nowMs }).ask;
  assert.equal(waits({ next: "push" }), "Push");
  assert.equal(waits({ next: "review" }), "Review");
  // #297: a reviewed draft's stage says to mark it ready, and so does its button; what a
  // review found is fixed, and one not posted yet is submitted.
  assert.equal(waits({ next: "ready" }), "Mark ready");
  assert.equal(waits({ next: "fix" }), "Fix");
  assert.equal(waits({ next: "submit" }), "Submit");

  // Every step the stage names, whatever its state: a review that failed is run again, a
  // decision answered, a fix's gate approved, checks that ask for action looked at.
  const failed = (extra) => laneOf(item(7, [stage("review_ci", "failed", extra)]), { nowMs }).ask;
  assert.equal(failed({ next: "review" }), "Review");
  assert.equal(failed({ next: "fix-ci" }), "Fix");
  assert.equal(failed({}), "Fix");
  assert.equal(waits({ next: "respond" }), "Answer");
  assert.equal(waits({ next: "checks" }), "Look");
  const gated = item(7, [stage("review_ci", "attention", { next: "respond" })], {
    prReviewPipeline: { id: "R9", status: "awaitingGate" },
  });
  assert.equal(laneOf(gated, { nowMs }).ask, "Approve");
  // Another stage that says push is not the pull request's.
  assert.equal(
    laneOf(item(7, [stage("merge", "attention", { next: "push" })]), { nowMs }).ask,
    "Merge",
  );

  // A run that asks is answered first.
  const asked = item(7, [stage("review_ci", "attention", { next: "push" })], {
    liveRun: { id: "R2", status: "waiting" },
  });
  assert.equal(laneOf(asked, { nowMs }).ask, "Answer");
});

// A lane as lanesOf gives it, of repository `repoName`, with only what the order reads.
const bare = (id, repoName, ask, tone = "you", group = "you") => ({
  id,
  repoName,
  ask,
  awaitsAnswer: ask === "Answer",
  tone,
  group,
});

test("Space and Next go to an answer in any repository first, then the broken, then the rest", () => {
  const drawn = byRepository(
    [
      bare("web#11", "web", "Answer"),
      bare("api#8", "api", "Fix", "fail"),
      bare("api#2", "api", "Look"),
      bare("web#4", "web", "Review"),
      bare("api#9", "api", "Start", "work", "work"),
    ],
    "",
  );
  // The timeline still draws api before web.
  assert.deepEqual(
    drawn.map((lane) => lane.id),
    ["api#8", "api#2", "web#11", "web#4", "api#9"],
  );
  assert.deepEqual(
    nextLanes(drawn).map((lane) => lane.id),
    ["web#11", "api#8", "api#2", "web#4"],
  );
});

test("a Plan Gate and a permission wait for an answer as a question does", () => {
  const pipeline = { status: "awaitingGate", currentStage: "plan" };
  const gate = laneOf(item(3, [stage("plan", "attention")], { pipeline }), { nowMs });
  const asking = laneOf(
    item(5, [stage("implement", "attention")], { liveRun: { id: "R5", status: "waiting" } }),
    { nowMs },
  );
  const broken = laneOf(item(4, [stage("review_ci", "failed")]), { nowMs });
  const looks = laneOf(item(2, [stage("implement", "attention")]), { nowMs });

  // A fix's Plan Gate at the pull request's Review stage, too.
  const fixGate = laneOf(
    item(6, [stage("review_ci", "attention", { next: "respond" })], {
      prReviewPipeline: { id: "R6", status: "awaitingGate" },
    }),
    { nowMs },
  );
  assert.deepEqual(nextLanes([broken, looks, gate, asking, fixGate]).map(laneTag), [
    "#3",
    "#5",
    "#6",
    "#4",
    "#2",
  ]);
});

test("a decision a stopped review asks for says Answer but waits no more than a broken lane", () => {
  // No run of it stands still: the button's word is not what puts a lane first.
  const decision = laneOf(item(3, [stage("review_ci", "attention", { next: "respond" })]), {
    nowMs,
  });
  assert.equal(decision.ask, "Answer");
  const broken = laneOf(item(4, [stage("review_ci", "failed")]), { nowMs });
  assert.deepEqual(nextLanes([decision, broken]).map(laneTag), ["#4", "#3"]);
});

test("the runs whose changes are read lead to their own lane, never one that waits more", () => {
  const lane = (id, item) => ({ id, item, node: null });
  const waits = lane("a", { threadId: "R1", isActiveRepo: true });
  const other = lane("b", { pipeline: { id: "R5", stages: [] }, isActiveRepo: false });
  const notes = { ...lane("c", { threadId: "R5" }), source: true };
  const hard = lane("d", {
    isActiveRepo: true,
    pipeline: { id: "R3", implementRunId: "R5", stages: [{ runId: "R7" }, { runId: null }] },
  });
  const done = { id: "e", item: null, node: { key: "thread:R9" } };
  const lanes = [waits, other, notes, hard, done];

  // Another repository has an R5 of its own.
  assert.equal(laneOfRuns(lanes, ["R5"]), hard);
  assert.equal(laneOfRuns(lanes, ["R7"]), hard);
  assert.equal(laneOfRuns(lanes, ["R12", "R9"]), done);
  assert.equal(laneOfRuns(lanes, ["R12"]), null);

  // The pull request the work opened waits, its issue rests.
  const pull = { ...lane("f", { isActiveRepo: true, openedBy: { id: "R3" } }), group: "you" };
  assert.equal(laneOfRuns([...lanes, pull], ["R3"]), pull);
});

// #341: "Answer #13" is ambiguous when api#13 and web#13 both wait.
test("the dock's Next names the repository unless it is the open project's alone", () => {
  const lane = (extra) => ({ ask: "Answer", number: 13, repoName: "api", item: {}, ...extra });
  assert.equal(nextLabel(lane({ item: { isActiveRepo: true } })), "Answer #13");
  assert.equal(nextLabel(lane({ item: { isActiveRepo: false } })), "Answer api #13");
  assert.equal(
    nextLabel(lane({ item: { isActiveRepo: true } }), { manyRepos: true }),
    "Answer api #13",
  );
  assert.equal(nextLabel(lane({ repoName: "", number: null, tag: "Notes" })), "Answer Notes");
});

test("among equals the open project's lanes come first, and nothing else is stepped to", () => {
  const drawn = byRepository(
    [
      bare("api#1", "api", "Answer"),
      bare("web#2", "web", "Answer"),
      bare("api#3", "api", "Look", "fail"),
      bare("web#4", "web", "Look", "fail"),
      bare("web#5", "web", "Open", "rest", "next"),
      bare("api#6", "api", "Open", "done", "done"),
    ],
    "web",
  );
  assert.deepEqual(
    nextLanes(drawn).map((lane) => lane.id),
    ["web#2", "api#1", "web#4", "api#3"],
  );
  assert.deepEqual(nextLanes([]), []);
});

test("a pull request whose review is asked of the engineer stands before the others and is marked", () => {
  const pull = (number, extra = {}) => ({
    repoPath: "/web",
    repoName: "web",
    kind: "pullRequest",
    number,
    title: `Pull request ${number}`,
    url: `https://github.com/o/web/pull/${number}`,
    headOid: "abc",
    checks: [],
    priorityScore: number === 6 ? 90 : 10,
    ...extra,
  });
  const model = buildUnifiedHubModel({
    hubView: {
      repos: [{ path: "/web", name: "web", selected: true }],
      items: [pull(6), pull(2, { reviewAsked: true })],
    },
    activeRepoPath: "/web",
  });
  const lanes = orderLanes(lanesOf(model));
  assert.deepEqual(
    lanes.map((lane) => [lane.number, lane.group, lane.isAsked]),
    [
      [2, "you", true],
      [6, "you", false],
    ],
  );
  assert.match(lanes[0].why, /^Your review is asked for · Not reviewed/);
});

test("a review begun and not posted marks its open pull request once", () => {
  const pull = (number, extra) => ({ kind: "pullRequest", number, ...extra });
  const [alone, spoken, handed, gone, ended] = [
    pull(1),
    pull(2),
    pull(3),
    pull(4, { synthetic: true, closedOnGitHub: true }),
    pull(5),
  ];
  const lanes = [
    { id: "alone", kind: "pr", group: "you", item: { hubItem: alone } },
    { id: "spoken", kind: "issue", group: "work", item: { linkedPrItem: spoken } },
    { id: "issue", kind: "issue", group: "next", item: { linkedPrItem: handed } },
    { id: "handed", kind: "pr", group: "you", item: { hubItem: handed } },
    { id: "gone", kind: "pr", group: "you", item: { hubItem: gone } },
    { id: "ended", kind: "pr", group: "done", item: { hubItem: ended } },
    { id: "none", kind: "issue", group: "next", item: { hubItem: { kind: "issue", number: 6 } } },
    { id: "work", kind: "thread", group: "you" },
  ];
  markUnposted(lanes, () => true);
  const marked = lanes.filter((lane) => lane.isUnposted).map((lane) => lane.id);
  assert.deepEqual(marked, ["alone", "spoken", "handed"]);

  markUnposted(lanes, () => false);
  assert.ok(lanes.every((lane) => !lane.isUnposted));
});
