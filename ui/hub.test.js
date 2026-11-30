import assert from "node:assert/strict";
import test from "node:test";

import {
  AUTO_SYNC_INTERVAL_MS,
  HUB_DIVIDER_GAPS,
  HUB_PANE_DEFAULTS,
  HUB_PANE_LIMITS,
  HUB_QUEUE_MIN,
  LANES,
  applyStageOverride,
  countItemsByKind,
  dragHubPane,
  filterHubItems,
  fitHubPanes,
  formatAge,
  groupByPriority,
  itemKey,
  laneLabel,
  laneSummary,
  memoryBackendSummary,
  parseIssueLabels,
  resetHubPane,
  shouldAutoSync,
  stepHubPane,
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

test("groupByPriority preserves P0..P3 ordering and omits empty buckets", () => {
  const groups = groupByPriority(ITEMS);
  assert.deepEqual(
    groups.map((g) => g.priority),
    ["P0", "P1", "P3"],
  );
  assert.equal(groups[0].items[0].number, 84);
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

test("formatAge and itemKey format compact timestamps and stable keys", () => {
  const now = Date.UTC(2026, 10, 28, 14, 0, 0);
  assert.equal(formatAge(Math.floor(now / 1000) - 30, now), "just now");
  assert.equal(formatAge(Math.floor(now / 1000) - 7200, now), "2h ago");
  assert.equal(itemKey(ITEMS[0]), "/work/postil::issue::84");
});

test("fitHubPanes shrinks inspector then repos to preserve queue minimum", () => {
  assert.deepEqual(fitHubPanes({ repos: 300, inspector: 520 }, 1400), {
    repos: 300,
    inspector: 520,
  });
  // 300 + 520 + 260 + 16 = 1096; in a 900 px shell, 196 px comes from inspector first.
  assert.deepEqual(fitHubPanes({ repos: 300, inspector: 520 }, 900), {
    repos: 300,
    inspector: 324,
  });
  // In an 800 px shell, inspector stops at 320 (-200) and repos gives the remaining 96.
  assert.deepEqual(fitHubPanes({ repos: 300, inspector: 520 }, 800), {
    repos: 204,
    inspector: 320,
  });
  // Never below minimums.
  assert.deepEqual(fitHubPanes({ repos: 300, inspector: 520 }, 500), {
    repos: HUB_PANE_LIMITS.repos[0],
    inspector: HUB_PANE_LIMITS.inspector[0],
  });
});

test("dragHubPane, stepHubPane, and resetHubPane match main pane divider semantics", () => {
  const start = { ...HUB_PANE_DEFAULTS };
  assert.deepEqual(dragHubPane(start, "repos", 324.4, 1400), { repos: 320, inspector: 520 });
  assert.deepEqual(dragHubPane(start, "inspector", 996, 1400), { repos: 248, inspector: 400 });
  // Wide monitor: inspector can expand well past the old 720 px cap.
  assert.deepEqual(dragHubPane(start, "inspector", 1496, 2500), { repos: 248, inspector: 1000 });

  // Respects room left for queue minimum in a narrow shell.
  const narrow = dragHubPane(start, "repos", 600, 900);
  assert.equal(narrow.repos, 900 - HUB_QUEUE_MIN - HUB_DIVIDER_GAPS - HUB_PANE_LIMITS.inspector[0]);

  // Arrow keys: right widens repos and narrows inspector.
  assert.equal(stepHubPane(start, "repos", 16, 1400).repos, 264);
  assert.equal(stepHubPane(start, "inspector", 16, 1400).inspector, 504);
  assert.equal(stepHubPane(start, "inspector", -64, 1400).inspector, 584);

  // Double-click resets only the chosen pane.
  assert.deepEqual(resetHubPane({ repos: 400, inspector: 600 }, "repos"), {
    repos: HUB_PANE_DEFAULTS.repos,
    inspector: 600,
  });
  assert.deepEqual(resetHubPane({ repos: 400, inspector: 600 }, "inspector"), {
    repos: 400,
    inspector: HUB_PANE_DEFAULTS.inspector,
  });
});

test("parseIssueLabels trims, skips empties, and deduplicates case-insensitively", () => {
  assert.deepEqual(parseIssueLabels(""), []);
  assert.deepEqual(parseIssueLabels("  bug , enhancement, BUG , , docs  "), [
    "bug",
    "enhancement",
    "docs",
  ]);
});

test("countItemsByKind counts issues and pull requests separately", () => {
  assert.deepEqual(countItemsByKind(ITEMS), { issue: 2, pullRequest: 1 });
  assert.deepEqual(countItemsByKind([]), { issue: 0, pullRequest: 0 });
});

test("shouldAutoSync enforces interval, visibility, and active-sync guards", () => {
  assert.equal(AUTO_SYNC_INTERVAL_MS, 120_000);
  const base = {
    shown: true,
    hidden: false,
    syncing: false,
    repoCount: 1,
    ghAvailable: true,
    lastSyncedMs: 1_000,
    nowMs: 1_000 + AUTO_SYNC_INTERVAL_MS,
  };
  assert.equal(shouldAutoSync(base), true);
  assert.equal(shouldAutoSync({ ...base, nowMs: 1_000 + AUTO_SYNC_INTERVAL_MS - 1 }), false);
  assert.equal(shouldAutoSync({ ...base, shown: false }), false);
  assert.equal(shouldAutoSync({ ...base, hidden: true }), false);
  assert.equal(shouldAutoSync({ ...base, syncing: true }), false);
  assert.equal(shouldAutoSync({ ...base, repoCount: 0 }), false);
  assert.equal(shouldAutoSync({ ...base, ghAvailable: false }), false);
});
