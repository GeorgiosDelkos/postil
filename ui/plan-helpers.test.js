import assert from "node:assert/strict";
import test from "node:test";

import {
  formatStepsForEditor,
  hasActivePlanRun,
  isPlanReadyToPublish,
  parseLinesList,
  parseStepsList,
  planDocumentToMarkdown,
  planTag,
  primaryPublishedIssue,
  selectedUnpublishedSubIssues,
} from "./plan-helpers.js";

test("hasActivePlanRun tells whether any plan has an agent at it", () => {
  assert.equal(hasActivePlanRun([{ id: "P1", status: "ready" }]), false);
  assert.equal(hasActivePlanRun([{ id: "P4", status: "running", activeRunId: "R5" }]), true);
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

// #297: a plan's id, `P<n>`, has the shape of a priority tier: it is never shown alone.
test("a plan is named as a plan, not by an id that reads as a priority", () => {
  assert.equal(planTag("P2"), "Plan P2");
  assert.equal(planTag(null), "Plan");
});
