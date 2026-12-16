import assert from "node:assert/strict";
import test from "node:test";

import { buildUnifiedHubModel, unifiedItemId } from "./hub-model.js";

test("joins issues with linked PRs, attaches linked plans without duplicating, and separates draft plans", () => {
  const hubView = {
    repos: [{ path: "/repo", name: "postil", selected: true }],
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
        linkedIssues: [],
        checks: [],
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
      sourceIssue: { number: 82, title: "Stabilize E2E tests" },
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

  // Repo tree nests PR #165 under Issue #82 and keeps PR #170 standalone.
  assert.equal(model.repos.length, 1);
  assert.equal(model.repos[0].entries.length, 2);
  const issueEntry = model.repos[0].entries[0];
  assert.equal(issueEntry.item.id, unifiedItemId("issue", "/repo", 82));
  assert.equal(issueEntry.children.length, 1);
  assert.equal(issueEntry.children[0].id, unifiedItemId("pr", "/repo", 165));
  assert.equal(issueEntry.children[0].parentIssueId, issueEntry.item.id);

  // Plan P1 attaches to Issue #82's Plan stage (not duplicated in draftPlans); P2 stays a draft.
  assert.equal(issueEntry.item.plan?.id, "P1");
  assert.deepEqual(
    model.draftPlans.map((p) => p.id),
    ["plan:P2"],
  );

  // Issue #82 sees linked PR #165 AND its failed PR review pipeline R12 on its unified timeline!
  assert.equal(issueEntry.item.linkedPrItem?.number, 165);
  assert.equal(issueEntry.item.prReviewPipeline?.id, "R12");
  assert.equal(issueEntry.item.timeline.defaultStageId, "review_ci");
  assert.equal(issueEntry.item.timeline.stages.find((s) => s.id === "review_ci").state, "failed");
  assert.equal(model.counts.plans, 2);
  assert.equal(model.counts.github, 3);
  assert.equal(model.badge.tone, "attention");
});

test("synthesizes unsynced local pipelines, includes local work, omits retired threads, and filters cleanly", () => {
  const model = buildUnifiedHubModel({
    hubView: { repos: [{ path: "/repo", name: "postil", selected: true }], items: [] },
    pipelines: [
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
    ],
    runs: [
      { id: "R1", status: "ended", prompt: "plan #99" },
      { id: "R2", status: "ended", followUp: { of: "R1" }, prompt: "judge #99" },
      { id: "R5", status: "running", prompt: "Fix local typo" },
      { id: "R6", status: "ended", prompt: "Already applied" },
      { id: "R7", status: "ended", analysis: { kind: "architecture" }, prompt: "map" },
    ],
    threads: {
      R5: { id: "R5", state: "open", mode: "work", branch: "postil/r5" },
      R6: { id: "R6", state: "applied", mode: "work", branch: "postil/r6" },
    },
    notes: [
      { id: "N1", body: "Split slot lock", sent: false, resolved: false },
      { id: "N2", body: "Already sent", sent: true, resolved: false },
    ],
    activeRepoPath: "/repo",
  });

  // Unsynced local pipeline R1 is synthesized so it never vanishes; R1/R2 stay out of localWork.
  assert.equal(model.repos[0].entries.length, 1);
  assert.equal(model.repos[0].entries[0].item.id, "issue:/repo::99");
  assert.equal(model.repos[0].entries[0].item.timeline.defaultStageId, "plan");

  // Local work contains open-notes (only unsent N1) + live R5, skipping applied R6 and analysis R7.
  assert.deepEqual(
    model.localWork.map((item) => item.id),
    ["open-notes", "thread:R5"],
  );
  assert.equal(model.localWork[0].openNotes.length, 1);
  assert.equal(model.counts.local, 2);
  assert.equal(model.counts.active, 1);

  // Filter: "active" shows only live R5; "attention" shows gated #99 and open-notes.
  const activeOnly = buildUnifiedHubModel({
    hubView: { repos: [{ path: "/repo", name: "postil", selected: true }], items: [] },
    pipelines: [
      {
        id: "R1",
        kind: "issue",
        number: 99,
        title: "Offline gated issue",
        lane: "hard",
        status: "awaitingGate",
        currentStage: 1,
        stages: [],
      },
    ],
    runs: [{ id: "R5", status: "running", prompt: "Fix local typo" }],
    threads: { R5: { id: "R5", state: "open", mode: "work" } },
    notes: [{ id: "N1", body: "Split slot lock", sent: false, resolved: false }],
    activeRepoPath: "/repo",
    filter: "active",
  });
  assert.deepEqual(
    activeOnly.flatItems.map((i) => i.id),
    ["thread:R5"],
  );

  // Query search matches nested child PR while keeping parent issue visible (`matchedSelf: false`).
  const childMatch = buildUnifiedHubModel({
    hubView: {
      repos: [{ path: "/repo", name: "postil", selected: true }],
      items: [
        {
          repoPath: "/repo",
          repoName: "postil",
          kind: "issue",
          number: 10,
          title: "Parent topic",
          priority: "P2",
        },
        {
          repoPath: "/repo",
          repoName: "postil",
          kind: "pullRequest",
          number: 20,
          title: "Special zebra branch fix",
          priority: "P2",
          linkedIssues: [10],
        },
      ],
    },
    activeRepoPath: "/repo",
    query: "zebra",
  });
  assert.equal(childMatch.repos[0].entries.length, 1);
  assert.equal(childMatch.repos[0].entries[0].matchedSelf, false);
  assert.equal(childMatch.repos[0].entries[0].children.length, 1);
  assert.equal(childMatch.flatItems.length, 2);
});
