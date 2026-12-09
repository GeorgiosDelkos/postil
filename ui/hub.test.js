import assert from "node:assert/strict";
import test from "node:test";

import {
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
  keepMarkedReady,
  laneLabel,
  laneSummary,
  memoryBackendSummary,
  parseIssueLabels,
  resetHubPane,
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
  // 300 + 520 + 260 + 20 = 1100; in a 900 px shell, 200 px comes from inspector first.
  assert.deepEqual(fitHubPanes({ repos: 300, inspector: 520 }, 900), {
    repos: 300,
    inspector: 320,
  });
  // In an 800 px shell, inspector stops at 320 (-200) and repos gives the remaining 100.
  assert.deepEqual(fitHubPanes({ repos: 300, inspector: 520 }, 800), {
    repos: 200,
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
  assert.deepEqual(dragHubPane(start, "repos", 325.4, 1400), { repos: 320, inspector: 520 });
  assert.deepEqual(dragHubPane(start, "inspector", 995, 1400), { repos: 248, inspector: 400 });
  // Wide monitor: inspector can expand well past the old 720 px cap.
  assert.deepEqual(dragHubPane(start, "inspector", 1495, 2500), { repos: 248, inspector: 1000 });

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
