import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { ancestorsOf, findTreeNode, flattenVisibleTree, stepTreeKey } from "./work-tree-nav.js";
import { buildWorkTree, workBadgeState } from "./work-tree.js";

function issuePipeline(overrides = {}) {
  return {
    id: "R10",
    lane: "hard",
    kind: "issue",
    number: 142,
    title: "Fix race in pool lock",
    status: "awaitingGate",
    stages: [
      {
        index: 0,
        kind: "plan",
        label: "Architect / Planner",
        agent: "Claude",
        runId: "R10",
        status: "completed",
      },
      {
        index: 1,
        kind: "planJudge",
        label: "Plan Judge & Proposals",
        agent: "Codex",
        runId: "R11",
        status: "completed",
      },
      {
        index: 2,
        kind: "implement",
        label: "Implementer",
        agent: "Claude",
        runId: null,
        status: "pending",
      },
      {
        index: 3,
        kind: "reviewPropose",
        label: "Reviewer 1",
        agent: "Codex",
        runId: null,
        status: "pending",
      },
      {
        index: 4,
        kind: "reviewJudge",
        label: "Final Judge & Fixer",
        agent: "Claude",
        runId: null,
        status: "pending",
      },
    ],
    findings: [],
    historyRunIds: [],
    writablePr: false,
    ...overrides,
  };
}

function prPipeline(overrides = {}) {
  return {
    id: "R20",
    lane: "middle",
    kind: "pullRequest",
    number: 143,
    title: "Agent text is read as Markdown",
    status: "completed",
    stages: [
      {
        index: 0,
        kind: "reviewPropose",
        label: "Primary Reviewer",
        agent: "Claude",
        runId: "R20",
        status: "completed",
      },
      {
        index: 1,
        kind: "reviewJudge",
        label: "Synthesis Judge",
        agent: "Codex",
        runId: "R21",
        status: "completed",
      },
    ],
    findings: [{ id: "F1", path: "ui/markdown.js", line: 12, text: "Escape angle brackets" }],
    historyRunIds: [],
    writablePr: false,
    prReviewSubmitted: null,
    ...overrides,
  };
}

describe("buildWorkTree", () => {
  it("says what became of a finished thread's changes", () => {
    const ended = (id) => ({ id, agent: "Claude", status: "ended", endReason: "end_turn" });
    const state = { R1: "applied", R2: "discarded", R3: "open" };

    // Merging a pull request ends its thread as discarded.
    const pulls = { R5: "merged", R6: "closed" };
    const runIndex = [
      ...["R1", "R2", "R3", "R5", "R6"].map(ended),
      { ...ended("R4"), status: "running" },
      { ...ended("R7"), status: "failed" },
    ];
    const tree = buildWorkTree({
      runIndex,
      // A run goes on in a thread that was applied before: that is said of it first.
      threadOf: (id) => ({
        id,
        state: state[id] ?? (pulls[id] ? "discarded" : "applied"),
        fork: "a",
        tip: "a",
        pullRequest: pulls[id] ? { state: pulls[id], url: "https://github.com/o/r/pull/1" } : null,
      }),
    });
    const said = new Map(tree.allRoots.map((node) => [node.key, node.sub]));
    assert.equal(said.get("thread:R1"), "Claude · Applied");
    assert.equal(said.get("thread:R2"), "Claude · Discarded");
    assert.equal(said.get("thread:R3"), "Claude · Done");
    assert.ok(!said.get("thread:R4").includes("Applied"), said.get("thread:R4"));
    assert.equal(said.get("thread:R5"), "Claude · PR merged");
    assert.equal(said.get("thread:R6"), "Claude · PR closed");
    assert.ok(!said.get("thread:R7").includes("Applied"), said.get("thread:R7"));
  });

  it("marks a thread with the first letter of its title, past the marks of inline code", () => {
    const run = (id, title) => ({ id, title, agent: "Claude", status: "ended" });
    const tree = buildWorkTree({
      runIndex: [run("R1", "`<` should be `<=`"), run("R2", "Rename it"), run("R3", "`` ``")],
      threadOf: (id) => ({ id, state: "applied", fork: "a", tip: "a" }),
    });
    const marks = new Map(tree.allRoots.map((node) => [node.key, [node.mark, node.markIsLetter]]));
    assert.deepEqual(marks.get("thread:R1"), ["S", true]);
    // "R" is the name of an icon too (inbox.js): the letter is what is meant.
    assert.deepEqual(marks.get("thread:R2"), ["R", true]);
    assert.deepEqual(marks.get("thread:R3"), ["R", true]);
  });

  it("shows the latest six of what is done, and how many there are, until all are asked for", () => {
    const runIndex = [3, 8, 1, 6, 2, 7, 5, 4].map((number) => ({
      id: `R${number}`,
      agent: "Claude",
      status: "ended",
      endReason: "end_turn",
    }));
    const keys = (tree) => tree.done.map((node) => node.key);
    const latest = ["R8", "R7", "R6", "R5", "R4", "R3"].map((id) => `thread:${id}`);

    const some = buildWorkTree({ runIndex });
    assert.deepEqual(keys(some), latest);
    assert.equal(some.doneCount, 8);

    const all = buildWorkTree({ runIndex, everything: true });
    assert.deepEqual(keys(all), [...latest, "thread:R2", "thread:R1"]);
    assert.equal(all.doneCount, 8);
  });

  it("nests Plan Gate, Run, and Review sub-work under an Issue pipeline", () => {
    const tree = buildWorkTree({
      pipelines: [issuePipeline()],
      runIndex: [
        { id: "R10", agent: "Claude", status: "ended", endReason: "end_turn" },
        { id: "R11", agent: "Codex", status: "ended", endReason: "end_turn" },
      ],
    });
    assert.equal(tree.needsYou.length, 1);
    const root = tree.needsYou[0];
    assert.equal(root.key, "pipeline:R10");
    assert.equal(root.defaultExpanded, true);
    assert.deepEqual(
      root.children.map((c) => c.kind),
      ["pipeline-plan", "stage", "pipeline-review"],
    );
    assert.equal(root.children[0].label, "Plan Gate");
    assert.equal(root.children[0].tone, "attention");
    assert.equal(root.children[0].children.length, 2);
    assert.equal(root.children[2].children.length, 2);
    // Pipeline-owned runs are not duplicated as standalone threads.
    assert.equal(tree.allRoots.length, 1);
  });

  it("places an unsubmitted completed PR review in Needs you with direct stage leaves", () => {
    const pending = prPipeline();
    const submitted = prPipeline({
      id: "R30",
      number: 144,
      prReviewSubmitted: { verdict: "approve", commentsCount: 1, submittedAt: 100 },
    });
    const tree = buildWorkTree({ pipelines: [pending, submitted] });
    assert.equal(tree.needsYou.length, 1);
    assert.equal(tree.openPrs.length, 1);
    assert.equal(tree.done.length, 0);
    const prRoot = tree.needsYou[0];
    assert.deepEqual(
      prRoot.children.map((c) => c.kind),
      ["stage", "stage"],
    );
    assert.equal(prRoot.children[0].depth, 1);
    assert.equal(tree.openPrs[0].defaultExpanded, false);
  });

  it("keeps single-turn unreviewed threads as leaves and nests follow-ups + peer review as sub-work", () => {
    const tree = buildWorkTree({
      runIndex: [
        { id: "R1", agent: "Claude", title: "Simple note", status: "ended", endReason: "end_turn" },
        {
          id: "R2",
          agent: "Claude",
          title: "Refactor parser",
          status: "ended",
          endReason: "end_turn",
        },
        {
          id: "R3",
          agent: "Claude",
          title: "Handle CRLF",
          followUpOf: "R2",
          status: "ended",
          endReason: "end_turn",
        },
        {
          id: "R4",
          agent: "Codex",
          review: { of: "R2", reviewer: 1, reviewers: 2 },
          status: "ended",
          endReason: "end_turn",
          findingsCount: 2,
        },
        {
          id: "R5",
          agent: "Claude",
          review: { of: "R2", reviewer: 2, reviewers: 2 },
          status: "running",
        },
      ],
    });
    // R2 has an active reviewer stage -> Working and auto-expanded.
    assert.equal(tree.working.length, 1);
    const r2 = tree.working[0];
    assert.equal(r2.key, "thread:R2");
    assert.equal(r2.defaultExpanded, true);
    assert.deepEqual(
      r2.children.map((c) => c.kind),
      ["thread-run", "thread-review"],
    );
    assert.equal(r2.children[0].badge, "2 turns");
    assert.equal(r2.children[0].children.length, 2);
    assert.equal(r2.children[1].badge, "Reviewing…");
    assert.equal(r2.children[1].children.length, 2);

    // R1 is a clean leaf with no empty children.
    assert.equal(tree.done.length, 1);
    assert.equal(tree.done[0].key, "thread:R1");
    assert.equal(tree.done[0].children.length, 0);
  });

  it("adds Open Notes entry when unsent notes exist and supports filters", () => {
    const tree = buildWorkTree({
      pipelines: [prPipeline()],
      runIndex: [
        { id: "R1", agent: "Claude", title: "Local fix", status: "ended", endReason: "end_turn" },
      ],
      notes: [
        {
          id: "N1",
          path: "src/a.rs",
          body: "Check lock",
          state: { kind: "open" },
          intent: "change",
        },
        { id: "N2", path: "src/b.rs", body: "Done", state: { kind: "resolved" }, intent: "change" },
      ],
      everything: true,
    });
    assert.equal(tree.openNotes?.key, "open-notes");
    assert.equal(tree.openNotes?.badge, "1");

    const reviewsOnly = buildWorkTree({
      pipelines: [prPipeline()],
      runIndex: [
        { id: "R1", agent: "Claude", title: "Local fix", status: "ended", endReason: "end_turn" },
      ],
      filter: "reviews",
      everything: true,
    });
    assert.equal(reviewsOnly.needsYou.length, 1);
    assert.equal(reviewsOnly.done.length, 0);
  });

  it("nests a post-fix Final Review under a completed pipeline and surfaces its live state", () => {
    const pipeline = {
      id: "R30",
      lane: "easy",
      kind: "pullRequest",
      writablePr: true,
      number: 162,
      title: "Fix failing CI",
      status: "completed",
      implementRunId: "R30",
      stages: [
        {
          index: 0,
          kind: "implement",
          label: "Implement",
          agent: "Claude",
          runId: "R30",
          status: "completed",
        },
      ],
    };
    const tree = buildWorkTree({
      pipelines: [pipeline],
      runIndex: [
        { id: "R30", agent: "Claude", title: "Fix CI", status: "ended", endReason: "end_turn" },
        {
          id: "R31",
          agent: "Codex",
          title: "Final review",
          status: "running",
          review: { of: "R30", reviewer: 1, reviewers: 2 },
        },
      ],
      everything: true,
    });
    assert.equal(tree.working.length, 1);
    assert.equal(tree.working[0].key, "pipeline:R30");
    assert.equal(tree.working[0].meta.working, true);
    assert.equal(tree.working[0].meta.hasReview, true);
    const reviewChild = tree.working[0].children.find((c) => c.key === "thread:R30:review");
    assert.ok(reviewChild, "expected post-fix peer review sub-node under pipeline");
    assert.equal(reviewChild.kind, "thread-review");
    assert.equal(reviewChild.children.length, 1);
    assert.equal(reviewChild.children[0].key, "thread:R30:review-stage:R31");
  });
});

describe("a pull request reviewed more than once", () => {
  it("stands once among the open pull requests, its earlier review among what is done", () => {
    const submitted = { verdict: "comment", commentsCount: 2, submittedAt: 5 };
    const earlier = prPipeline({ id: "R20", createdAt: 10, prReviewSubmitted: submitted });
    const later = prPipeline({
      id: "R40",
      createdAt: 20,
      prReviewSubmitted: { ...submitted, submittedAt: 25 },
      stages: [],
    });
    const other = prPipeline({ id: "R50", number: 7, createdAt: 5, prReviewSubmitted: submitted });
    const tree = buildWorkTree({ pipelines: [earlier, later, other], everything: true });
    assert.deepEqual(
      tree.openPrs.map((n) => [n.key, n.sub]),
      [
        ["pipeline:R50", "PR #7 · Reviewed · Open PR"],
        ["pipeline:R40", "PR #143 · Reviewed · Open PR"],
      ],
    );
    assert.deepEqual(
      tree.done.map((n) => [n.key, n.sub]),
      [["pipeline:R20", "PR #143 · Earlier review"]],
    );
    assert.equal(tree.counts.openPrs, 2);
  });
});

describe("tree flattening, breadcrumbs, and keyboard navigation", () => {
  it("auto-expands ancestors of selected deep node and supports arrow navigation", () => {
    const tree = buildWorkTree({
      pipelines: [
        prPipeline({ prReviewSubmitted: { verdict: "approve", commentsCount: 0, submittedAt: 1 } }),
      ],
      everything: true,
    });
    // Done PR starts collapsed.
    const collapsed = flattenVisibleTree(tree, new Map(), null);
    assert.deepEqual(
      collapsed.map((v) => v.node.key),
      ["pipeline:R20"],
    );

    // Selecting a stage leaf forces ancestors open and builds breadcrumbs.
    const stageKey = "pipeline:R20:stage:1";
    const visible = flattenVisibleTree(tree, new Map(), stageKey);
    assert.deepEqual(
      visible.map((v) => v.node.key),
      ["pipeline:R20", "pipeline:R20:stage:0", "pipeline:R20:stage:1"],
    );
    assert.deepEqual(
      ancestorsOf(tree, stageKey).map((n) => n.key),
      ["pipeline:R20", "pipeline:R20:stage:1"],
    );
    assert.equal(findTreeNode(tree, stageKey)?.meta.runId, "R21");

    // ArrowLeft from leaf jumps to parent; ArrowLeft on expanded parent collapses it.
    assert.deepEqual(stepTreeKey(visible, stageKey, "ArrowLeft"), {
      selectKey: "pipeline:R20",
    });
    assert.deepEqual(stepTreeKey(visible, "pipeline:R20", "ArrowLeft"), {
      toggleKey: "pipeline:R20",
      expand: false,
    });
    assert.deepEqual(stepTreeKey(collapsed, "pipeline:R20", "ArrowRight"), {
      toggleKey: "pipeline:R20",
      expand: true,
    });
  });

  it("says the badge state", () => {
    const badge = workBadgeState({
      pipelines: [issuePipeline(), prPipeline()],
      liveRuns: [
        { id: "R90", plan: true, status: "running", entries: [] },
        { id: "R91", analysis: { kind: "full" }, status: "running", entries: [] },
      ],
      notes: [{ id: "N1", state: { kind: "open" }, intent: "change" }],
    });
    assert.equal(badge.liveCount, 0);
    assert.equal(badge.attentionCount, 2);
    assert.equal(badge.openNotesCount, 1);

    // A needsDecision pipeline sits in Needs you when idle, and moves to Working while its
    // follow-up is actively running.
    const decisionPipe = issuePipeline({
      id: "R30",
      status: "needsDecision",
      stages: [
        { index: 0, kind: "implement", label: "Implementer", status: "completed", runId: "R30" },
      ],
    });
    const idleTree = buildWorkTree({ pipelines: [decisionPipe] });
    assert.equal(idleTree.needsYou.length, 1);
    assert.equal(idleTree.needsYou[0].sub, "Issue #142 · Needs Decision");

    const busyTree = buildWorkTree({
      pipelines: [decisionPipe],
      knownViews: [
        {
          id: "R31",
          status: "running",
          followUp: { of: "R30", text: "Use option A" },
          entries: [],
        },
      ],
    });
    assert.equal(busyTree.needsYou.length, 0);
    assert.equal(busyTree.working.length, 1);
    assert.equal(
      workBadgeState({
        pipelines: [decisionPipe],
        liveRuns: [
          {
            id: "R31",
            status: "running",
            followUp: { of: "R30", text: "Use option A" },
            entries: [],
          },
        ],
      }).attentionCount,
      0,
    );

    // stepTreeKey skips disabled pending stage nodes when stepping vertically.
    const mixed = [
      { node: { key: "a", disabled: false }, hasChildren: false, expanded: false },
      { node: { key: "b", disabled: true }, hasChildren: false, expanded: false },
      { node: { key: "c", disabled: false }, hasChildren: false, expanded: false },
    ];
    assert.deepEqual(stepTreeKey(mixed, "a", "ArrowDown"), { selectKey: "c" });
    assert.deepEqual(stepTreeKey(mixed, "c", "ArrowUp"), { selectKey: "a" });
  });

  it("assigns tone 'failed' to failed pipelines and threads and tracks implementRunId follow-ups", () => {
    const failedPipe = {
      id: "R40",
      kind: "issue",
      number: 99,
      title: "Broken build",
      lane: "middle",
      status: "failed",
      implementRunId: "R40",
      stages: [
        { index: 0, kind: "implement", label: "Implement", status: "completed", runId: "R40" },
        { index: 1, kind: "reviewPropose", label: "Review", status: "failed", runId: "R41" },
      ],
    };
    const failedThread = {
      id: "R50",
      agent: "Claude",
      status: "failed",
      notes: ["N1"],
      entries: [],
    };
    const tree = buildWorkTree({
      pipelines: [failedPipe],
      knownViews: [
        failedThread,
        { id: "R40", agent: "Claude", status: "ended", entries: [] },
        { id: "R41", agent: "Grok", status: "failed", entries: [] },
        { id: "R42", agent: "Claude", status: "running", followUp: { of: "R40" }, entries: [] },
      ],
    });
    // R42 is a live follow-up attached to implementRunId (R40), so failedPipe moves into working.
    assert.equal(tree.working.length, 1);
    assert.equal(tree.working[0].key, "pipeline:R40");
    // failedThread gets tone 'failed', populates counts.failed, and matches the 'failed' filter.
    assert.equal(tree.counts.failed, 1);
    const onlyFailed = buildWorkTree({
      pipelines: [failedPipe],
      knownViews: [failedThread],
      filter: "failed",
    });
    assert.equal(onlyFailed.counts.failed, 2);
    // Failed pipeline demands attention in Needs you; standalone failed note stays in done.
    assert.equal(onlyFailed.needsYou.length, 1);
    assert.equal(onlyFailed.done.length, 1);
  });

  it("marks Review sub-node Clean/resolved when reviewJudge is skipped on zero findings", () => {
    const cleanPipe = {
      id: "R60",
      kind: "issue",
      number: 100,
      title: "Clean change",
      lane: "middle",
      status: "completed",
      implementRunId: "R60",
      findings: [],
      stages: [
        { index: 0, kind: "implement", label: "Implement", status: "completed", runId: "R60" },
        { index: 1, kind: "reviewPropose", label: "Reviewer", status: "completed", runId: "R61" },
        { index: 2, kind: "reviewJudge", label: "Judge", status: "skipped", runId: null },
      ],
    };
    const tree = buildWorkTree({
      pipelines: [cleanPipe],
      knownViews: [
        { id: "R60", agent: "Claude", status: "ended", entries: [] },
        { id: "R61", agent: "Grok", status: "ended", entries: [] },
      ],
    });
    // Completed Issue pipeline with no PR opened yet lives in Needs you ("Open draft PR").
    assert.equal(tree.needsYou.length, 1);
    const revNode = tree.needsYou[0].children.find((c) => c.kind === "pipeline-review");
    assert.ok(revNode);
    assert.equal(revNode.badge, "Clean");
    assert.equal(revNode.icon, "resolved");
  });

  it("routes pipelines by real PR lifecycle into Needs you or Open PRs, never Done", () => {
    const issueNoPr = {
      id: "R70",
      kind: "issue",
      number: 70,
      title: "Needs draft PR",
      lane: "easy",
      status: "completed",
      implementRunId: "R70",
      stages: [
        {
          index: 0,
          kind: "implement",
          label: "Implement",
          agent: "Claude",
          status: "completed",
          runId: "R70",
        },
      ],
    };
    const issueAhead = {
      ...issueNoPr,
      id: "R71",
      number: 71,
      title: "Unpushed fix",
      implementRunId: "R71",
      stages: [
        {
          index: 0,
          kind: "implement",
          label: "Implement",
          agent: "Claude",
          status: "completed",
          runId: "R71",
        },
      ],
    };
    const issueOpenPr = {
      ...issueNoPr,
      id: "R72",
      number: 72,
      title: "Pushed draft PR",
      implementRunId: "R72",
      stages: [
        {
          index: 0,
          kind: "implement",
          label: "Implement",
          agent: "Claude",
          status: "completed",
          runId: "R72",
        },
      ],
    };
    const threads = new Map([
      ["R70", { id: "R70", state: "open", fork: "aaa", tip: "bbb", pullRequest: null }],
      [
        "R71",
        {
          id: "R71",
          state: "open",
          fork: "aaa",
          tip: "ccc",
          pullRequest: {
            url: "https://github.com/o/r/pull/71",
            state: "open",
            isDraft: true,
            lastPushed: "bbb",
          },
        },
      ],
      [
        "R72",
        {
          id: "R72",
          state: "open",
          fork: "aaa",
          tip: "bbb",
          pullRequest: {
            url: "https://github.com/o/r/pull/72",
            state: "open",
            isDraft: true,
            lastPushed: "bbb",
          },
        },
      ],
    ]);

    const tree = buildWorkTree({
      pipelines: [issueNoPr, issueAhead, issueOpenPr],
      threadOf: (id) => threads.get(id) ?? null,
    });
    assert.deepEqual(
      tree.needsYou.map((n) => [n.key, n.sub]),
      [
        ["pipeline:R71", "Issue #71 · Review & push"],
        ["pipeline:R70", "Issue #70 · Open draft PR"],
      ],
    );
    assert.deepEqual(
      tree.openPrs.map((n) => [n.key, n.sub]),
      [["pipeline:R72", "Issue #72 · Draft PR"]],
    );

    // A thread still where it started has no commit: no pull request is offered for it.
    threads.set("R70", { ...threads.get("R70"), tip: "aaa" });
    const unchanged = buildWorkTree({
      pipelines: [issueNoPr],
      threadOf: (id) => threads.get(id) ?? null,
    });
    assert.deepEqual(unchanged.needsYou, []);
    assert.deepEqual(
      unchanged.allRoots.map((n) => [n.key, n.sub]),
      [["pipeline:R70", "Issue #70 · No changes"]],
    );
    assert.equal(tree.done.length, 0);

    const openPrsOnly = buildWorkTree({
      pipelines: [issueNoPr, issueAhead, issueOpenPr],
      threadOf: (id) => threads.get(id) ?? null,
      filter: "openPrs",
    });
    assert.deepEqual(
      openPrsOnly.openPrs.map((n) => n.key),
      ["pipeline:R72"],
    );
    assert.equal(openPrsOnly.needsYou.length, 0);
  });
});
