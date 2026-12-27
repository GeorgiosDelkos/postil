import assert from "node:assert/strict";
import test from "node:test";

import {
  draftDocument,
  editorDraft,
  formatStepsForEditor,
  hasActivePlanRun,
  isPlanReadyToPublish,
  parseLinesList,
  parseStepsList,
  planDocumentToMarkdown,
  planTag,
  primaryPublishedIssue,
  planStart,
  publishedTitle,
  publishedWords,
  selectedUnpublishedSubIssues,
  splitRemainder,
  subIssueDocument,
  subIssuesNotPublished,
  turnState,
} from "./plan-helpers.js";

test("hasActivePlanRun tells whether any plan has an agent at it", () => {
  assert.equal(hasActivePlanRun([{ id: "P1", status: "ready" }]), false);
  assert.equal(hasActivePlanRun([{ id: "P4", status: "running", activeRunId: "R5" }]), true);
});

test("a plan is the same after a turn in whatever order the server gives its keys", () => {
  const read = {
    document: { approach: "b", summary: "a" },
    judge: { proposals: [{ detail: "d", id: "P1" }] },
  };
  const replied = {
    judge: { proposals: [{ id: "P1", detail: "d" }] },
    document: { summary: "a", approach: "b" },
  };
  assert.deepEqual(turnState(read), turnState(replied));
  const changed = { ...replied, document: { summary: "a", approach: "c" } };
  assert.notEqual(turnState(read).document, turnState(changed).document);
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

test("a split that stopped halfway leaves the sub-issues not made, and counts each issue once", () => {
  const plan = {
    subIssues: [
      { id: "S1", included: true, issueNumber: 43 },
      { id: "S2", included: true },
      { id: "S3", included: false },
    ],
    publishedIssues: [
      { number: 42, role: "parent" },
      { number: 43, role: "sub-issue" },
    ],
  };
  const ids = (subs) => subs.map((sub) => sub.id);
  assert.deepEqual(ids(splitRemainder(plan)), ["S2"]);
  assert.deepEqual(ids(subIssuesNotPublished(plan)), ["S2", "S3"]);
  assert.deepEqual(splitRemainder({ ...plan, publishedIssues: [] }), [], "not begun");
  const single = { ...plan, publishedIssues: [{ number: 41, role: "issue" }] };
  assert.deepEqual(ids(splitRemainder(single)), ["S2"], "split after it was one issue");
});

test("a split plan starts its first open sub-issue that waits for no other", () => {
  const sub = (id, issueNumber, dependsOn = [], more = {}) => ({
    id,
    title: id,
    issueNumber,
    dependsOn,
    ...more,
  });
  const publishedIssues = [{ number: 42, role: "parent" }];
  const start = (subIssues, standings = {}) => {
    const standingOf = (number) => (number in standings ? standings[number] : "open");
    const next = planStart({ publishedIssues, subIssues }, standingOf);

    return next.issue?.number ?? next.why;
  };
  const both = [sub("S2", 44, ["S1"]), sub("S1", 43)];
  assert.equal(start(both), 43, "not the one listed first, which waits");
  assert.equal(start(both, { 43: "lane" }), "#43 is to be done first");
  assert.equal(start(both, { 43: "pull" }), "#43 is to be done first", "not merged yet");
  assert.equal(start(both, { 43: null }), 44, "done: the Hub lists only the other");
  assert.equal(start(both, { 43: null, 44: "lane" }), "None of its issues is left to start");
  assert.equal(start([sub("S1", 43), sub("S2", 44)], { 43: "lane" }), 44, "beside the first");
  assert.equal(start(both, { 42: "lane" }), "#42 is at work on the whole plan");
  assert.equal(start(both, { 42: "pull" }), 43, "a sub-issue's pull request may name the parent");

  const left = [sub("S1", 43), sub("S2", undefined, ["S1"])];
  assert.equal(start(left, { 43: "lane" }), "Publish the rest first");
  assert.equal(start([sub("S1", undefined), sub("S2", 44, ["S1"])]), "Publish the rest first");
  const out = sub("S1", undefined, [], { included: false });
  assert.equal(start([out, sub("S2", 44, ["S1"])]), 44, "one left out holds nothing back");

  assert.equal(start([]), 42, "a plan of one issue");
  assert.equal(start([sub("S1", undefined)]), null, "to be published first");

  const chain = [sub("S3", 45, ["S2"]), sub("S2", 44, ["S1"]), sub("S1", 43)];
  assert.equal(start(chain, { 43: "lane" }), "#43 is to be done first", "what it all waits for");
  const circle = [sub("S1", 43, ["S2"]), sub("S2", 44, ["S1"])];
  assert.equal(start(circle), 43, "one of a circle starts");
  assert.equal(start(circle, { 43: "lane" }), "#43 is to be done first");
});

test("a sub-issue is built from its own steps, under the plan's invariants", () => {
  const steps = [{ path: "src/greet.rs", change: "Add it" }];
  const plan = {
    title: "Greet",
    document: {
      summary: "All",
      steps: [{ path: null, change: "Other" }],
      invariants: ["One line"],
    },
  };
  const part = subIssueDocument(plan, { title: "Hold it", summary: "Adds greet.rs", steps });
  assert.equal(part.summary, "Adds greet.rs");
  assert.deepEqual(part.steps, steps);
  assert.deepEqual(part.invariants, ["One line"]);
  assert.match(part.approach, /one part of a larger plan, "Greet"/);
});

test("a plan names the issue it became, else the one it was posted to", () => {
  const sourceIssue = { number: 12 };
  const comment = { number: 12, role: "commented" };
  const parent = { number: 20, role: "parent" };
  assert.equal(publishedTitle({ sourceIssue, publishedIssues: [] }), null);
  assert.equal(publishedTitle({ sourceIssue, publishedIssues: [comment] }), "Posted to #12");
  const split = { sourceIssue, publishedIssues: [comment, parent] };
  assert.equal(publishedTitle(split), "Published as #20", "split after it was posted");
});

test("what was published is named by number, the sub-issues under their parent", () => {
  const parent = { number: 42, role: "parent" };
  const subs = [43, 45].map((number) => ({ number, role: "sub-issue" }));
  assert.equal(publishedWords([parent, ...subs]), "Published #42, with #43, #45 under it.");
  assert.equal(publishedWords(subs.slice(1)), "Published #45.", "the rest of a split");
  assert.equal(publishedWords([{ number: 41, role: "issue" }]), "Published #41.");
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

test("the editor's draft of a plan holds its document, and gives it back", () => {
  const document = {
    summary: "Move it",
    approach: "In steps",
    steps: [{ path: "src/a.rs", change: "Add it" }],
    invariants: ["Stays read-only"],
    risks: [],
    tests: ["cargo test", "node --test"],
  };
  const draft = editorDraft({ id: "P1", title: "Move", labels: ["ui", "docs"], document });
  assert.equal(draft.labels, "ui, docs");
  assert.equal(draft.tests, "cargo test\nnode --test");
  assert.deepEqual(draftDocument(draft, "Move"), document);
});

test("an editor with nothing of a document gives none, and one with no summary has the title", () => {
  const empty = editorDraft({ id: "P1", title: "Move" });
  assert.equal(draftDocument({ ...empty, approach: "  " }, "Move"), null);
  assert.equal(draftDocument({ ...empty, approach: "In steps" }, "Move").summary, "Move");
});
