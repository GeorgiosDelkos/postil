import assert from "node:assert/strict";
import test from "node:test";

import {
  LANES,
  applyStageOverride,
  conflictRequest,
  editCustomStage,
  filterHubItems,
  formatAge,
  initialLaneState,
  itemKey,
  keepMarkedReady,
  laneLabel,
  laneRoute,
  repoNameOf,
  repoRoute,
  backgroundStartSays,
  startedLaneSays,
  startedWorkOf,
  switchedToShowSays,
  laneSummary,
  memoryBackendSummary,
  parseIssueLabels,
  filesLabel,
  unpushedState,
  prQuickFixAction,
  mergeHold,
  summarizePrReadiness,
  prStanding,
  reEvaluatedLaneState,
  resetCustomLane,
  selectLaneOption,
  switchPrMode,
  syncPrMode,
  syncRecommendedLane,
} from "./hub.js";

const ITEMS = [
  {
    repoPath: "/work/postil",
    repoName: "postil",
    kind: "issue",
    number: 84,
    title: "Race in worktree eviction lock order",
    labels: ["bug", "critical"],
    priority: "P0",
    priorityScore: 92,
    priorityReason: "critical/security signal",
    recommendedLane: "hard",
  },
  {
    repoPath: "/work/hippius-mem",
    repoName: "hippius-mem",
    kind: "pullRequest",
    number: 112,
    title: "Add S3 retry backoff",
    labels: ["s3"],
    priority: "P1",
    priorityScore: 76,
    priorityReason: "ready for review",
    recommendedLane: "middle",
  },
  {
    repoPath: "/work/postil",
    repoName: "postil",
    kind: "issue",
    number: 86,
    title: "Fix typo in Settings tooltip",
    labels: ["docs"],
    priority: "P3",
    priorityScore: 28,
    priorityReason: "low-urgency docs",
    recommendedLane: "easy",
  },
];

test("filterHubItems filters by kind, priority, and text query", () => {
  assert.equal(filterHubItems(ITEMS).length, 3);
  assert.equal(filterHubItems(ITEMS, { kind: "pullRequest" }).length, 1);
  assert.equal(filterHubItems(ITEMS, { priority: "P0" }).length, 1);
  assert.deepEqual(
    filterHubItems(ITEMS, { query: "#112" }).map((i) => i.number),
    [112],
  );
  assert.deepEqual(
    filterHubItems(ITEMS, { query: "lock" }).map((i) => i.number),
    [84],
  );
});

test("laneSummary and laneLabel describe all lanes for issues and PRs", () => {
  assert.deepEqual(LANES, ["easy", "middle", "hard", "custom"]);
  assert.equal(laneLabel("easy"), "Easy");
  assert.equal(laneLabel("middle"), "Middle");
  assert.equal(laneLabel("hard"), "Hard");
  assert.equal(laneLabel("custom"), "Custom");
  assert.match(laneSummary("easy", "issue"), /no review/);
  assert.match(laneSummary("hard", "issue"), /2 Frontier/);
  assert.match(laneSummary("hard", "pullRequest"), /2 Frontier audits/);
  assert.match(laneSummary("custom", "issue"), /Customized stage roster/);
});

test("applyStageOverride updates agent/model and recomputes diversity flags", () => {
  const stages = [
    { label: "Implementer", agent: "Claude", model: "sonnet-4", diverse: false },
    { label: "Peer Reviewer", agent: "Codex", model: "o3", diverse: true },
  ];
  const sameAgent = applyStageOverride(stages, 1, { agent: "Claude", model: "sonnet-4" });
  assert.equal(sameAgent[1].agent, "Claude");
  assert.equal(sameAgent[1].model, "sonnet-4");
  assert.equal(sameAgent[1].diverse, false);

  const switchedAgent = applyStageOverride(stages, 0, { agent: "Codex" });
  assert.equal(switchedAgent[0].agent, "Codex");
  assert.equal(switchedAgent[0].model, null);
  assert.equal(switchedAgent[1].diverse, true, "Codex(null) vs Codex(o3) is distinct");
});

test("memoryBackendSummary distinguishes local trial vault vs paid remote S3", () => {
  assert.equal(
    memoryBackendSummary({ state: { kind: "ready" }, backend: { kind: "local" } }).detail,
    "Local trial vault",
  );
  assert.equal(
    memoryBackendSummary({
      state: { kind: "ready" },
      backend: { kind: "s3", bucket: "team-vault" },
    }).detail,
    "Remote S3 · team-vault",
  );
  assert.equal(memoryBackendSummary({ state: { kind: "missing" } }).kind, "absent");
  assert.equal(
    memoryBackendSummary({ state: { kind: "unconfigured", problem: "bad key" } }).kind,
    "missing",
  );
  assert.equal(memoryBackendSummary({ state: { kind: "unconfigured" } }).kind, "unchecked");
});

test("memoryBackendSummary says Checking until team memory's state is read", () => {
  for (const view of [null, undefined, {}, { state: null }]) {
    assert.deepEqual(memoryBackendSummary(view), {
      kind: "unchecked",
      storage: "unknown",
      title: "hippius-mem",
      detail: "Checking…",
    });
  }
});

test("formatAge and itemKey format compact timestamps and stable keys", () => {
  const now = Date.UTC(2026, 10, 28, 14, 0, 0);
  assert.equal(formatAge(Math.floor(now / 1000) - 30, now), "just now");
  assert.equal(formatAge(Math.floor(now / 1000) - 7200, now), "2h ago");
  assert.equal(itemKey(ITEMS[0]), "/work/postil::issue::84");
});

test("parseIssueLabels trims, skips empties, and deduplicates case-insensitively", () => {
  assert.deepEqual(parseIssueLabels(""), []);
  assert.deepEqual(parseIssueLabels("  bug , enhancement, BUG , , docs  "), [
    "bug",
    "enhancement",
    "docs",
  ]);
});

test("a pull request marked ready stays drawn ready until a snapshot has it ready", () => {
  const pr = (number, isDraft) => ({ repoPath: "/r", kind: "pullRequest", number, isDraft });
  const marked = new Map([
    [itemKey(pr(1)), 100],
    [itemKey(pr(2)), 100],
    [itemKey(pr(3)), 100],
  ]);

  // An old snapshot, synced before the marks: #1 still a draft there, #2 ready already, #3
  // left out (kept marked, as the snapshot says nothing of it yet).
  const old = {
    repos: [{ path: "/r", lastSynced: 90 }],
    items: [pr(1, true), pr(2, false), pr(4, true)],
  };
  const kept = keepMarkedReady(old, marked);
  assert.deepEqual(
    kept.items.map((it) => it.isDraft),
    [false, false, true],
  );
  assert.equal(old.items[0].isDraft, true, "the snapshot itself is left as it was");
  assert.deepEqual([...marked.keys()], [itemKey(pr(1)), itemKey(pr(3))]);

  // The sync's snapshot has #1 ready: nothing is marked any more, and the Hub is served as is.
  keepMarkedReady({ repos: [{ path: "/r", lastSynced: 90 }], items: [pr(1, false)] }, marked);
  assert.deepEqual([...marked.keys()], [itemKey(pr(3))]);
  const later = { items: [pr(1, true)] };
  assert.equal(keepMarkedReady(later, new Map()), later);
});

test("a mark goes once its repository synced after it, though GitHub has it a draft again", () => {
  const pr = (number, isDraft) => ({ repoPath: "/r::x", kind: "pullRequest", number, isDraft });
  const marked = new Map([
    [itemKey(pr(1)), 100],
    [itemKey(pr(2)), 100],
  ]);

  // Synced after the marks: #1 turned back into a draft, #2 not listed.
  const synced = { repos: [{ path: "/r::x", lastSynced: 101 }], items: [pr(1, true)] };
  const shown = keepMarkedReady(synced, marked);
  assert.equal(shown.items[0].isDraft, true, "a draft again, so Mark ready comes back");
  assert.equal(marked.size, 0);
});

test("manually selecting a lane sticks across renders and never snaps back to recommendedLane", () => {
  let state = initialLaneState("middle");
  // User picks Hard on a Middle-recommended PR or issue.
  state = selectLaneOption(state, "hard", "middle");
  assert.equal(state.chosenLane, "hard");
  assert.equal(state.baseLane, "hard");
  assert.equal(state.laneCustomized, true);

  // Subsequent renders with the same or different backend recommendation must NOT overwrite Hard.
  state = syncRecommendedLane(state, "middle");
  assert.equal(state.chosenLane, "hard");
  state = syncRecommendedLane(state, "easy");
  assert.equal(state.chosenLane, "hard");

  // Switching to Easy works too.
  state = selectLaneOption(state, "easy", "middle");
  assert.equal(state.chosenLane, "easy");
  state = syncRecommendedLane(state, "middle");
  assert.equal(state.chosenLane, "easy");
});

test("an uncustomized lane follows updated AI recommendations, and custom reset keeps manual base", () => {
  let state = initialLaneState("middle");
  // Background AI evaluation updates recommendation to Easy before user touches the selector.
  state = syncRecommendedLane(state, "easy");
  assert.equal(state.chosenLane, "easy");
  assert.equal(state.baseLane, "easy");
  assert.equal(state.laneCustomized, false);

  // User picks Hard, enters Custom, then resets -> returns to Hard (not back to Easy).
  const preview = [{ agent: "Claude", model: "opus" }];
  state = selectLaneOption(state, "hard", "easy");
  state = selectLaneOption(state, "custom", "easy", preview);
  assert.equal(state.chosenLane, "custom");
  assert.equal(state.baseLane, "hard");
  assert.equal(state.customStages.length, 1);

  state = resetCustomLane(state, "easy");
  assert.equal(state.chosenLane, "hard");
  assert.equal(state.customStages, null);
  assert.equal(state.laneCustomized, true);
  state = syncRecommendedLane(state, "easy");
  assert.equal(state.chosenLane, "hard");
});

test("a pull request that needs a fix starts in Fix, any other in Review", () => {
  assert.equal(initialLaneState("hard").prMode, "review");
  assert.equal(initialLaneState("hard", { needsFix: true }).prMode, "fix");
});

test("Fix or Review follows whether a fix is needed, until the engineer picks one", () => {
  const pull = (extra) => ({ kind: "pullRequest", number: 8, mergeable: "MERGEABLE", ...extra });
  const failing = pull({ checks: [{ name: "unit", status: "COMPLETED", conclusion: "FAILURE" }] });
  const started = initialLaneState("hard", { needsFix: true });
  assert.equal(syncPrMode(started, failing), started);

  // A fix was pushed; its checks then fail too.
  const pushed = syncPrMode(started, { ...failing, settling: true });
  assert.equal(pushed.prMode, "review");
  assert.equal(syncPrMode(pushed, failing).prMode, "fix");

  // Its base moved: whether it still conflicts is not known, until it is.
  assert.equal(syncPrMode(started, pull({ mergeable: "UNKNOWN" })), started);
  assert.equal(
    syncPrMode(started, pull({ mergeable: "UNKNOWN", settling: true })).prMode,
    "review",
  );
  assert.equal(syncPrMode(started, pull()).prMode, "review");

  // Picked, the mode shown already included, or in the Custom lane, it stays.
  const fix = switchPrMode(pushed, "fix", "hard");
  assert.equal(syncPrMode(fix, pull()), fix);
  const review = switchPrMode(pushed, "review", "hard");
  assert.equal(syncPrMode(review, failing), review);
  const custom = selectLaneOption(started, "custom", "hard");
  assert.equal(syncPrMode(custom, pull()), custom);
});

test("switching PR mode exits custom lane cleanly while preserving a manually chosen standard lane", () => {
  let state = initialLaneState("middle");
  state = selectLaneOption(state, "hard", "middle");
  state = switchPrMode(state, "fix", "middle");
  assert.equal(state.prMode, "fix");
  assert.equal(state.chosenLane, "hard");
  assert.equal(state.laneCustomized, true);

  // Entering Custom then switching back to Review exits Custom cleanly to baseLane (Hard).
  state = selectLaneOption(state, "custom", "middle", [{ agent: "Claude", model: null }]);
  state = switchPrMode(state, "review", "middle");
  assert.equal(state.prMode, "review");
  assert.equal(state.chosenLane, "hard");
  assert.equal(state.baseLane, "hard");
  assert.equal(state.customStages, null);
  assert.equal(state.laneCustomized, true);

  // No-op when switching to the already active PR mode.
  assert.equal(switchPrMode(state, "review", "middle"), state);
});

test("explicitly clicking recommendedLane stays locked across Custom reset and PR mode switches", () => {
  let state = initialLaneState("middle");
  // User explicitly clicks Middle (the recommended lane), locking it in.
  state = selectLaneOption(state, "middle", "middle");
  assert.equal(state.laneCustomized, true);
  assert.equal(state.baseLaneCustomized, true);

  // Entering Custom while preview is still loading (null) keeps baseLane and customStages null.
  state = selectLaneOption(state, "custom", "middle", null);
  assert.equal(state.chosenLane, "custom");
  assert.equal(state.baseLane, "middle");
  assert.equal(state.customStages, null);

  // Editing a stage enters Custom with overridden stages; re-clicking Custom preserves edits.
  state = editCustomStage(
    state,
    [{ agent: "Claude", model: "sonnet" }],
    0,
    { agent: "Codex" },
    "middle",
  );
  assert.equal(state.customStages[0].agent, "Codex");
  state = selectLaneOption(state, "custom", "middle", [{ agent: "Claude", model: "sonnet" }]);
  assert.equal(state.customStages[0].agent, "Codex");

  // Resetting Custom keeps Middle locked so a later AI update to Hard does not overwrite it.
  state = resetCustomLane(state, "middle");
  assert.equal(state.chosenLane, "middle");
  assert.equal(state.laneCustomized, true);
  state = syncRecommendedLane(state, "hard");
  assert.equal(state.chosenLane, "middle");

  // Explicit Re-evaluate clears customization while keeping prMode intact.
  state = switchPrMode(state, "fix", "middle");
  state = reEvaluatedLaneState(state, "easy");
  assert.equal(state.chosenLane, "easy");
  assert.equal(state.prMode, "fix");
  assert.equal(state.laneCustomized, false);
  assert.equal(state.baseLaneCustomized, false);
});

test("issueHasReadyPr skips auto-evaluation when an open PR or ready pipeline exists", async () => {
  const { issueHasReadyPr } = await import("./hub.js");
  assert.equal(issueHasReadyPr({ kind: "pullRequest", number: 1 }), false);
  assert.equal(issueHasReadyPr({ kind: "issue", number: 1 }), false);
  assert.equal(
    issueHasReadyPr({
      kind: "issue",
      number: 1,
      linkedPr: { number: 42, url: "https://github.com/o/r/pull/42", isDraft: false },
    }),
    true,
  );
  assert.equal(
    issueHasReadyPr({
      kind: "issue",
      number: 1,
      pipeline: {
        status: "completed",
        threadState: "open",
        pullRequest: { url: "https://github.com/o/r/pull/42", state: "open", isDraft: true },
      },
    }),
    true,
  );
  assert.equal(
    issueHasReadyPr({
      kind: "issue",
      number: 1,
      pipeline: {
        status: "completed",
        threadState: "discarded",
        pullRequest: { url: "https://github.com/o/r/pull/42", state: "closed", isDraft: false },
      },
    }),
    false,
  );
  assert.equal(
    issueHasReadyPr({
      kind: "issue",
      number: 1,
      pipeline: { status: "completed", threadState: "open", pullRequest: null },
    }),
    true,
  );
  assert.equal(
    issueHasReadyPr({
      kind: "issue",
      number: 1,
      pipeline: { status: "running", threadState: "open", pullRequest: null },
    }),
    true,
  );
});

test("issueHasOpenPr distinguishes open PRs from un-opened ready pipelines", async () => {
  const { issueHasOpenPr, openPrInfo } = await import("./hub.js");
  assert.equal(issueHasOpenPr({ kind: "issue", number: 1 }), false);
  assert.equal(
    issueHasOpenPr({
      kind: "issue",
      number: 1,
      pipeline: { status: "completed", threadState: "open", pullRequest: null },
    }),
    false,
  );
  assert.deepEqual(
    openPrInfo({
      kind: "issue",
      number: 1,
      linkedPr: { number: 77, url: "https://github.com/o/r/pull/77", isDraft: true },
    }),
    { number: 77, url: "https://github.com/o/r/pull/77", state: "open", isDraft: true },
  );
  assert.equal(
    issueHasOpenPr({
      kind: "issue",
      number: 1,
      pipeline: {
        status: "completed",
        threadState: "discarded",
        pullRequest: { url: "https://github.com/o/r/pull/77", state: "closed", isDraft: false },
      },
    }),
    false,
  );
});

test("summarizePrReadiness reports review, failures, tests, e2e, and failure-first order", async () => {
  const { summarizePrReadiness } = await import("./hub.js");
  const summary = summarizePrReadiness({
    kind: "pullRequest",
    number: 157,
    isDraft: false,
    mergeable: "MERGEABLE",
    reviewDecision: null,
    pipeline: { status: "completed", writablePr: false, prReviewSubmitted: true, id: "R4" },
    checks: [
      { name: "fmt", workflowName: "check", status: "COMPLETED", conclusion: "SUCCESS" },
      { name: "macos / test", workflowName: "test", status: "COMPLETED", conclusion: "SUCCESS" },
      {
        name: "cargo mutants",
        workflowName: "mutants",
        status: "COMPLETED",
        conclusion: "SKIPPED",
      },
      {
        name: "macos / page e2e",
        workflowName: "test",
        status: "COMPLETED",
        conclusion: "FAILURE",
      },
    ],
  });
  assert.equal(summary.review.label, "Reviewed");
  assert.equal(summary.review.tone, "done");
  assert.equal(summary.failures.label, "1 failing");
  assert.equal(summary.failures.tone, "failed");
  assert.equal(summary.tests.label, "Passed");
  assert.equal(summary.tests.tone, "done");
  assert.equal(summary.e2e.label, "Failed");
  assert.equal(summary.e2e.tone, "failed");
  assert.equal(summary.sortedChecks[0].name, "macos / page e2e");
  assert.equal(summary.sortedChecks.at(-1).name, "cargo mutants");

  // Just pushed to: how the checks ended is of before, and none is told yet.
  const e2eCheck = { name: "page e2e", status: "COMPLETED", conclusion: "FAILURE" };
  const pushed = summarizePrReadiness({
    kind: "pullRequest",
    settling: true,
    checks: [e2eCheck, { name: "unit test", status: "COMPLETED", conclusion: "SUCCESS" }],
  });
  assert.deepEqual(
    [pushed.failures, pushed.tests, pushed.e2e].map(({ label, tone }) => `${label} ${tone}`),
    ["Waiting attention", "Waiting attention", "Waiting attention"],
  );
  assert.deepEqual([pushed.sortedChecks, pushed.counts.failed], [[], 0]);

  // Tests the pull request has none of are not waited for.
  const without = summarizePrReadiness({ kind: "pullRequest", settling: true, checks: [] });
  assert.deepEqual([without.tests.label, without.e2e.label], ["Not run", "No E2E"]);

  const unreviewed = summarizePrReadiness({
    kind: "pullRequest",
    number: 158,
    isDraft: false,
    mergeable: "CONFLICTING",
    reviewDecision: null,
    checks: [],
  });
  assert.equal(unreviewed.review.label, "Not evaluated");
  assert.equal(unreviewed.failures.label, "Conflicts");
  assert.equal(unreviewed.tests.label, "Not run");
  assert.equal(unreviewed.e2e.label, "No E2E");
});

test("whether a pull request needs a review is its evaluation's word on the commit it is at", async () => {
  const { reviewNeed, summarizePrReadiness } = await import("./hub.js");
  const brief = { headOid: "abc", needsReview: true, reason: "Changes a workflow" };
  const pull = {
    kind: "pullRequest",
    number: 5,
    headOid: "abc",
    isDraft: false,
    checks: [],
    brief,
  };
  const light = (item) => {
    const { label, tone } = summarizePrReadiness(item).review;

    return [reviewNeed(item), label, tone];
  };
  assert.deepEqual(light(pull), ["review", "Needed", "failed"]);
  const trivial = { ...pull, brief: { ...brief, needsReview: false } };
  assert.deepEqual(light(trivial), ["trivial", "Not needed", "done"]);

  const pushed = { ...pull, headOid: "def" };
  assert.deepEqual(light(pushed), ["unknown", "Not evaluated", "muted"]);
  assert.deepEqual(light({ ...pushed, aiEvaluating: true }), [
    "evaluating",
    "Evaluating…",
    "accent",
  ]);
  assert.deepEqual(light({ ...pushed, isDraft: true }), ["unknown", "Not reviewed", "attention"]);

  // A review there is says more than whether one is needed.
  const approved = { ...pull, reviewDecision: "APPROVED" };
  assert.equal(summarizePrReadiness(approved).review.label, "Approved");
});

test("classifyCheck handles snake_case job names and prefers job name over workflow name", async () => {
  const { classifyCheck, checkBucket, summarizePrReadiness } = await import("./hub.js");
  assert.equal(classifyCheck({ name: "page_e2e", workflowName: "CI" }), "e2e");
  assert.equal(classifyCheck({ name: "unit_tests", workflowName: "CI" }), "test");
  assert.equal(classifyCheck({ name: "clippy", workflowName: "Test & Lint" }), "lint");
  assert.equal(classifyCheck({ name: "build", workflowName: "Playwright" }), "e2e");

  assert.equal(
    checkBucket({ name: "deploy gate", status: "COMPLETED", conclusion: "ACTION_REQUIRED" }),
    "action",
  );
  assert.equal(
    checkBucket({ name: "stale check", status: "COMPLETED", conclusion: "STALE" }),
    "skipped",
  );
  assert.equal(
    checkBucket({ name: "done null", status: "COMPLETED", conclusion: null }),
    "skipped",
  );

  const actionPr = summarizePrReadiness({
    kind: "pullRequest",
    number: 159,
    checks: [
      { name: "unit_tests", workflowName: "CI", status: "COMPLETED", conclusion: "SUCCESS" },
      { name: "approval", workflowName: "CI", status: "COMPLETED", conclusion: "ACTION_REQUIRED" },
      { name: "old", workflowName: "CI", status: "COMPLETED", conclusion: "STALE" },
    ],
  });
  assert.equal(actionPr.failures.label, "Action required");
  assert.equal(actionPr.failures.tone, "attention");
  assert.equal(actionPr.counts.action, 1);
  assert.equal(actionPr.counts.running, 0);
  assert.equal(actionPr.counts.skipped, 1);
  assert.equal(actionPr.sortedChecks[0].name, "approval");
});

test("buildRepoHubTree nests open PRs under their linked issue, sorts by group priority, and flattens on kind tabs", async () => {
  const { buildRepoHubTree } = await import("./hub.js");
  const repo = "/repos/postil";
  // Backend-sorted order: P0 PR #101 (closes P2 issue #10), P1 standalone PR #102,
  // P2 issue #10 (with local pipeline PR #103 too), P2 issue #11 (no PR).
  const items = [
    {
      repoPath: repo,
      repoName: "postil",
      kind: "pullRequest",
      number: 101,
      title: "Fix urgent crash (#10)",
      priority: "P0",
      priorityScore: 95,
      linkedIssues: [10],
    },
    {
      repoPath: repo,
      repoName: "postil",
      kind: "pullRequest",
      number: 102,
      title: "Standalone refactor",
      priority: "P1",
      priorityScore: 80,
      linkedIssues: [],
    },
    {
      repoPath: repo,
      repoName: "postil",
      kind: "issue",
      number: 10,
      title: "Crash on startup",
      priority: "P2",
      priorityScore: 55,
      linkedPr: { number: 101, url: "https://github.com/o/r/pull/101", isDraft: false },
      pipeline: {
        status: "completed",
        pullRequest: { url: "https://github.com/o/r/pull/103", state: "open", isDraft: true },
      },
    },
    {
      repoPath: repo,
      repoName: "postil",
      kind: "pullRequest",
      number: 103,
      title: "Draft follow-up without closing keyword",
      priority: "P2",
      priorityScore: 50,
      linkedIssues: [],
    },
    {
      repoPath: repo,
      repoName: "postil",
      kind: "issue",
      number: 11,
      title: "Add dark theme polish",
      priority: "P2",
      priorityScore: 40,
    },
  ];

  // On `all`, issue #10 bubbles to top because its child PR #101 is P0, nesting BOTH #101 and #103.
  const allTree = buildRepoHubTree(items, { kind: "all" });
  assert.deepEqual(
    allTree.map((e) => [e.item.kind, e.item.number, e.children.map((c) => c.number)]),
    [
      ["issue", 10, [101, 103]],
      ["pullRequest", 102, []],
      ["issue", 11, []],
    ],
  );

  // On `pullRequest`, returns a flat list of PRs only.
  const prFlat = buildRepoHubTree(items, { kind: "pullRequest" });
  assert.deepEqual(
    prFlat.map((e) => [e.item.number, e.children.length]),
    [
      [101, 0],
      [102, 0],
      [103, 0],
    ],
  );

  // On `issue`, returns issues only with no nested PR children.
  const issueFlat = buildRepoHubTree(items, { kind: "issue" });
  assert.deepEqual(
    issueFlat.map((e) => [e.item.number, e.children.length]),
    [
      [10, 0],
      [11, 0],
    ],
  );

  // Filtering to P0 on `all` keeps parent issue #10 as context (`matchedSelf: false`) above #101.
  const p0Tree = buildRepoHubTree(items, { kind: "all", priority: "P0" });
  assert.equal(p0Tree.length, 1);
  assert.equal(p0Tree[0].item.number, 10);
  assert.equal(p0Tree[0].matchedSelf, false);
  assert.deepEqual(
    p0Tree[0].children.map((c) => c.number),
    [101],
  );

  // Filtering to P2 on `all` excludes non-matching P0 PR #101 so it never leaks or hoists #10.
  const p2Tree = buildRepoHubTree(items, { kind: "all", priority: "P2" });
  assert.deepEqual(
    p2Tree.map((e) => [e.item.number, e.children.map((c) => c.number)]),
    [
      [10, [103]],
      [11, []],
    ],
  );

  // A PR closing two open issues attaches once under the higher-priority issue when unfiltered,
  // and prefers the matching issue when a search filter matches only the lower-priority one.
  const multi = [
    {
      repoPath: repo,
      repoName: "postil",
      kind: "issue",
      number: 20,
      title: "Auth",
      priority: "P1",
    },
    {
      repoPath: repo,
      repoName: "postil",
      kind: "issue",
      number: 21,
      title: "Login",
      priority: "P3",
    },
    {
      repoPath: repo,
      repoName: "postil",
      kind: "pullRequest",
      number: 200,
      title: "Fix Login and Auth",
      priority: "P2",
      linkedIssues: [21, 20],
    },
  ];
  const multiTree = buildRepoHubTree(multi, { kind: "all" });
  assert.deepEqual(
    multiTree.map((e) => [e.item.number, e.children.map((c) => c.number)]),
    [
      [20, [200]],
      [21, []],
    ],
  );
  const loginTree = buildRepoHubTree(multi, { kind: "all", query: "Login" });
  assert.deepEqual(
    loginTree.map((e) => [e.item.number, e.matchedSelf, e.children.map((c) => c.number)]),
    [[21, true, [200]]],
  );

  // A dimmed P0 context parent must not hoist its matching P3 PR above a matching P2 issue.
  const rankItems = [
    { repoPath: repo, repoName: "postil", kind: "issue", number: 30, title: "Big", priority: "P0" },
    {
      repoPath: repo,
      repoName: "postil",
      kind: "issue",
      number: 31,
      title: "SearchMatch",
      priority: "P2",
    },
    {
      repoPath: repo,
      repoName: "postil",
      kind: "pullRequest",
      number: 300,
      title: "SearchMatch child",
      priority: "P3",
      linkedIssues: [30],
    },
  ];
  const rankTree = buildRepoHubTree(rankItems, { kind: "all", query: "SearchMatch" });
  assert.deepEqual(
    rankTree.map((e) => [e.item.number, e.matchedSelf, e.children.map((c) => c.number)]),
    [
      [31, true, []],
      [30, false, [300]],
    ],
  );
});

test("draftCloseIssueComment builds prefilled closing comments for fixed and irrelevant issues", async () => {
  const { draftCloseIssueComment } = await import("./hub.js");
  const fixed = draftCloseIssueComment({
    kind: "issue",
    number: 42,
    aiEvaluation: {
      relevance: "possiblyFixed",
      summary: "Already resolved by PR #159 and commit 1b288f3 in src/hub.rs.",
      considerations: [
        "Open PR guard added in src/site/hub_routes.rs",
        "Covered by unit tests in src/site/tests/hub.rs",
      ],
    },
  });
  assert.equal(fixed.reason, "completed");
  assert.match(fixed.comment, /already been fixed/);
  assert.match(fixed.comment, /PR #159 and commit 1b288f3/);
  assert.match(fixed.comment, /What addressed this:/);
  assert.match(fixed.comment, /- Open PR guard added in src\/site\/hub_routes\.rs/);
  assert.match(fixed.comment, /Please reopen if you are still seeing this issue/);

  const irrelevant = draftCloseIssueComment({
    kind: "issue",
    number: 43,
    aiEvaluation: {
      relevance: "irrelevant",
      summary: "Legacy drawer was removed in v0.1.",
      considerations: [],
    },
  });
  assert.equal(irrelevant.reason, "not_planned");
  assert.match(irrelevant.comment, /no longer applies/);
  assert.match(irrelevant.comment, /Legacy drawer was removed/);
  assert.doesNotMatch(irrelevant.comment, /Details:/);
  assert.match(irrelevant.comment, /Please reopen if this is still needed/);
});

test("resolving conflicts asks the conflict route, never a lane's start", () => {
  const pr = {
    repoPath: "/work/postil",
    kind: "pullRequest",
    number: 12,
    title: "Make a say b",
    url: "https://github.com/org/repo/pull/12",
    baseRef: "main",
    headRef: "feature/fix",
    headOid: "abc123",
    mergeable: "CONFLICTING",
    isDraft: true,
  };
  // Whatever lane is chosen: the request is the page's for the one route that starts no lane.
  for (const lane of ["easy", "middle", "hard", "custom"]) {
    const request = conflictRequest(pr, lane);
    const { path, body } = laneRoute(request);
    assert.equal(path, "api/lane/resolve-conflicts", lane);
    assert.equal(body.action, undefined, "the page's own mark is not sent");
    assert.equal(body.lane, lane === "custom" ? "easy" : lane);
    assert.deepEqual(
      [body.kind, body.number, body.baseBranch, body.headBranch, body.headOid],
      ["pullRequest", 12, "main", "feature/fix", "abc123"],
    );
    assert.equal(body.resolveConflicts, true);
    assert.equal(body.writablePr, true);
    // Nothing a lane's stages would be chosen or instructed by.
    for (const key of ["stageOverrides", "baseLane", "extraInstructions", "humanGate"]) {
      assert.equal(key in body, false, key);
    }
  }

  // Any other request still starts its lane, sent as it is.
  const start = { lane: "middle", kind: "issue", number: 3, title: "Fix it" };
  assert.deepEqual(laneRoute(start), { path: "api/lane/start", body: start });
});

test("prQuickFixAction distinguishes failing CI, merge conflicts, both, and forks", () => {
  const failingCheck = { name: "ci / test", status: "COMPLETED", conclusion: "FAILURE" };
  const passingCheck = { name: "ci / test", status: "COMPLETED", conclusion: "SUCCESS" };

  assert.equal(prQuickFixAction({ kind: "issue", number: 1, mergeable: "CONFLICTING" }), null);

  // Just pushed to: what was red or in conflict may be what the push fixed.
  const pushed = { kind: "pullRequest", number: 1, mergeable: "CONFLICTING", settling: true };
  assert.equal(prQuickFixAction(pushed), null);
  assert.equal(
    prQuickFixAction({
      kind: "pullRequest",
      number: 10,
      isFork: true,
      mergeable: "CONFLICTING",
      checks: [failingCheck],
    }),
    null,
  );
  assert.equal(
    prQuickFixAction({
      kind: "pullRequest",
      number: 11,
      mergeable: "MERGEABLE",
      checks: [passingCheck],
    }),
    null,
  );

  const ciOnly = prQuickFixAction({
    kind: "pullRequest",
    number: 12,
    mergeable: "MERGEABLE",
    checks: [failingCheck],
  });
  assert.equal(ciOnly.kind, "ci");
  assert.equal(ciOnly.labelBase, "Fix Failing CI");
  assert.equal(ciOnly.resolveConflicts, false);

  const conflictsOnly = prQuickFixAction({
    kind: "pullRequest",
    number: 13,
    mergeable: "CONFLICTING",
    checks: [],
  });
  assert.equal(conflictsOnly.kind, "conflicts");
  assert.equal(conflictsOnly.labelBase, "Resolve Conflicts");
  assert.equal(conflictsOnly.resolveConflicts, true);

  const both = prQuickFixAction({
    kind: "pullRequest",
    number: 14,
    mergeable: "conflicting",
    checks: [failingCheck],
  });
  assert.equal(both.kind, "conflicts_and_ci");
  // The conflicts are resolved first, alone: the label promises no more than that.
  assert.equal(both.labelBase, "Resolve Conflicts");
  assert.equal(both.resolveConflicts, true);
});

test("a thread's commits are out of date only against a head read since its last push", () => {
  const pr = { state: "open", lastPushed: "87d217a", lastPushedAt: 1_000 };
  const at = (tip, headOid, headAsOf, more = {}) =>
    unpushedState(pr, tip, { headOid, headAsOf, ...more });
  assert.equal(at("87d217a", "93417da", 2_000), "none");
  assert.equal(at("f0ae8ac", "87d217a", 2_000), "push");
  assert.equal(at("f0ae8ac", "93417da", 2_000), "outdated");
  assert.equal(at("f0ae8ac", "93417da", 1_000), "outdated");
  // Read before the push was recorded, while Postil's own change settles, or not read.
  assert.equal(at("f0ae8ac", "93417da", 999), "push");
  assert.equal(at("f0ae8ac", "93417da", 2_000, { settling: true }), "push");
  assert.equal(at("f0ae8ac", "93417da", undefined), "push");
  assert.equal(at("f0ae8ac", undefined, 2_000), "push");
  assert.equal(unpushedState(pr, "f0ae8ac", null), "push");
  // Pushed from a terminal: GitHub's head is the tip.
  assert.equal(at("f0ae8ac", "f0ae8ac", 2_000), "none");

  // A record from before the time was kept: any head read counts.
  const old = { state: "open", lastPushed: "87d217a" };
  assert.equal(unpushedState(old, "f0ae8ac", { headOid: "93417da", headAsOf: 5 }), "outdated");
  assert.equal(unpushedState({ state: "open" }, "f0ae8ac", { headOid: "x", headAsOf: 5 }), "none");
  assert.equal(unpushedState(null, "f0ae8ac", null), "none");
  assert.equal(unpushedState(pr, null, null), "none");
});

test("a pull request is clear to merge only once the checks of its last push passed", () => {
  const check = (conclusion, status = "COMPLETED") => ({ name: "unit", status, conclusion });
  const pr = (checks, more = {}) => ({ kind: "pullRequest", checks, ...more });
  assert.equal(prStanding(null), null);
  assert.equal(prStanding(pr([check("SUCCESS")])), "clear");
  assert.equal(prStanding(pr([])), "clear", "a repository with no checks");
  assert.equal(prStanding(pr([check("FAILURE")])), "failing");
  assert.equal(prStanding(pr([check(null, "IN_PROGRESS")])), "running");
  assert.equal(prStanding(pr([check("ACTION_REQUIRED")])), "action");
  assert.equal(prStanding(pr([check("SUCCESS")], { mergeable: "CONFLICTING" })), "conflicts");
  assert.equal(prStanding(pr([check("SUCCESS")], { mergeable: "UNKNOWN" })), "unknown");
  assert.equal(prStanding(pr([check("SUCCESS")], { mergeState: "BLOCKED" })), "held");
  assert.equal(prStanding(pr([check(null, "WAITING")])), "action", "a deployment to approve");
  // Just pushed to: what the Hub holds says nothing of the new commit.
  assert.equal(prStanding(pr([check("FAILURE")], { settling: true })), "running");
});

test("what GitHub holds a pull request back for is named, and nothing where it may be merged", () => {
  const checks = [{ name: "unit", status: "COMPLETED", conclusion: "SUCCESS" }];
  const cancelled = [...checks, { name: "e2e", status: "COMPLETED", conclusion: "CANCELLED" }];
  const held = (more) => {
    const hold = mergeHold({ kind: "pullRequest", mergeable: "MERGEABLE", checks, ...more });

    return hold && [hold.id, hold.waits];
  };
  assert.equal(held({}), null, "GitHub gave no verdict");
  for (const mergeState of ["CLEAN", "HAS_HOOKS"]) assert.equal(held({ mergeState }), null);

  assert.deepEqual(held({ mergeState: "BLOCKED" }), ["blocked", false]);
  assert.deepEqual(held({ mergeState: "BEHIND" }), ["behind", false]);
  const review = { mergeState: "BLOCKED", reviewDecision: "REVIEW_REQUIRED" };
  assert.deepEqual(held(review), ["review", true]);
  assert.deepEqual(held({ ...review, autoMerge: true }), ["review", true]);
  assert.deepEqual(held({ mergeState: "BLOCKED", inMergeQueue: true }), ["queue", true]);
  assert.deepEqual(held({ mergeable: "UNKNOWN", mergeState: "UNKNOWN" }), ["checking", true]);
  assert.deepEqual(held({ mergeState: "UNSTABLE", checks: cancelled }), ["checks", false]);
  assert.equal(held({ mergeState: "CLEAN", checks: cancelled }), null);
  const light = summarizePrReadiness({ mergeState: "UNSTABLE", checks: cancelled }).failures;
  assert.equal(light.label, "Checks to run", "not all clear");
  assert.deepEqual(held({ mergeState: "UNKNOWN" }), ["checking", true]);
  assert.deepEqual(held({ mergeState: "UNSTABLE" }), ["checks", false], "one Postil does not see");

  // Auto-merge waits by itself for what nobody has to do, and for ever for the rest.
  assert.deepEqual(held({ mergeState: "BLOCKED", autoMerge: true }), ["auto", true]);
  assert.deepEqual(held({ mergeState: "BEHIND", autoMerge: true }), ["behind", false]);
  const rerun = { mergeState: "BLOCKED", autoMerge: true, checks: cancelled };
  assert.deepEqual(held(rerun), ["checks", false]);

  // A rule that waits for checks, or for the changes asked for, is not named as another one.
  for (const [status, conclusion] of [
    ["COMPLETED", "FAILURE"],
    ["IN_PROGRESS", ""],
  ]) {
    const unsettled = [{ name: "unit", status, conclusion }];
    assert.equal(held({ mergeState: "BLOCKED", checks: unsettled }), null);
    assert.equal(held({ mergeState: "UNSTABLE", checks: unsettled }), null);
  }
  const asked = { mergeState: "BLOCKED", reviewDecision: "CHANGES_REQUESTED" };
  assert.deepEqual(held(asked), ["changes", false]);
  assert.deepEqual(held({ ...asked, autoMerge: true }), ["changes", false]);
  const unruled = { kind: "pullRequest", reviewDecision: "CHANGES_REQUESTED", mergeState: "CLEAN" };
  const empty = { kind: "pullRequest", mergeable: "MERGEABLE", mergeState: "CLEAN", checks: [] };
  assert.equal(mergeHold({ ...empty, changedFiles: 0 }).id, "empty");
  assert.equal(prStanding({ ...empty, changedFiles: 0 }), "empty");
  assert.equal(mergeHold({ ...empty, changedFiles: 1 }), null);
  assert.equal(mergeHold(unruled).id, "changes");
  assert.equal(mergeHold(unruled, { answered: true }), null, "a fix pushed from here");

  // Told of otherwise, and first: a draft, conflicts, a push GitHub has yet to look at.
  assert.equal(held({ mergeState: "BLOCKED", isDraft: true }), null);
  assert.equal(held({ mergeState: "BLOCKED", settling: true }), null);
  assert.equal(held({ mergeState: "DIRTY", mergeable: "CONFLICTING" }), null);
});

test("one file is no plural", () => {
  assert.deepEqual([0, 1, 2].map(filesLabel), ["0 files", "1 file", "2 files"]);
});

test("an issue's evaluation of it as it is says which open issue it repeats, and nothing of one that closed", async () => {
  const { duplicateNote } = await import("./hub.js");
  const issue = (number, duplicateOf) => ({
    kind: "issue",
    number,
    repoPath: "/r",
    revision: "r1",
    aiEvaluation: { summary: "Same ask.", duplicateOf, issueRevision: "r1" },
  });
  const open = [issue(13), issue(14, 13), { kind: "pullRequest", number: 12, repoPath: "/r" }];
  assert.equal(duplicateNote(issue(14, 13), open), "Reads as a duplicate of #13");
  // Closed since, of another repository, a pull request, or not a number: not said.
  assert.equal(duplicateNote(issue(14, 11), open), null);
  assert.equal(duplicateNote({ ...issue(14, 13), repoPath: "/other" }, open), null);
  assert.equal(duplicateNote(issue(14, 12), open), null);
  assert.equal(duplicateNote(issue(14, "13"), open), null);
  assert.equal(duplicateNote(issue(14, 0), [issue(0)]), null);
  assert.equal(duplicateNote(issue(14), open), null);
  assert.equal(duplicateNote({ ...issue(14, 13), kind: "pullRequest" }, open), null);
  assert.equal(duplicateNote(issue(14, 13), undefined), null);
  assert.equal(duplicateNote(null, open), null);
  // An evaluation of the issue before it was edited, or with no revision on either side.
  assert.equal(duplicateNote({ ...issue(14, 13), revision: "r2" }, open), null);
  const unknown = issue(14, 13);
  unknown.revision = "";
  unknown.aiEvaluation.issueRevision = "";
  assert.equal(duplicateNote(unknown, open), null);
});

test("the team row says who wrote a pull request Postil opened, for its review only", async () => {
  const { reviewAuthorNote } = await import("./hub.js");
  const pr = { kind: "pullRequest", number: 7 };
  const preview = { stages: [], authors: ["Claude"] };
  assert.equal(
    reviewAuthorNote(pr, "middle", "review", preview),
    "Written by Claude; reviewed by another agent when one is on",
  );
  assert.equal(
    reviewAuthorNote(pr, "hard", "review", { stages: [], authors: ["Claude", "Codex"] }),
    "Written by Claude and Codex; reviewed by another agent when one is on",
  );
  // A fix writes to it, and agents the engineer chose are their own choice; a custom team
  // left as its base lane's avoids the authors as that lane does.
  assert.equal(reviewAuthorNote(pr, "middle", "fix", preview), null);
  assert.equal(reviewAuthorNote(pr, "custom", "review", preview, [{ agent: "Codex" }]), null);
  assert.equal(
    reviewAuthorNote(pr, "custom", "review", preview, null),
    "Written by Claude; reviewed by another agent when one is on",
  );
  // Not opened by Postil, an issue, or no preview yet.
  assert.equal(reviewAuthorNote(pr, "easy", "review", { stages: [], authors: [] }), null);
  assert.equal(reviewAuthorNote({ kind: "issue" }, "easy", "review", preview), null);
  assert.equal(reviewAuthorNote(pr, "easy", "review", null), null);
});

test("a route for another repository names it, so a run is addressed by repository and id", () => {
  assert.equal(repoRoute("api/lane/start", null), "api/lane/start", "the open project's");
  assert.equal(
    repoRoute("api/lane/start", "/Users/me/work/web app"),
    "api/lane/start?repo=%2FUsers%2Fme%2Fwork%2Fweb%20app",
  );
  // After a query of its own, as a run's read: the same id in two repositories is two runs.
  assert.equal(repoRoute("api/run?id=R2", "/a"), "api/run?id=R2&repo=%2Fa");
  assert.notEqual(repoRoute("api/run?id=R2", "/a"), repoRoute("api/run?id=R2", "/b"));
  assert.equal(repoNameOf("/Users/me/api/"), "api");
  assert.equal(repoNameOf(""), "");
});

// #341: one form whether the lane runs in the open project or in the background.
test("a lane started is said in one form, its repository named when it is not open", () => {
  assert.equal(startedLaneSays("easy", 7), "Started Easy lane for #7");
  assert.equal(startedLaneSays("hard", 2, "web"), "Started Hard lane for web #2 in the background");
  const start = { lane: "easy", kind: "pullRequest", number: 7 };
  assert.equal(
    backgroundStartSays("api/lane/start", start, { id: "R3", lane: "easy" }, "api"),
    "Started Easy lane for api #7 in the background",
  );
});

test("work started in another repository is said, with the pipeline Open leads to", () => {
  const start = { lane: "middle", kind: "issue", number: 7 };
  assert.equal(
    backgroundStartSays("api/lane/start", start, { id: "R3", lane: "middle" }, "api"),
    "Started Middle lane for api #7 in the background",
  );
  assert.deepEqual(startedWorkOf("api/lane/start", { id: "R3" }), {
    pipelineId: "R3",
    threadId: null,
  });
  const pr = { kind: "pullRequest", number: 12 };
  assert.equal(
    backgroundStartSays("api/lane/resolve-conflicts", pr, {}, "web"),
    "Merging the base branch into web #12 in the background",
  );
  // The thread asked is a thread, opened as one: no pipeline has its id.
  assert.deepEqual(
    startedWorkOf("api/lane/resolve-conflicts", { followUp: { thread: "R9", latestRun: "R11" } }),
    { pipelineId: null, threadId: "R9" },
  );
  assert.deepEqual(startedWorkOf("api/lane/resolve-conflicts", { pipeline: { id: "R4" } }), {
    pipelineId: "R4",
    threadId: null,
  });
  assert.equal(startedWorkOf("api/lane/resolve-conflicts", {}), null);
  assert.equal(
    backgroundStartSays("api/lane/retry", { pipeline: "R5" }, { id: "R5" }, "api"),
    "Retrying R5 in api",
  );
});

// #364: Open Pipeline on another repository's item switches the project, and says so.
test("a switch made to show another repository's pipeline is said", () => {
  assert.equal(switchedToShowSays("api", "R7"), "Switched to api to show R7");
});
