import assert from "node:assert/strict";
import test from "node:test";

import {
  buildUnifiedHubModel,
  issueStanding,
  openProjectOffHub,
  staleText,
  unifiedItemId,
} from "./hub-model.js";
import { pipelinesToRead, runToShowOf, unpushedFixOf } from "./hub-model-pipelines.js";
import { shownOnHub } from "./hub-model-plans.js";
import { waitingRunOf } from "./hub-model-runs.js";
import { reviewSubModeFor, resolveEmbeddedTarget } from "./hub-stages.js";
import { laneOf } from "./line-model.js";

test("joins issues with linked PRs, attaches linked plans (preferring parent role), and avoids double-counting", () => {
  const hubView = {
    repos: [
      { path: "/repo", name: "postil", selected: true },
      { path: "/unselected", name: "muted-repo", selected: false },
    ],
    items: [
      {
        repoPath: "/repo",
        repoName: "postil",
        kind: "issue",
        number: 82,
        title: "Stabilize E2E tests",
        priority: "P1",
        priorityScore: 80,
        linkedPr: { number: 165 },
      },
      {
        repoPath: "/repo",
        repoName: "postil",
        kind: "pullRequest",
        number: 165,
        title: "Stabilize E2E tests (#82)",
        priority: "P1",
        priorityScore: 82,
        isDraft: true,
        linkedIssues: [82],
        checks: [],
      },
      {
        repoPath: "/repo",
        repoName: "postil",
        kind: "pullRequest",
        number: 170,
        title: "Standalone docs polish",
        priority: "P3",
        priorityScore: 30,
        isDraft: false,
        reviewDecision: "APPROVED",
        linkedIssues: [],
        checks: [],
      },
      // Item belonging to a deselected repo must not inflate counts or appear in flatItems.
      {
        repoPath: "/unselected",
        repoName: "muted-repo",
        kind: "issue",
        number: 1,
        title: "Should be excluded",
        priority: "P0",
      },
    ],
  };

  const plans = [
    {
      id: "P1",
      repoPath: "/repo",
      repoName: "postil",
      title: "Plan for #82",
      status: "published",
      publishedIssues: [
        { role: "subIssue", number: 999 },
        { role: "parent", number: 82 },
      ],
      document: {
        summary: "Eliminate timing waits",
        steps: [{ path: "tests/e2e/page.test.js", change: "wait" }],
      },
    },
    {
      id: "P2",
      repoPath: "/repo",
      repoName: "postil",
      title: "Unified Timeline Hub",
      status: "ready",
      document: {
        summary: "3-column Hub",
        approach: "Timeline center",
        steps: [{ path: "ui/app.js", change: "unify" }],
      },
    },
  ];

  const pipelines = [
    {
      id: "R10",
      kind: "issue",
      number: 82,
      lane: "easy",
      status: "completed",
      currentStage: 0,
      stages: [{ kind: "implement", label: "Implementer", status: "completed", runId: "R10" }],
      implementRunId: "R10",
    },
    {
      id: "R12",
      kind: "pullRequest",
      number: 165,
      lane: "middle",
      writablePr: false,
      status: "failed",
      currentStage: 0,
      stages: [
        {
          kind: "reviewPropose",
          label: "Primary Reviewer",
          status: "failed",
          error: "blocked tool",
          runId: "R12",
        },
      ],
    },
  ];

  const model = buildUnifiedHubModel({
    hubView,
    pipelines,
    threads: {
      R10: {
        id: "R10",
        branch: "postil/r10",
        state: "open",
        tip: "abc",
        pullRequest: {
          url: "https://github.com/o/r/pull/165",
          state: "open",
          isDraft: true,
          lastPushed: "abc",
        },
      },
    },
    plans,
    activeRepoPath: "/repo",
  });

  // Unselected repo stays in `repos` (so user can re-enable it) with zero entries.
  assert.equal(model.repos.length, 2);
  assert.equal(model.repos[1].entries.length, 0);

  // Repo tree nests PR #165 under Issue #82 and keeps PR #170 standalone.
  assert.equal(model.repos[0].entries.length, 2);
  const issueEntry = model.repos[0].entries[0];
  assert.equal(issueEntry.item.id, unifiedItemId("issue", "/repo", 82));
  assert.equal(issueEntry.children.length, 1);
  assert.equal(issueEntry.children[0].id, unifiedItemId("pr", "/repo", 165));
  assert.equal(issueEntry.children[0].parentIssueId, issueEntry.item.id);

  // Plan P1 attaches to Issue #82 via parent published issue; P2 stays in draftPlans.
  assert.equal(issueEntry.item.plan?.id, "P1");
  assert.deepEqual(
    model.draftPlans.map((p) => p.id),
    ["plan:P2"],
  );

  // Issue #82 + nested PR #165 counts ONCE in attention, plus PR #170 (Merge) + P2 (Ready):
  // #82 (failed review_ci), #170 (merge attention), P2 (publish attention) = 3, NOT 4.
  assert.equal(issueEntry.item.timeline.defaultStageId, "review_ci");
  assert.equal(issueEntry.item.timeline.stages.find((s) => s.id === "review_ci").state, "failed");
  assert.equal(model.counts.attention, 3);
  assert.equal(model.badge.openCount, 3);
  assert.equal(model.counts.github, 3);
});

test("uses real Note wire shape, handles RunIndexEntry safely, prevents resurrecting closed pipelines, and deduplicates open-PR threads", () => {
  const model = buildUnifiedHubModel({
    hubView: {
      repos: [{ path: "/repo", name: "postil", selected: true }],
      items: [
        {
          repoPath: "/repo",
          repoName: "postil",
          kind: "pullRequest",
          number: 200,
          title: "Standalone thread PR",
          priority: "P2",
          isDraft: true,
          checks: [],
        },
      ],
    },
    pipelines: [
      // Active/gated missing pipeline IS synthesized.
      {
        id: "R1",
        kind: "issue",
        number: 99,
        title: "Offline gated issue",
        lane: "hard",
        status: "awaitingGate",
        currentStage: 1,
        stages: [
          { kind: "plan", label: "Architect", status: "completed", runId: "R1" },
          { kind: "planJudge", label: "Plan Judge", status: "completed", runId: "R2" },
        ],
        plan: { summary: "Refactor locks", steps: [] },
      },
      // Historical completed closed-issue pipeline (not in hubView.items) MUST NOT be resurrected!
      {
        id: "R3",
        kind: "issue",
        number: 50,
        title: "Old closed issue",
        lane: "easy",
        status: "completed",
        currentStage: 0,
        stages: [{ kind: "implement", label: "Implementer", status: "completed", runId: "R3" }],
      },
    ],
    // Mix RunIndexEntry (`followUpOf`, `reviewOf`, no `.entries`) with branched follow-ups.
    runs: [
      { id: "R1", status: "ended", title: "plan #99" },
      { id: "R2", status: "ended", followUpOf: "R1", title: "judge #99" },
      // Branched retry: R4 also follows R1 (stays owned by R1, never leaks to localWork).
      { id: "R4", status: "ended", followUpOf: "R1", title: "retry branch" },
      { id: "R5", status: "running", title: "Fix local typo" },
      // RunIndexEntry peer review on thread root R5 (must not crash `reviewOf`!).
      { id: "R6", status: "running", reviewOf: "R5", title: "Review R5" },
      // Ended read-only Ask thread must be retired from localWork.
      { id: "R7", status: "ended", readOnly: true, title: "How does lock work?" },
      // Standalone thread that opened PR #200 already in hubView attaches to PR #200.
      { id: "R8", status: "ended", title: "Standalone PR work" },
    ],
    threads: {
      R5: { id: "R5", state: "open", mode: "work", branch: "postil/r5", fork: "a", tip: "b" },
      R7: { id: "R7", state: "open", mode: "read", branch: "postil/r7" },
      R8: {
        id: "R8",
        state: "open",
        mode: "work",
        branch: "postil/r8",
        fork: "a",
        tip: "b",
        pullRequest: {
          url: "https://github.com/o/r/pull/200",
          state: "open",
          isDraft: true,
          lastPushed: "b",
        },
      },
    },
    // Real `Note` wire contract (`state.kind` + `intent`).
    notes: [
      { id: "N1", body: "Split slot lock", intent: "change", state: { kind: "open" } },
      { id: "N2", body: "Already sent", intent: "change", state: { kind: "sent", run: "R5" } },
      { id: "N3", body: "Resolved note", intent: "change", state: { kind: "resolved", run: "R5" } },
      { id: "N4", body: "Open ask note", intent: "ask", state: { kind: "open" } },
    ],
    activeRepoPath: "/repo",
  });

  // Historical closed pipeline R3 (#50) is NOT resurrected; gated #99 and PR #200 are shown.
  const repoIds = model.repos[0].entries.map((e) => e.item.id);
  assert.ok(repoIds.includes("issue:/repo::99"), `${repoIds}`);
  assert.ok(repoIds.includes("pr:/repo::200"), `${repoIds}`);
  assert.ok(!repoIds.includes("issue:/repo::50"), `closed pipeline resurrected: ${repoIds}`);

  // Standalone thread R8 attached to PR #200 rather than duplicating in localWork.
  assert.equal(model.byId.get("pr:/repo::200").thread?.id, "R8");

  // Local work keeps open-notes (N1) + live R5 (R2/R4 owned, R7 retired ask, R8 deduped).
  assert.deepEqual(
    model.localWork.map((item) => item.id),
    ["open-notes", "thread:R5"],
  );
  assert.deepEqual(
    model.localWork[0].openNotes.map((n) => n.id),
    ["N1"],
  );
  assert.equal(model.byId.get("thread:R5").postFixReview?.live, true);
});

test("buildUnifiedHubModel never resurrects closed PRs and honours pinnedWorkKeys", () => {
  const closedPipe = {
    id: "R30",
    kind: "issue",
    number: 30,
    lane: "middle",
    status: "completed",
    title: "Closed PR work",
  };
  const inFlightPipe = {
    id: "R31",
    kind: "issue",
    number: 31,
    lane: "middle",
    status: "completed",
    title: "Selected work during thread reload",
  };
  const endedAsk = {
    id: "R32",
    status: "ended",
    readOnly: true,
    title: "Explain lock order",
    entries: [],
  };

  // Without pinning: closed PR, undefined-thread completed pipeline, and ended Ask stay out.
  const base = buildUnifiedHubModel({
    hubView: { repos: [{ path: "/repo", name: "repo", selected: true }], items: [] },
    pipelines: [closedPipe, inFlightPipe],
    runs: [endedAsk],
    threads: {
      R30: { id: "R30", state: "open", pullRequest: { state: "closed" } },
    },
    activeRepoPath: "/repo",
  });
  assert.equal(base.byId.get("issue:/repo::30"), undefined);
  assert.equal(base.byId.get("issue:/repo::31"), undefined);
  assert.equal(base.byId.get("thread:R32"), undefined);

  // With pinning (e.g. active draft or in-flight thread reload): pinned keys stay mounted.
  const pinned = buildUnifiedHubModel({
    hubView: { repos: [{ path: "/repo", name: "repo", selected: true }], items: [] },
    pipelines: [closedPipe, inFlightPipe],
    runs: [endedAsk],
    threads: {
      R30: { id: "R30", state: "open", pullRequest: { state: "closed" } },
    },
    pinnedWorkKeys: new Set(["pipeline:R31", "thread:R32"]),
    activeRepoPath: "/repo",
  });
  assert.equal(pinned.byId.get("issue:/repo::30"), undefined);
  assert.ok(pinned.byId.get("issue:/repo::31"));
  assert.ok(pinned.byId.get("thread:R32"));
});

test("buildUnifiedHubModel preserves submitted read-only PR review alongside writable Fix PR and advances to Merge", () => {
  const olderFailedReview = {
    id: "R39",
    kind: "pullRequest",
    number: 18,
    lane: "easy",
    writablePr: false,
    status: "failed",
    title: "Fix lock order",
    createdAt: 50,
  };
  const submittedReview = {
    id: "R40",
    kind: "pullRequest",
    number: 18,
    lane: "easy",
    writablePr: false,
    status: "completed",
    title: "Fix lock order",
    prReviewSubmitted: { verdict: "requestChanges", commentsCount: 2, submittedAt: 150 },
    createdAt: 100,
  };
  const writableFix = {
    id: "R41",
    kind: "pullRequest",
    number: 18,
    lane: "easy",
    writablePr: true,
    status: "completed",
    title: "Fix lock order",
    createdAt: 200,
  };
  const model = buildUnifiedHubModel({
    hubView: {
      repos: [{ path: "/repo", name: "repo", selected: true }],
      items: [
        {
          repoPath: "/repo",
          repoName: "repo",
          kind: "pullRequest",
          number: 18,
          title: "Fix lock order",
          isDraft: false,
          reviewDecision: "CHANGES_REQUESTED",
          checks: [],
        },
      ],
    },
    pipelines: [olderFailedReview, submittedReview, writableFix],
    threads: {
      R41: {
        id: "R41",
        state: "open",
        fork: "aaa",
        tip: "bbb",
        pullRequest: {
          url: "https://github.com/o/r/pull/18",
          state: "open",
          isDraft: false,
          lastPushed: "bbb",
        },
      },
    },
    activeRepoPath: "/repo",
  });
  const pr = model.byId.get("pr:/repo::18");
  assert.equal(pr.pipeline.id, "R41");
  assert.equal(pr.prReviewPipeline.id, "R40");
  assert.equal(pr.submittedPrReview.submittedAt, 150);
  assert.equal(pr.timeline.defaultStageId, "merge");
  assert.equal(pr.timeline.stages.find((s) => s.id === "review_ci").state, "done");
  assert.equal(pr.timeline.stages.find((s) => s.id === "merge").state, "attention");

  // Issue with linked PR whose writable Fix PR has unpushed commits surfaces ahead on Review & CI
  // instead of reading the parent Issue's already-pushed thread and jumping to Merge.
  const issueModel = buildUnifiedHubModel({
    hubView: {
      repos: [{ path: "/repo", name: "repo", selected: true }],
      items: [
        {
          repoPath: "/repo",
          repoName: "repo",
          kind: "issue",
          number: 10,
          title: "Parent issue",
          checks: [],
        },
        {
          repoPath: "/repo",
          repoName: "repo",
          kind: "pullRequest",
          number: 18,
          title: "Fix lock order",
          isDraft: false,
          linkedIssues: [10],
          checks: [],
        },
      ],
    },
    pipelines: [
      {
        id: "R10",
        kind: "issue",
        number: 10,
        lane: "easy",
        status: "completed",
        title: "Parent issue",
        createdAt: 10,
      },
      submittedReview,
      writableFix,
    ],
    threads: {
      R10: {
        id: "R10",
        state: "open",
        fork: "aaa",
        tip: "bbb",
        pullRequest: {
          url: "https://github.com/o/r/pull/18",
          state: "open",
          isDraft: false,
          lastPushed: "bbb",
        },
      },
      R41: {
        id: "R41",
        state: "open",
        fork: "bbb",
        tip: "ccc",
        pullRequest: {
          url: "https://github.com/o/r/pull/18",
          state: "open",
          isDraft: false,
          lastPushed: "bbb",
        },
      },
    },
    activeRepoPath: "/repo",
  });
  const issue = issueModel.byId.get("issue:/repo::10");
  assert.equal(issue.prThread.id, "R41");

  // The pull request knows the issue's pipeline opened it; its own writable fix still works on
  // it, so that is the thread it is pushed and merged from.
  const pull = issueModel.byId.get("pr:/repo::18");
  assert.equal(pull.openedBy.id, "R10");
  assert.equal(pull.prThread, undefined);
  assert.equal(issue.timeline.defaultStageId, "review_ci");
  assert.equal(issue.timeline.stages.find((s) => s.id === "review_ci").state, "attention");
  assert.match(issue.timeline.stages.find((s) => s.id === "review_ci").headline, /Unpushed fixes/);
  assert.equal(issue.timeline.stages.find((s) => s.id === "merge").state, "upcoming");
});

test("a plan leaves with the issue it was published as, once that is read as closed", () => {
  const plan = {
    id: "P1",
    repoPath: "/r",
    title: "Reserve a book",
    status: "published",
    publishedIssues: [{ number: 10, role: "issue" }],
    updatedAt: 1000,
  };
  const plansShown = (over, lastSynced = 2000, pinnedWorkKeys = [], cutLists = []) => {
    const repos = [{ path: "/r", name: "r", selected: true, lastSynced, cutLists }];
    const model = buildUnifiedHubModel({
      hubView: { repos, items: [], events: [] },
      plans: [{ ...plan, ...over }],
      activeRepoPath: "/r",
      pinnedWorkKeys,
    });
    return model.draftPlans.length;
  };
  assert.equal(plansShown({}), 0, "closed");
  assert.equal(plansShown({}, 2000, ["plan:P1"]), 1, "text in it is not saved");
  assert.equal(plansShown({}, 1030), 1, "GitHub may not list it yet");
  assert.equal(plansShown({}, null), 1, "never read");
  assert.equal(plansShown({ publishedIssues: [] }), 1, "a draft");
  assert.equal(plansShown({ activeRunId: "R1" }), 1, "a planner is at it");
  const left = [{ id: "S1", title: "Second half", included: true }];
  assert.equal(plansShown({ subIssues: left }), 1, "part of it is not published");
  assert.equal(plansShown({}, 2000, [], ["issue"]), 1, "the list was cut");
  assert.equal(plansShown({}, 2000, [], ["pullRequest"]), 0);
});

test("an issue stands open, under a lane or a pull request, or is not listed", () => {
  const standing = (item, pipelines = [], threads = {}) => {
    const repos = [{ path: "/r", name: "r", selected: true, lastSynced: 2000 }];
    const items = item ? [{ kind: "issue", repoPath: "/r", number: 7, title: "x", ...item }] : [];
    const hubView = { repos, items, events: [] };
    const model = buildUnifiedHubModel({ hubView, pipelines, threads, activeRepoPath: "/r" });

    return issueStanding(model, "/r", 7);
  };
  const of = { kind: "issue", number: 7, createdAt: 10 };
  const lane = { ...of, id: "R1", lane: "easy", status: "failed", stages: [] };
  assert.equal(standing({}), "open");
  assert.equal(standing({}, [lane]), "lane");
  assert.equal(standing({}, [lane], { R1: { id: "R1", state: "discarded" } }), "open");
  assert.equal(standing({ linkedPr: { number: 9 } }), "pull");
  assert.equal(standing(null), null);
  const open = { R1: { id: "R1", state: "open", fork: "a", tip: "b" } };
  assert.equal(standing(null, [lane], open), null, "closed on GitHub, its lane left over");
  assert.equal(issueStanding(null, "/r", 7), null, "nothing read");
});

// #297: merging an issue's pull request takes the issue off the Hub at once, and the server
// retires the plan made for it; the page reads its plans after, and the plan stood alone for a
// moment, asking to be published.
test("a plan made for an issue leaves with it once the issue is read as closed", () => {
  const plan = {
    id: "P2",
    repoPath: "/r",
    title: "Page 2 skips a book",
    status: "ready",
    sourceIssue: { number: 2, title: "Page 2 skips a book", role: "source" },
    document: { goal: "Fix it", steps: [{ change: "Start at (N - 1) * per_page" }] },
    createdAt: 1000,
    updatedAt: 5000,
  };
  const issue = (number) => ({ kind: "issue", repoPath: "/r", number, title: "t" });
  const shown = (items, lastSynced = 2000, over = {}, cutLists = []) => {
    const repos = [{ path: "/r", name: "r", selected: true, lastSynced, cutLists }];
    const model = buildUnifiedHubModel({
      hubView: { repos, items, events: [] },
      plans: [{ ...plan, ...over }],
      activeRepoPath: "/r",
    });
    return [model.draftPlans.length, model.byId.get("issue:/r::2")?.plan?.id ?? null];
  };
  // Open: the plan is a stage of the issue.
  assert.deepEqual(shown([issue(2)]), [0, "P2"]);
  // Closed, even read before the plan last changed: it went with its issue.
  assert.deepEqual(shown([]), [0, null]);
  assert.deepEqual(shown([], null), [1, null], "never read");
  // Read before the plan was made, the list may predate its issue.
  assert.deepEqual(shown([], 900), [1, null], "read before the plan");
  assert.deepEqual(shown([], 2000, { createdAt: undefined }), [1, null], "made when, unknown");
  assert.deepEqual(shown([], 2000, { activeRunId: "R1" }), [1, null], "a planner is at it");
  assert.deepEqual(shown([], 2000, {}, ["issue"]), [1, null], "the list was cut");
});

test("an item knows the last run that could change its work, which a review is told old by", () => {
  const issue = { repoPath: "/repo", repoName: "postil", kind: "issue", number: 7, title: "Fees" };
  const build = (runs, stages) =>
    buildUnifiedHubModel({
      hubView: { repos: [{ path: "/repo", name: "postil", selected: true }], items: [issue] },
      pipelines: [
        { id: "R1", kind: "issue", number: 7, status: "completed", implementRunId: "R1", stages },
      ],
      runs,
      activeRepoPath: "/repo",
    }).byId.get("issue:/repo::7");
  const implement = { kind: "implement", status: "completed", runId: "R1" };
  const run = (id, extra = {}) => ({ id, status: "ended", ...extra });
  // Its review, and a stage that only reads, change nothing; a follow-up turn may.
  const reviewed = [run("R1"), run("R2", { reviewOf: "R1" })];
  assert.equal(build(reviewed, [implement]).workAt, 1);
  const read = { kind: "reviewPropose", status: "completed", runId: "R3", readOnly: true };
  assert.equal(build([...reviewed, run("R3")], [implement, read]).workAt, 1);
  const followed = [...reviewed, run("R4", { followUpOf: "R1" })];
  assert.equal(build(followed, [implement]).workAt, 4);
  const stage = (given) => given.timeline.stages.find((each) => each.id === "review_ci");
  assert.equal(stage(build(followed, [implement])).review.state, "none");
});

test("a fix a later review took the place of is still known not to be pushed", () => {
  const fix = (id, createdAt, extra = {}) => ({
    id,
    kind: "pullRequest",
    number: 18,
    writablePr: true,
    status: "completed",
    createdAt,
    stages: [
      { kind: "implement", agent: "Claude", status: "completed" },
      { kind: "review", agent: "Codex", status: "completed", readOnly: true },
    ],
    ...extra,
  });
  const review = {
    id: "R9",
    kind: "pullRequest",
    number: 18,
    writablePr: false,
    status: "completed",
    createdAt: 300,
  };
  const thread = (id, tip, extra = {}) => ({
    id,
    state: "open",
    fork: "aaa",
    tip,
    pullRequest: { url: "https://github.com/o/r/pull/18", state: "open", lastPushed: "aaa" },
    ...extra,
  });
  const threads = { R3: thread("R3", "bbb"), R9: thread("R9", "aaa") };
  assert.deepEqual(unpushedFixOf([fix("R3", 100), review], threads, review), {
    pipelineId: "R3",
    threadId: "R3",
    agent: "Claude",
    outdated: false,
    asks: null,
  });

  // GitHub's head is the one last pushed: the fix may be pushed. Moved on from it since, the
  // fix is out of date, and one that may still be pushed is told of before a newer such one.
  const read = (headOid) => ({ headOid, headAsOf: 1 });
  assert.equal(unpushedFixOf([fix("R3", 100)], threads, review, read("aaa")).outdated, false);
  assert.equal(unpushedFixOf([fix("R3", 100)], threads, review, read("ddd")).outdated, true);
  // Pushed from elsewhere: GitHub's head is the fix's tip, and nothing waits.
  assert.equal(unpushedFixOf([fix("R3", 100)], threads, review, read("bbb")), null);
  const moved = { ...threads, R5: thread("R5", "eee"), R6: thread("R6", "fff") };
  moved.R5.pullRequest = { ...moved.R5.pullRequest, lastPushed: "ddd" };
  const older = unpushedFixOf([fix("R5", 100), fix("R6", 200)], moved, review, read("ddd"));
  assert.deepEqual([older.pipelineId, older.outdated], ["R5", false]);

  // A newer fix pushed from here moved the pull request on, which the Hub reads only later: not
  // while the push settles, nor from a sync before it. One read after it is believed instead.
  const pushedAt = (id, tip, lastPushed, lastPushedAt) => {
    const made = thread(id, tip);

    return { ...made, pullRequest: { ...made.pullRequest, lastPushed, lastPushedAt } };
  };
  const since = { R3: pushedAt("R3", "bbb", "aaa", 10), R4: pushedAt("R4", "ccc", "ccc", 20) };
  const newer = fix("R4", 200);
  const outdated = (item) =>
    unpushedFixOf([fix("R3", 100), newer], since, newer, item)?.outdated ?? null;
  assert.equal(outdated({ headOid: "aaa", headAsOf: 15 }), true);
  assert.equal(outdated({ headOid: "aaa", headAsOf: 25, settling: true }), true);
  assert.equal(outdated(null), true);
  assert.equal(outdated({ headOid: "aaa", headAsOf: 25 }), false);
  assert.equal(outdated({ headOid: "bbb", headAsOf: 25 }), null);

  // The newest of two that wait, and no agent named when no stage that writes names one.
  const two = { ...threads, R4: thread("R4", "ccc") };
  assert.equal(
    unpushedFixOf([fix("R3", 100), fix("R4", 200, { stages: [] }), review], two, review).pipelineId,
    "R4",
  );
  assert.equal(unpushedFixOf([fix("R4", 200, { stages: [] })], two, review).agent, "");
  const none = (list, given, shown = review) =>
    assert.equal(unpushedFixOf(list, given, shown), null);
  // Pushed, with nothing ever pushed, discarded, its pull request closed, or with no thread.
  none([fix("R3", 100)], { R3: thread("R3", "aaa") });
  none([fix("R3", 100)], { R3: thread("R3", "bbb", { pullRequest: { state: "open" } }) });
  none([fix("R3", 100)], { R3: thread("R3", "bbb", { state: "discarded" }) });
  none([fix("R3", 100)], {
    R3: thread("R3", "bbb", { pullRequest: { state: "merged", lastPushed: "aaa" } }),
  });
  none([fix("R3", 100)], { R3: thread("R3", null) });
  none([fix("R3", 100)], {});
  none([fix("R3", 100)], null);
  none(null, threads);

  // The pipeline the item stands for is read by the item itself; one at work is not waiting,
  // and one that only reads has no commits of its own.
  none([fix("R3", 100)], threads, fix("R3", 100));
  none([fix("R3", 100, { status: "running" })], threads);
  none([fix("R3", 100, { writablePr: false })], threads);

  const modelOf = (extra) =>
    buildUnifiedHubModel({
      hubView: {
        repos: [{ path: "/repo", name: "repo", selected: true }],
        items: [
          {
            repoPath: "/repo",
            repoName: "repo",
            kind: "pullRequest",
            number: 18,
            title: "Fix lock order",
            isDraft: false,
            checksState: "failing",
            checks: [{ name: "unit", status: "COMPLETED", conclusion: "FAILURE" }],
            ...extra,
          },
        ],
      },
      pipelines: [fix("R3", 100), review],
      threads,
      activeRepoPath: "/repo",
    });
  const pr = modelOf({ headOid: "aaa" }).byId.get("pr:/repo::18");
  assert.equal(pr.pipeline.id, "R9", "the later review stands for the pull request");
  assert.deepEqual(pr.unpushedFix, {
    pipelineId: "R3",
    threadId: "R3",
    agent: "Claude",
    outdated: false,
    asks: null,
  });
  const stage = pr.timeline.stages.find((each) => each.id === "review_ci");
  assert.deepEqual(
    [stage.next, stage.headline, stage.checksFailing],
    ["push", "A fix by Claude is not pushed yet", true],
  );

  // The pull request moved on past the head the fix was made on, and its checks pass: the fix
  // is out of date and leads nothing; what the pull request is at does.
  const passing = {
    checksState: "passing",
    checks: [],
    headOid: "ddd",
    headAsOf: 1,
    mergeable: "MERGEABLE",
  };
  const movedOn = modelOf(passing).byId.get("pr:/repo::18");
  assert.equal(movedOn.unpushedFix.outdated, true);

  // A head the Hub has not read since the fix's push was recorded, or while it settles, says
  // nothing: the fix may still be pushed.
  const unread = { ...passing, headAsOf: undefined };
  assert.equal(modelOf(unread).byId.get("pr:/repo::18").unpushedFix.outdated, false);
  const settling = { ...passing, settling: true };
  assert.equal(modelOf(settling).byId.get("pr:/repo::18").unpushedFix.outdated, false);
  const now = movedOn.timeline.stages.find((each) => each.id === "review_ci");
  assert.deepEqual([now.next, now.headline], ["submit", "PR review clean · ready to submit"]);
});

test("a pull request knows the issue pipeline that opened it only while that thread still works", () => {
  const modelWith = (state, { pull = {}, tip = "bbb", status = "completed" } = {}) =>
    buildUnifiedHubModel({
      hubView: {
        repos: [{ path: "/repo", name: "repo", selected: true }],
        items: [
          {
            repoPath: "/repo",
            repoName: "repo",
            kind: "issue",
            number: 22,
            title: "Fees are rounded twice",
            linkedPr: { number: 23 },
          },
          {
            repoPath: "/repo",
            repoName: "repo",
            kind: "pullRequest",
            number: 23,
            title: "Round the fees once",
            isDraft: false,
            linkedIssues: [22],
            checks: [],
            ...pull,
          },
        ],
      },
      pipelines: [{ id: "R57", kind: "issue", number: 22, lane: "easy", status, createdAt: 1 }],
      threads: {
        R57: {
          id: "R57",
          state,
          mode: "work",
          fork: "aaa",
          tip,
          pullRequest: { url: "https://github.com/o/r/pull/23", state: "open", lastPushed: "bbb" },
        },
      },
      activeRepoPath: "/repo",
    }).byId.get("pr:/repo::23");
  const open = modelWith("open");
  assert.equal(open.openedBy.id, "R57");
  assert.equal(open.prThread.id, "R57");

  // Discarded with its pull request still open: nothing here can merge it.
  const discarded = modelWith("discarded");
  assert.equal(discarded.openedBy, undefined);
  assert.equal(discarded.prThread, undefined);

  // Commits made there since, on a head the pull request moved on from: its page says so.
  const moved = { headOid: "ddd", headAsOf: 1 };
  assert.deepEqual(modelWith("open", { pull: moved, tip: "ccc" }).unpushedFix, {
    pipelineId: "R57",
    threadId: "R57",
    agent: "",
    outdated: true,
    asks: null,
    opened: true,
  });
  // Not while they may still be pushed, with none made, at work, or discarded.
  const still = { headOid: "bbb", headAsOf: 1 };
  assert.equal(modelWith("open", { pull: still, tip: "ccc" }).unpushedFix, null);
  assert.equal(modelWith("open", { pull: moved }).unpushedFix, null);
  assert.equal(modelWith("open", { pull: moved, tip: "ccc", status: "running" }).unpushedFix, null);
  assert.equal(modelWith("discarded", { pull: moved, tip: "ccc" }).unpushedFix, null);
});

// #311: in a repository that is not open no thread is read: the issue pipeline's summary says
// whether its thread opened the pull request and still works, and so merges it in place.
test("another repository's pull request knows the issue pipeline that opened it from its summary", () => {
  const modelWith = (threadState) =>
    buildUnifiedHubModel({
      hubView: {
        repos: [
          { path: "/repo", name: "repo", selected: true },
          { path: "/api", name: "api", selected: true },
        ],
        items: [
          {
            repoPath: "/api",
            repoName: "api",
            kind: "issue",
            number: 22,
            title: "Fees are rounded twice",
            linkedPr: { number: 23 },
            pipeline: {
              id: "R57",
              lane: "easy",
              status: "completed",
              stages: [],
              threadState,
              pullRequest: { url: "https://github.com/o/api/pull/23", state: "open" },
            },
          },
          {
            repoPath: "/api",
            repoName: "api",
            kind: "pullRequest",
            number: 23,
            title: "Round the fees once",
            isDraft: false,
            linkedIssues: [22],
            checks: [],
          },
        ],
      },
      activeRepoPath: "/repo",
    }).byId.get("pr:/api::23");
  const open = modelWith("open");
  assert.equal(open.openedBy.id, "R57");
  assert.equal(open.prThread, undefined);
  assert.equal(modelWith("discarded").openedBy, undefined);
});

// Issue #270: the page reads no run of a repository that is not open, so the Hub's own word that
// a run of the pipeline waits for an answer is what puts the item before the engineer.
test("another repository's pipeline whose agent waits for an answer is the engineer's to answer", () => {
  const waiting = {
    runId: "R2",
    kind: "question",
    title: "Return 400 or 422?",
    agent: "Fake",
    startedAt: 1_800_000_000,
  };
  const pipelineOf = (extra) => ({
    id: "R1",
    lane: "easy",
    status: "running",
    currentStage: 0,
    createdAt: 1_799_999_000,
    activeRunId: "R2",
    stages: [
      { kind: "implement", label: "Implementer", agent: "Fake", status: "running", runId: "R2" },
      { kind: "review", label: "Reviewer", agent: "Fake", status: "pending" },
    ],
    ...extra,
  });
  const laneWith = (extra, activeRepoPath = "/repo") => {
    const issue = {
      repoPath: "/other",
      repoName: "other",
      kind: "issue",
      number: 7,
      title: "Fees",
      pipeline: pipelineOf(extra),
    };
    const repos = [
      { path: "/repo", name: "postil", selected: true },
      { path: "/other", name: "other", selected: true },
    ];
    const model = buildUnifiedHubModel({ hubView: { repos, items: [issue] }, activeRepoPath });
    const item = model.byId.get("issue:/other::7");

    return { item, lane: laneOf(item, { nowMs: 1_800_000_100_000 }) };
  };

  const working = laneWith({});
  assert.equal(working.lane.group, "work", "at work while nothing waits");
  assert.equal(working.item.liveRun, null);

  const asks = laneWith({ waiting });
  assert.equal(asks.lane.group, "you");
  assert.equal(asks.lane.ask, "Answer");
  assert.equal(asks.lane.why, "Question: Return 400 or 422?");
  assert.equal(asks.item.liveRun.id, "R2");
  assert.equal(asks.item.timeline.stages.find((s) => s.id === "implement").state, "attention");

  const permission = laneWith({ waiting: { ...waiting, kind: "permission", title: "Edit a.rs" } });
  assert.equal(permission.lane.why, "Permission needed: Edit a.rs");

  assert.equal(waitingRunOf(null), null);
  assert.equal(waitingRunOf({ waiting: {} }), null, "no run named");
  assert.equal(waitingRunOf(pipelineOf({ waiting })).status, "waiting");
});

test("the open project is off the Hub when neither it nor a worktree of its clone is listed", () => {
  const repos = [{ path: "/a/postil", memoryRepo: "postil" }];
  assert.equal(openProjectOffHub(repos, { root: "/a/postil", memoryRepo: "postil" }), false);
  assert.equal(openProjectOffHub(repos, { root: "/a/postil-wt", memoryRepo: "postil" }), false);
  assert.equal(openProjectOffHub(repos, { root: "/b/local", memoryRepo: null }), true);
  assert.equal(openProjectOffHub(repos, { root: "/b/other", memoryRepo: "other" }), true);
  assert.equal(openProjectOffHub([], { root: "/b/local" }), false, "an empty Hub asks anyway");
  assert.equal(openProjectOffHub(repos, null), false, "no project open");
});

// #298: plans are kept for every repository in one file, and one made in a clone the Hub does
// not watch stood on the timeline under that clone's head. The Hub shows the open project and
// the repositories it watches; the plan comes back once its clone is added.
test("the Hub shows plans and items of the open project and its watched repositories only", () => {
  const plan = (id, repoPath) => ({ id, repoPath, repoName: id, title: `Plan ${id}` });
  const plans = [
    plan("P1", "/open"),
    plan("P2", "/watched"),
    plan("P3", "/stray"),
    plan("P4", "/muted"),
    { id: "P5", title: "Names no repository" },
  ];
  const issue = (repoPath, number) => ({ repoPath, repoName: "x", kind: "issue", number });
  const build = (repos) =>
    buildUnifiedHubModel({
      hubView: { repos, items: [issue("/watched", 1), issue("/stray", 2)] },
      plans,
      activeRepoPath: "/open",
    });
  const watched = [
    { path: "/watched", name: "watched", selected: true },
    { path: "/muted", name: "muted", selected: false },
  ];
  const model = build(watched);
  assert.deepEqual(
    model.draftPlans.map((each) => each.plan.id),
    ["P1", "P2", "P5"],
  );
  assert.deepEqual(
    model.flatItems.filter((each) => each.kind === "issue").map((each) => each.id),
    ["issue:/watched::1"],
    "an item a reply still carries for a repository taken off the Hub has no lane",
  );
  assert.ok(!model.repos.some((repo) => repo.path === "/stray"));

  // Added to the Hub, the clone's plan and issue are back.
  const added = build([...watched, { path: "/stray", name: "stray", selected: true }]);
  assert.ok(added.draftPlans.some((each) => each.plan.id === "P3"));
  assert.ok(added.byId.has("issue:/stray::2"));

  const repos = new Map(watched.map((repo) => [repo.path, repo]));
  assert.equal(shownOnHub("/open", repos, "/open"), true);
  assert.equal(shownOnHub("/watched", repos, "/open"), true);
  assert.equal(shownOnHub("/muted", repos, "/open"), false);
  assert.equal(shownOnHub("/stray", repos, "/open"), false);
  assert.equal(shownOnHub(undefined, repos, "/open"), true);

  // A plan still planning, or whose page is open, stays: taking its repository off the Hub
  // strands no agent waiting there.
  const running = buildUnifiedHubModel({
    hubView: { repos: watched, items: [] },
    plans: [{ ...plan("P6", "/stray"), activeRunId: "r1" }, plan("P7", "/muted")],
    activeRepoPath: "/open",
    pinnedWorkKeys: ["plan:P7"],
  });
  assert.deepEqual(
    running.draftPlans.map((each) => each.plan.id),
    ["P6", "P7"],
  );
});

test("what could not be read again is named, with each reason once", () => {
  assert.equal(staleText(new Map()), "");
  assert.match(staleText(new Map([["hub", "no"]])), /read the Hub, .* old or missing\. .*\(no\)$/);
  assert.match(staleText(new Map([["hub", ""]])), /trying\.$/);
  assert.match(
    staleText(
      new Map([
        ["pipelines", "Load failed"],
        ["projects", "Load failed"],
        ["autopilot", "busy"],
      ]),
    ),
    /read Autopilot, your projects and the open project's pipelines, .*\(Load failed; busy\)$/,
  );
});

// The review of a pull request of a repository that is not open is known by its summary, which
// says how many findings it left: it read as clean, whatever it had found.
test("another repository's review with findings is not said to be clean", () => {
  const stageWith = (findingsCount, prReviewSubmitted) => {
    const model = buildUnifiedHubModel({
      hubView: {
        repos: [
          { path: "/repo", name: "repo", selected: true },
          { path: "/web", name: "web", selected: true },
        ],
        items: [
          {
            repoPath: "/web",
            repoName: "web",
            kind: "pullRequest",
            number: 7,
            title: "Say 0 copies",
            checks: [],
            pipeline: {
              id: "R11",
              lane: "easy",
              status: "completed",
              currentStage: 0,
              stages: [],
              prReviewSubmitted,
              writablePr: false,
              threadState: "discarded",
              findingsCount,
            },
          },
        ],
      },
      activeRepoPath: "/repo",
    });

    return model.byId.get("pr:/web::7").timeline.stages.find((stage) => stage.id === "review_ci");
  };

  const found = stageWith(3);
  assert.deepEqual([found.next, found.headline], ["submit", "PR review ready · 3 findings"]);
  assert.deepEqual([found.review.state, found.review.findings], ["open", 3]);
  assert.equal(stageWith(0).headline, "PR review clean · ready to submit");

  // Posted, what it said on GitHub counts, not that it was posted.
  const posted = stageWith(3, { verdict: "comment", commentsCount: 2, submittedAt: 1 });
  assert.equal(posted.next, "fix");
  assert.match(posted.headline, /2 findings/);
});

test("a pipeline that failed or was stopped, its item closed, shows until its thread has ended", () => {
  const ended = {
    id: "R18",
    kind: "issue",
    number: 17,
    lane: "easy",
    title: "Closed since",
    currentStage: 0,
    stages: [{ kind: "implement", label: "Implementer", status: "failed", runId: "R18" }],
  };
  const shows = (status, state) =>
    buildUnifiedHubModel({
      hubView: { repos: [{ path: "/repo", name: "repo", selected: true }], items: [] },
      pipelines: [{ ...ended, status }],
      threads: state ? { R18: { id: "R18", mode: "work", fork: "a", tip: "a", state } } : {},
      activeRepoPath: "/repo",
    }).byId.has("issue:/repo::17");

  // With no commit of its own a thread may still hold edits that could not be committed.
  for (const status of ["failed", "stopped"]) {
    for (const state of ["open", "evicted", null]) assert.ok(shows(status, state), status);
    for (const state of ["discarded", "applied"]) assert.ok(!shows(status, state), status);
  }
});

// The work goes on, as nobody here ended it: its lane says that its issue is closed.
test("work whose issue closed on GitHub since it began says so, once a whole list lacks it", () => {
  const pipe = {
    id: "R1",
    kind: "issue",
    number: 1,
    status: "running",
    createdAt: 1000,
    stages: [{ kind: "implement", label: "Implementer", status: "running", runId: "R1" }],
  };
  const issue = (number) => ({ kind: "issue", repoPath: "/r", number, title: "t" });
  const says = (lastSynced, items = [], cutLists = []) => {
    const model = buildUnifiedHubModel({
      hubView: { repos: [{ path: "/r", name: "r", selected: true, lastSynced, cutLists }], items },
      pipelines: [pipe],
      activeRepoPath: "/r",
    });
    const item = model.byId.get("issue:/r::1");

    return [
      item.hubItem.closedOnGitHub ?? false,
      laneOf(item).why.startsWith("Issue closed on GitHub"),
    ];
  };

  assert.deepEqual(says(2000), [true, true]);
  assert.deepEqual(says(900), [false, false], "read before it began");
  assert.deepEqual(says(2000, [], ["issue"]), [false, false], "the list was cut");
  assert.deepEqual(says(2000, [issue(1)]), [false, false], "open");
});

test("of two pull requests that close an issue, the page shows the one the server names", () => {
  const pull = (number) => ({
    kind: "pullRequest",
    repoPath: "/r",
    number,
    title: `PR ${number}`,
    linkedIssues: [1],
    checks: [],
  });
  const issue = { kind: "issue", repoPath: "/r", number: 1, title: "t", linkedPr: { number: 8 } };
  const model = buildUnifiedHubModel({
    hubView: {
      repos: [{ path: "/r", name: "r", selected: true }],
      items: [issue, pull(7), pull(8)],
    },
    activeRepoPath: "/r",
  });

  assert.equal(model.byId.get("issue:/r::1").linkedPrItem.number, 8);
});

// The stage an item opens on and the work it shows there, for an issue whose own agent asks.
const opensOn = ({ status, asking, pull = {}, ofPull = [] }) => {
  const stages = [
    { kind: "implement", label: "Implementer", agent: "claude", status, runId: "R1" },
  ];
  const model = buildUnifiedHubModel({
    hubView: {
      repos: [{ path: "/r", name: "r", selected: true }],
      items: [
        { kind: "issue", repoPath: "/r", number: 1, title: "t", linkedPr: { number: 7 } },
        {
          kind: "pullRequest",
          repoPath: "/r",
          number: 7,
          title: "PR 7",
          linkedIssues: [1],
          checks: [],
          ...pull,
        },
      ],
    },
    pipelines: [{ id: "R1", kind: "issue", number: 1, status, currentStage: 0, stages }, ...ofPull],
    runs: [{ id: "R1", status: "ended", entries: [] }, asking].filter(
      (run, at, all) => all.findLastIndex(({ id }) => id === run.id) === at,
    ),
    activeRepoPath: "/r",
  });
  const item = model.byId.get("issue:/r::1");
  const { defaultStageId } = item.timeline;
  const stage = item.timeline.stages.find(({ id }) => id === defaultStageId);
  const reviewSubMode = reviewSubModeFor(item, stage);

  return {
    stage: stage.id,
    key: resolveEmbeddedTarget(item, stage, { reviewSubMode })?.key,
    why: laneOf(item).why,
  };
};
const question = { kind: "question", request: 1, message: "Which?", fields: {} };

test("an issue whose reviewer asks opens on the work with the question, not on the review of its pull request", () => {
  const asking = {
    id: "R3",
    status: "waiting",
    review: { of: "R1", reviewer: 1, reviewers: 1 },
    entries: [question],
  };
  const read = {
    id: "R5",
    kind: "pullRequest",
    number: 7,
    status: "completed",
    currentStage: 0,
    stages: [{ kind: "reviewPropose", status: "completed", runId: "R5", readOnly: true }],
  };
  assert.deepEqual(opensOn({ status: "completed", asking, ofPull: [read] }), {
    stage: "review_ci",
    key: "pipeline:R1",
    why: "Question: Which?",
  });
});

test("an issue whose agent asks opens on the question, though its pull request's checks fail", () => {
  const asking = { id: "R1", status: "waiting", entries: [question] };
  const pull = { checksState: "failing", checks: [{ name: "t", conclusion: "FAILURE" }] };
  assert.deepEqual(opensOn({ status: "running", asking, pull }), {
    stage: "implement",
    key: "pipeline:R1",
    why: "Checks failing · Question: Which?",
  });
});

// GitHub closes a pull request whose head branch is deleted or renamed: a fix not pushed yet is
// then nowhere else, and Postil keeps its thread until the engineer ends it.
const ENDED_PULL = "https://github.com/o/r/pull/69";

const pipeOn69 = (id, over = {}) => ({
  id,
  kind: "pullRequest",
  number: 69,
  status: "completed",
  writablePr: true,
  createdAt: 1000,
  stages: [{ kind: "implement", label: "Implementer", status: "completed", runId: id }],
  ...over,
});

const threadOn69 = ({ id = "R33", tip = "b", state = "open", pullState = "closed" } = {}) => ({
  id,
  mode: "work",
  fork: "a",
  tip,
  state,
  pullRequest: { url: ENDED_PULL, state: pullState, lastPushed: "a" },
});

// The one item of a repository whose list, read after the work began, has none.
function endedItem({ pipelines = [], threads = [threadOn69()], runs = [] }) {
  const model = buildUnifiedHubModel({
    hubView: { repos: [{ path: "/r", name: "r", selected: true, lastSynced: 2000 }], items: [] },
    pipelines,
    runs,
    threads: Object.fromEntries(threads.map((thread) => [thread.id, thread])),
    activeRepoPath: "/r",
  });

  return [...model.byId.values()][0];
}

const headlinesOf = (item) =>
  Object.fromEntries(item.timeline.stages.map((stage) => [stage.id, stage.headline]));

test("work whose pull request ended waits for the engineer while it holds commits never pushed", () => {
  const pipelines = [pipeOn69("R33")];
  for (const [pullState, words] of [
    ["closed", "Closed"],
    ["merged", "Merged"],
  ]) {
    const item = endedItem({ pipelines, threads: [threadOn69({ pullState })] });
    const says = headlinesOf(item);
    assert.equal(item.hubItem.endedAs, pullState);
    assert.equal(says.triage, `PR #69 · ${words} on GitHub`);
    assert.equal(says.fix, "Implemented · commits not pushed");
    assert.equal(says.merge, `${words} with commits not pushed`);

    const { group, ask } = laneOf(item);
    assert.deepEqual([group, ask], ["you", "Look"], "there is nothing to merge");
  }

  for (const over of [{ tip: "a" }, { state: "discarded" }, { state: "applied" }]) {
    assert.equal(endedItem({ pipelines, threads: [threadOn69(over)] }), undefined);
  }
});

test("a note's thread whose pull request ended stays for its commits never pushed", () => {
  const runs = [{ id: "R33", status: "ended", title: "A note", entries: [] }];
  const item = endedItem({ runs });
  assert.equal(headlinesOf(item).apply_or_pr, "PR #69 closed with commits not pushed");
  assert.equal(laneOf(item).group, "you");
  assert.equal(endedItem({ runs, threads: [threadOn69({ tip: "a" })] }), undefined);
});

test("commits never pushed show behind a newer review of the pull request that ended", () => {
  const review = pipeOn69("R40", { writablePr: false, createdAt: 1500 });
  for (const prReviewSubmitted of [{ findingsCount: 0, submittedAt: 1600 }, null]) {
    const pipelines = [pipeOn69("R33"), { ...review, prReviewSubmitted }];
    assert.equal(endedItem({ pipelines }).pipeline.id, "R33");
  }
});

test("work kept from a pull request that ended never hides newer work on an open issue", () => {
  const issuePipe = (id, createdAt) =>
    pipeOn69(id, { kind: "issue", writablePr: false, createdAt });
  const model = buildUnifiedHubModel({
    hubView: {
      repos: [{ path: "/r", name: "r", selected: true, lastSynced: 2000 }],
      items: [{ repoPath: "/r", kind: "issue", number: 69, title: "Again" }],
    },
    pipelines: [issuePipe("R1", 1000), issuePipe("R9", 1500)],
    threads: {
      R1: threadOn69({ id: "R1" }),
      R9: { id: "R9", mode: "work", fork: "a", tip: "c", state: "open" },
    },
    activeRepoPath: "/r",
  });
  assert.equal(model.byId.get("issue:/r::69").pipeline.id, "R9");
});

// An item takes the live run of its pull request, or of another thread of that, as its own.
test("a decision nobody answered waits for the engineer whatever else runs on the item", () => {
  const issue = { kind: "issue", repoPath: "/r", number: 5, title: "Fees" };
  const pull = { kind: "pullRequest", repoPath: "/r", number: 7, title: "Fees, again" };
  const asks = (more) => ({
    id: "R1",
    lane: "easy",
    status: "needsDecision",
    currentStage: 0,
    stages: [{ kind: "implement", label: "Implementer", status: "completed", runId: "R1" }],
    createdAt: 1,
    ...more,
  });
  const itemOf = (id, { items, ...work }) => {
    const hubView = { repos: [{ path: "/r", name: "r", selected: true }], items };
    const item = buildUnifiedHubModel({ hubView, ...work, activeRepoPath: "/r" }).byId.get(id);
    assert.ok(item.liveRun, "something runs on it");

    return item;
  };
  const ended = { id: "R1", status: "ended" };

  // Its own answer is being carried out.
  const lane = asks({ kind: "issue", number: 5 });
  const answer = { id: "R2", status: "running", followUpOf: "R1" };
  const own = { items: [issue], pipelines: [lane], runs: [ended, answer] };
  assert.equal(laneOf(itemOf("issue:/r::5", own)).group, "work");

  // A review of the issue's pull request runs.
  const review = {
    ...asks({ id: "R9", kind: "pullRequest", number: 7, status: "running" }),
    stages: [{ kind: "review", label: "Reviewer", status: "running", runId: "R9", readOnly: true }],
  };
  const reviewed = {
    items: [{ ...issue, linkedPr: { number: 7 } }, pull],
    pipelines: [lane, review],
    runs: [ended, { id: "R9", status: "running" }],
  };
  assert.equal(laneOf(itemOf("issue:/r::5", reviewed)).group, "you");

  // Another thread, whose open pull request it is, goes on.
  const pullRequest = { url: "https://github.com/o/r/pull/7", state: "open" };
  const beside = {
    items: [pull],
    pipelines: [asks({ kind: "pullRequest", number: 7, writablePr: true })],
    runs: [
      ended,
      { id: "R20", status: "ended" },
      { id: "R21", status: "running", followUpOf: "R20" },
    ],
    threads: { R20: { id: "R20", state: "open", pullRequest } },
  };
  const { stages } = itemOf("pr:/r::7", beside).timeline;
  assert.equal(stages.find(({ id }) => id === "fix").headline, "Agent needs your decision");
});

test("what runs or waits on a pull request that left GitHub's list still says so", () => {
  const review = { writablePr: false };
  const laneWith = (over, threads = []) =>
    laneOf(endedItem({ pipelines: [pipeOn69("R33", over)], threads })).group;
  assert.equal(laneWith({ ...review, status: "running" }), "work");
  assert.equal(laneWith({ ...review, status: "needsDecision" }), "you");
  assert.equal(laneWith(review), "you", "a review to submit");

  // A fix at work on one that closed is for the engineer to see, not hidden while it runs.
  assert.equal(laneWith({ status: "running" }, [threadOn69({ tip: "a" })]), "you");
});

test("a pipeline another window started or moved on is read, of the open project alone", () => {
  const item = (repoPath, id, status) => ({ repoPath, pipeline: id ? { id, status } : null });
  const hub = {
    items: [
      item("/r", "R1", "completed"),
      item("/r", "R2", "completed"),
      item("/r", "R8", "running"),
      item("/r", null),
      item("/other", "R9", "running"),
    ],
  };
  const known = [
    { id: "R1", status: "completed" },
    { id: "R2", status: "running" },
  ];
  assert.equal(pipelinesToRead(hub, "/r", known), "R2 completed 0, R8 running 0");

  // The next stage of one that goes on is read too.
  const at = (currentStage) => ({ id: "R8", status: "running", currentStage });
  const moved = { items: [{ repoPath: "/r", pipeline: at(1) }] };
  assert.equal(pipelinesToRead(moved, "/r", [at(0)]), "R8 running 1");
  assert.equal(pipelinesToRead(moved, "/r", [at(1)]), "");
  assert.equal(pipelinesToRead({ items: hub.items.slice(0, 1) }, "/r", known), "");
  assert.equal(pipelinesToRead(null, "/r", null), "");
});

test("a switch to another project's work shows the run under way, any other work whole", () => {
  assert.equal(runToShowOf({ status: "running", activeRunId: "R3" }), "R3");
  for (const status of ["awaitingGate", "needsDecision", "failed", "stopped", "completed"]) {
    assert.equal(runToShowOf({ status, activeRunId: "R3" }), null, status);
  }
  assert.equal(runToShowOf({ status: "running" }), null);
});

test("a pull request's page, and its issue's, show the findings of the review not posted yet", () => {
  const item = (kind, number, more) => ({
    kind,
    repoPath: "/r",
    number,
    title: "t",
    url: `https://github.com/o/r/${kind === "issue" ? "issues" : "pull"}/${number}`,
    checks: [],
    ...more,
  });
  const pipe = (id, createdAt, more) => ({
    id,
    createdAt,
    kind: "pullRequest",
    number: 8,
    status: "completed",
    stages: [],
    findings: [],
    ...more,
  });
  const chosen = (...pipelines) => {
    const { byId } = buildUnifiedHubModel({
      hubView: {
        repos: [{ path: "/r", name: "r", selected: true }],
        items: [
          item("issue", 1, { linkedPr: { number: 8 } }),
          item("pullRequest", 8, { linkedIssues: [1] }),
        ],
      },
      pipelines,
      threads: {},
      activeRepoPath: "/r",
    });
    const ids = ["pr:/r::8", "issue:/r::1"].map((id) => byId.get(id).foundReview?.id ?? null);
    assert.equal(ids[0], ids[1], "the issue shows what its pull request does");

    return ids[0];
  };
  const posted = pipe("R1", 1, { prReviewSubmitted: { submittedAt: 2 } });
  const review = pipe("R2", 3, { findings: [{ id: "F1" }] });
  const fix = pipe("R3", 4, { writablePr: true });
  assert.equal(chosen(posted, review, fix), "R2");
  assert.equal(chosen(review, pipe("R4", 5, { status: "failed" })), "R2");
  assert.equal(chosen(review, pipe("R4", 5, { status: "running" }), fix), "R2");
  assert.equal(chosen(review, pipe("R4", 5)), "R4", "a later review that found nothing");
  assert.equal(chosen(posted, fix), "R1");
  assert.equal(chosen(fix), null);
});
