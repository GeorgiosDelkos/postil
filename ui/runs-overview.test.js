import assert from "node:assert/strict";
import test from "node:test";
import {
  RUNS_PANE_DEFAULTS,
  RUNS_PANE_LIMITS,
  checkState,
  checkTone,
  checksOf,
  collectAttentionItems,
  collectRunThreads,
  collectSessionSummary,
  dragRunsPane,
  filterRunsAndPipelines,
  fitRunsPanes,
  isFailingCheck,
  isPassingCheck,
  pipelineStatusLabel,
  prNumberOf,
  pullWorkText,
  resetRunsPane,
  stepRunsPane,
} from "./runs-overview.js";

const makeRun = (id, overrides = {}) => ({
  id,
  agent: "Claude",
  status: "ended",
  notes: ["N1"],
  entries: [{ kind: "ended", reason: "end_turn" }],
  ...overrides,
});

const makePipeline = (id, overrides = {}) => ({
  id,
  kind: "issue",
  number: 42,
  title: "Add session overview",
  lane: "hard",
  status: "running",
  stages: [
    { index: 0, kind: "implement", label: "Implementer", agent: "Claude", status: "running" },
  ],
  ...overrides,
});

test("fitRunsPanes clamps list width and preserves minimum detail width", () => {
  assert.deepEqual(fitRunsPanes({ list: 100 }, 1200), { list: RUNS_PANE_LIMITS.list[0] });
  assert.deepEqual(fitRunsPanes({ list: 900 }, 1200), { list: RUNS_PANE_LIMITS.list[1] });
  assert.deepEqual(fitRunsPanes({ list: 480 }, 760), { list: 330 });
  assert.deepEqual(resetRunsPane(), RUNS_PANE_DEFAULTS);
});

test("dragRunsPane and stepRunsPane move within bounds", () => {
  const dragged = dragRunsPane({ list: 348 }, 405, 1200);
  assert.equal(dragged.list, 400);
  const stepped = stepRunsPane(dragged, -32, 1200);
  assert.equal(stepped.list, 368);
});

test("collectAttentionItems extracts awaitingGate pipelines, open permissions, and open questions", () => {
  const waitingRun = makeRun("R4", {
    status: "waiting",
    entries: [
      {
        kind: "permission",
        request: 1,
        title: "Run cargo test",
        options: [{ id: "allow", name: "Allow", kind: "allow_once" }],
      },
      {
        kind: "question",
        request: 2,
        message: "Pick a target branch",
        fields: [],
      },
    ],
  });
  const gatePipeline = makePipeline("P1", { status: "awaitingGate" });
  const runningPipeline = makePipeline("P2", { status: "running" });

  const items = collectAttentionItems({
    liveRuns: [waitingRun],
    pipelines: [gatePipeline, runningPipeline],
  });
  assert.equal(items.length, 3);
  assert.deepEqual(
    items.map((item) => item.kind),
    ["gate", "permission", "question"],
  );
});

test("collectRunThreads filters out child review, follow-up, analysis, and remember runs", () => {
  const r1 = makeRun("R1", { notes: ["N1"] });
  const r2 = makeRun("R2", {
    notes: ["N1"],
    followUp: { of: "R1" },
    status: "running",
    entries: [],
  });
  const r3 = makeRun("R3", { review: { of: "R1", stage: 0 } });
  const r4 = makeRun("R4", { analysis: true });
  const r5 = makeRun("R5", { remember: true });
  const byIdMap = new Map([r1, r2, r3, r4, r5].map((r) => [r.id, r]));

  const threads = collectRunThreads({
    ids: ["R5", "R4", "R3", "R2", "R1"],
    byId: (id) => byIdMap.get(id) ?? null,
    knownViews: [r1, r2, r3, r4, r5],
    liveRuns: [r2],
    liveThread: (id) => (id === "R2" ? "R1" : undefined),
    failure: () => null,
  });

  assert.equal(threads.length, 1);
  assert.equal(threads[0].id, "R1");
  assert.equal(threads[0].latest.id, "R2");
  assert.equal(threads[0].live, true);
  assert.equal(threads[0].followUpCount, 1);
});

test("collectSessionSummary and filterRunsAndPipelines handle filters and search queries", () => {
  const liveRun = makeRun("R2", { status: "running", agent: "Codex", notes: ["N9"], entries: [] });
  const doneRun = makeRun("R1", { status: "ended", agent: "Claude", notes: ["N1"] });
  const threads = [
    {
      id: "R2",
      root: liveRun,
      latest: liveRun,
      problem: null,
      live: true,
      needsAttention: false,
      followUpCount: 0,
    },
    {
      id: "R1",
      root: doneRun,
      latest: doneRun,
      problem: null,
      live: false,
      needsAttention: false,
      followUpCount: 0,
    },
  ];
  const pipelines = [
    makePipeline("P1", { status: "awaitingGate", title: "Fix auth flow" }),
    makePipeline("P2", { status: "completed", title: "Docs cleanup" }),
  ];

  const summary = collectSessionSummary({ liveRuns: [liveRun], pipelines, threads });
  assert.equal(summary.liveCount, 1);
  assert.equal(summary.attentionCount, 1);
  assert.equal(summary.activePipelineCount, 1);
  assert.equal(summary.threadCount, 2);

  assert.equal(filterRunsAndPipelines({ pipelines, threads, filter: "live" }).threads.length, 1);
  assert.equal(
    filterRunsAndPipelines({ pipelines, threads, filter: "attention" }).pipelines.length,
    1,
  );
  assert.equal(
    filterRunsAndPipelines({ pipelines, threads, filter: "pipelines" }).threads.length,
    0,
  );
  assert.equal(
    filterRunsAndPipelines({ pipelines, threads, filter: "completed" }).threads.length,
    1,
  );
  assert.equal(filterRunsAndPipelines({ pipelines, threads, query: "codex" }).threads.length, 1);
  assert.equal(filterRunsAndPipelines({ pipelines, threads, query: "auth" }).pipelines.length, 1);
});

test("a check fails in the states the server offers the agent fix for", () => {
  for (const conclusion of ["FAILURE", "error", "TIMED_OUT", "STARTUP_FAILURE"]) {
    assert.equal(isFailingCheck({ conclusion, status: "COMPLETED" }), true, conclusion);
    assert.equal(isPassingCheck({ conclusion, status: "COMPLETED" }), false, conclusion);
  }
  for (const conclusion of ["SUCCESS", "NEUTRAL", "skipped"]) {
    assert.equal(isFailingCheck({ conclusion }), false, conclusion);
    assert.equal(isPassingCheck({ conclusion }), true, conclusion);
  }
  // Cancelled (most often for a newer push), or awaiting a maintainer's approval: neither.
  for (const conclusion of ["CANCELLED", "ACTION_REQUIRED"]) {
    assert.equal(isFailingCheck({ conclusion, status: "COMPLETED" }), false, conclusion);
    assert.equal(isPassingCheck({ conclusion, status: "COMPLETED" }), false, conclusion);
  }
  // No conclusion yet: the status decides, and with neither it is pending.
  assert.equal(checkState({ conclusion: "", status: "in_progress" }), "IN_PROGRESS");
  assert.equal(checkState({}), "PENDING");
  assert.equal(isFailingCheck({}), false);
});

test("a check is drawn failed, done, idle or working", () => {
  assert.equal(checkTone({ conclusion: "TIMED_OUT", status: "COMPLETED" }), "failed");
  assert.equal(checkTone({ conclusion: "NEUTRAL", status: "COMPLETED" }), "done");
  assert.equal(checkTone({ conclusion: "CANCELLED", status: "COMPLETED" }), "idle");
  assert.equal(checkTone({ conclusion: "action_required", status: "COMPLETED" }), "idle");
  assert.equal(checkTone({ conclusion: "", status: "QUEUED" }), "working");
  assert.equal(checkTone({}), "working");
});

test("pull request work under way is said in words, and nothing else is", () => {
  assert.equal(pullWorkText({ kind: "fixingCi" }), "Reading the failing checks and their logs…");
  assert.equal(pullWorkText({ kind: "pushing" }), "Pushing the new commits…");
  for (const work of [null, undefined, { kind: "failed", error: "x" }, { kind: "toString" }, {}]) {
    assert.equal(pullWorkText(work), "", JSON.stringify(work));
  }
});

test("a pipeline's status and its pull request's number are read the same in every view", () => {
  assert.equal(pipelineStatusLabel("awaitingGate"), "Plan Gate");
  assert.equal(pipelineStatusLabel("stopped"), "Stopped");
  assert.equal(pipelineStatusLabel("unknown"), "unknown");
  assert.equal(prNumberOf("https://github.com/o/r/pull/128"), "128");
  assert.equal(prNumberOf("https://github.com/o/r/issues/7"), null);
  assert.equal(prNumberOf(undefined), null);
});

test("a turn's worst claimed check is read from its report, and none without one", () => {
  const report = { checks: [{ command: "cargo test", result: "passed" }] };
  const failed = makeRun("R1", {
    entries: [
      { kind: "tool", id: "t1", title: "cargo test", tool: "execute", status: "failed" },
      { kind: "report", report },
    ],
  });
  assert.equal(checksOf(failed), "failed");
  // Kept by its entries: the same answer again, without folding the run once more.
  assert.equal(checksOf(failed), "failed");
  assert.equal(checksOf(makeRun("R2")), null);
  assert.equal(checksOf(null), null);
});
