import assert from "node:assert/strict";
import test from "node:test";

import {
  countPlansByStatus,
  filterPlans,
  formatStepsForEditor,
  groupPlansByRepo,
  hasActivePlanRun,
  isPlanReadyToPublish,
  parseLinesList,
  parseStepsList,
  planDocumentToMarkdown,
  primaryPublishedIssue,
  selectedUnpublishedSubIssues,
} from "./plan-helpers.js";

test("filters and counts plans by status and query", () => {
  const plans = [
    { id: "P1", title: "OAuth refresh", repoName: "api", status: "drafting", labels: ["auth"] },
    { id: "P2", title: "Planning mode", repoName: "postil", status: "ready", labels: ["ui"] },
    {
      id: "P3",
      title: "Fix crash",
      repoName: "postil",
      status: "published",
      sourceIssue: { number: 80 },
    },
    { id: "P4", title: "Streaming plan", repoName: "api", status: "running", activeRunId: "R5" },
  ];

  assert.deepEqual(countPlansByStatus(plans), { all: 4, drafting: 2, ready: 1, published: 1 });
  assert.equal(hasActivePlanRun(plans), true);
  assert.deepEqual(
    filterPlans(plans, { status: "drafting" }).map((p) => p.id),
    ["P1", "P4"],
  );
  assert.deepEqual(
    filterPlans(plans, { status: "all", query: "#80" }).map((p) => p.id),
    ["P3"],
  );
  assert.deepEqual(
    filterPlans(plans, { status: "all", query: "auth" }).map((p) => p.id),
    ["P1"],
  );
});

test("groups plans by repository alphabetically", () => {
  const groups = groupPlansByRepo([
    { id: "P1", repoPath: "/z", repoName: "zeta" },
    { id: "P2", repoPath: "/a", repoName: "alpha" },
    { id: "P3", repoPath: "/z", repoName: "zeta" },
  ]);
  assert.deepEqual(
    groups.map((g) => [g.repoName, g.plans.length]),
    [
      ["alpha", 1],
      ["zeta", 2],
    ],
  );
});

test("formats PlanDocument to Markdown with GitHub alerts and parses editor steps", () => {
  const md = planDocumentToMarkdown({
    document: {
      summary: "Build Planning Mode.",
      approach: "Reuse read-only Runner.",
      steps: [{ path: "src/plans.rs", change: "Add PlanManager" }],
      invariants: ["Read-only turns never write files"],
      risks: ["Concurrent runs on same plan"],
      tests: ["cargo test --locked"],
    },
  });
  assert.match(md, /## Summary/);
  assert.match(md, /- \[ \] `src\/plans\.rs` — Add PlanManager/);
  assert.match(md, /> \[!IMPORTANT\]/);
  assert.match(md, /> \[!WARNING\]/);

  const steps = parseStepsList(
    "- [ ] `src/plans.rs` — Add manager\nsrc/site.rs: Wire routes\nPlain step",
  );
  assert.deepEqual(steps, [
    { path: "src/plans.rs", change: "Add manager" },
    { path: "src/site.rs", change: "Wire routes" },
    { path: null, change: "Plain step" },
  ]);
  assert.equal(
    formatStepsForEditor(steps),
    "src/plans.rs — Add manager\nsrc/site.rs — Wire routes\nPlain step",
  );
  assert.deepEqual(parseLinesList("- first\n* second\n\n third "), ["first", "second", "third"]);
});

test("computes selected unpublished sub-issues and primary published issue", () => {
  const plan = {
    subIssues: [
      { id: "S1", title: "A", included: true },
      { id: "S2", title: "B", included: false },
      { id: "S3", title: "C", included: true, issueNumber: 12 },
    ],
    publishedIssues: [
      { number: 20, title: "Child", role: "sub-issue" },
      { number: 21, title: "Parent", role: "parent" },
    ],
  };
  assert.deepEqual(
    selectedUnpublishedSubIssues(plan).map((s) => s.id),
    ["S1"],
  );
  assert.equal(primaryPublishedIssue(plan)?.number, 21);
});

test("isPlanReadyToPublish requires a complete document and no active run", () => {
  assert.equal(isPlanReadyToPublish({ id: "P1", document: null }), false);
  assert.equal(
    isPlanReadyToPublish({
      id: "P1",
      document: { summary: "Only summary", approach: "", steps: [] },
    }),
    false,
  );
  assert.equal(
    isPlanReadyToPublish({
      id: "P1",
      activeRunId: "R2",
      document: { summary: "Ready", approach: "Plan", steps: [] },
    }),
    false,
  );
  assert.equal(
    isPlanReadyToPublish({
      id: "P1",
      document: { summary: "Ready", approach: "Plan", steps: [] },
    }),
    true,
  );
});
