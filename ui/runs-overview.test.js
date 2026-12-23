import assert from "node:assert/strict";
import test from "node:test";
import {
  autopilotStepNote,
  canRetryPipeline,
  checkState,
  checkTone,
  checksOf,
  collectAttentionItems,
  collectRunThreads,
  filterRunsAndPipelines,
  isFailingCheck,
  isPassingCheck,
  pipelineStatusLabel,
  prNumberOf,
  onlyHereText,
  ownCheckNote,
  pullWorkText,
  runCardLine,
  runWork,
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
});

test("filterRunsAndPipelines handles filters and search queries", () => {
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
    },
    {
      id: "R1",
      root: doneRun,
      latest: doneRun,
      problem: null,
      live: false,
      needsAttention: false,
    },
  ];
  const pipelines = [
    makePipeline("P1", { status: "awaitingGate", title: "Fix auth flow" }),
    makePipeline("P2", { status: "completed", title: "Docs cleanup" }),
  ];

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
  assert.equal(
    pullWorkText({ kind: "resolvingConflicts" }),
    "Merging the base branch for its conflicts to be resolved…",
  );
  assert.equal(
    pullWorkText({ kind: "runningCheck" }),
    "Running your check before Autopilot goes on…",
  );
  assert.equal(pullWorkText({ kind: "pushing" }), "Pushing the new commits…");
  for (const work of [null, undefined, { kind: "failed", error: "x" }, { kind: "toString" }, {}]) {
    assert.equal(pullWorkText(work), "", JSON.stringify(work));
  }
});

test("what only a thread's worktree holds is named, a few by name", () => {
  assert.equal(onlyHereText(undefined), "");
  assert.equal(onlyHereText({ found: [] }), "");
  assert.match(onlyHereText({ found: [".env", "data/"] }), /folder: \.env, data\/\. Apply/);
  assert.match(onlyHereText({ found: [..."abcdefg"] }), /: a, b, c, d, e and 2 more\./);
  assert.match(onlyHereText({ failed: "no git" }), /could not read .*: no git$/);
});

test("how the engineer's check of their own pipeline's work went is said", () => {
  const commit = "abc1234def";
  const checked = (check) =>
    makePipeline("R1", {
      status: "completed",
      ownCheck: { command: "npm test", commit, ...check },
    });
  const open = { tip: commit, hasPr: false, ahead: false };
  const passed = checked({ state: "passed" });
  const failed = checked({
    state: "failed",
    why: "your check `npm test` failed (exit 1): 2 broke",
  });
  const text = (pipeline, at) => ownCheckNote(pipeline, at)?.text ?? null;

  assert.equal(text(makePipeline("R1", { status: "completed" }), open), null);
  assert.match(text(checked({ state: "underWay" }), open), /^Running your check/);
  assert.equal(text(passed, open), "Your check `npm test` passed at abc1234");
  assert.equal(
    text(checked({ state: "stopped" }), open),
    "Your check was stopped before it was done",
  );
  assert.deepEqual(ownCheckNote(failed, open), {
    text: "Your check `npm test` failed (exit 1): 2 broke",
    tone: "error",
  });

  // On its pull request only a failure still matters; at another commit, or once the thread
  // ended, nothing does.
  assert.equal(text(passed, { ...open, hasPr: true }), null);
  assert.notEqual(text(failed, { ...open, hasPr: true }), null);
  assert.equal(text(failed, { ...open, tip: "fff" }), null);
  assert.equal(text(failed, { ...open, ended: true }), null);
});

test("what Autopilot did not do for its pipeline is said until the engineer has done it", () => {
  const issue = (autopilotEnd) => makePipeline("R1", { status: "completed", autopilotEnd });
  const fix = (autopilotEnd) => ({ ...issue(autopilotEnd), kind: "pullRequest", writablePr: true });
  const open = { hasPr: false, ahead: false };
  assert.deepEqual(autopilotStepNote(issue({ state: "left", why: "no text" }), open), {
    text: "Autopilot left this for you to open the draft pull request: no text",
    tone: "info",
    why: "no text",
  });
  assert.deepEqual(autopilotStepNote(issue({ state: "failed", why: "gh said no" }), open), {
    text: "Autopilot could not open the draft pull request: gh said no",
    tone: "error",
    why: "gh said no",
  });

  // Left when the engineer answered its decision: nothing to open while its reviews still run.
  const reviewing = { ...issue({ state: "left", why: "you decided" }), status: "running" };
  assert.equal(autopilotStepNote(reviewing, open), null);

  // Applied without an answer: there is no pull request to open any more.
  const applied = { ...open, ended: true };
  assert.equal(autopilotStepNote(issue({ state: "left", why: "asked" }), applied), null);

  // Once a pull request is open there is nothing left to say of it.
  const opened = { hasPr: true, ahead: true };
  assert.equal(autopilotStepNote(issue({ state: "failed", why: "x" }), opened), null);

  // A fix is said while the thread holds commits its pull request lacks.
  const behind = { hasPr: true, ahead: true };
  assert.deepEqual(autopilotStepNote(fix({ state: "failed", why: "rejected" }), behind), {
    text: "Autopilot could not push the fix: rejected",
    tone: "error",
    why: "rejected",
  });
  assert.equal(
    autopilotStepNote(fix({ state: "left", why: "unruled" }), behind).text,
    "Autopilot left this for you to push the fix: unruled",
  );
  assert.equal(
    autopilotStepNote(fix({ state: "failed", why: "x" }), { hasPr: true, ahead: false }),
    null,
  );
  // One taken, one being taken, and a pipeline of the engineer's say nothing.
  for (const end of [{ state: "done" }, { state: "underWay" }, undefined, null]) {
    assert.equal(autopilotStepNote(issue(end), open), null, JSON.stringify(end));
  }

  assert.equal(autopilotStepNote(null, open), null);
});

test("a pipeline's status and its pull request's number are read the same in every view", () => {
  assert.equal(pipelineStatusLabel("awaitingGate"), "Plan Gate");
  assert.equal(pipelineStatusLabel("needsDecision"), "Needs Decision");
  assert.equal(pipelineStatusLabel("stopped"), "Stopped");
  assert.equal(pipelineStatusLabel("unknown"), "unknown");
  assert.equal(prNumberOf("https://github.com/o/r/pull/128"), "128");
  assert.equal(prNumberOf("https://github.com/o/r/issues/7"), null);
  assert.equal(prNumberOf(undefined), null);
});

test("needsDecision pipelines surface in attention items and filters without counting as active", () => {
  const decisionPipeline = makePipeline("P9", {
    status: "needsDecision",
    title: "Ambiguous sync rule",
    decision: {
      reason: "Two valid sync behaviors",
      questions: ["Which default?"],
      options: ["A", "B"],
    },
  });
  const items = collectAttentionItems({ pipelines: [decisionPipeline] });
  assert.equal(items.length, 1);
  assert.equal(items[0].kind, "decision");
  assert.equal(items[0].pipelineId, "P9");

  assert.equal(
    filterRunsAndPipelines({ pipelines: [decisionPipeline], filter: "attention" }).pipelines.length,
    1,
  );
  assert.equal(
    filterRunsAndPipelines({ pipelines: [decisionPipeline], filter: "completed" }).pipelines.length,
    0,
  );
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

test("a run's card names its notes, or its stage of a lane", () => {
  const stages = [
    { label: "Implementer", runId: "R3" },
    { label: "Reviewer 1", runId: "R4" },
  ];
  const pipelines = [
    { id: "R1", number: 2, stages: [], historyRunIds: ["R2"] },
    { id: "R3", number: 10, stages },
  ];
  assert.equal(runWork({ id: "R1", notes: [] }, pipelines), "#2");
  assert.equal(runWork({ id: "R2", notes: [] }, pipelines), "#2");
  assert.equal(runWork({ id: "R4", notes: [] }, pipelines), "#10 Reviewer 1");
  assert.equal(runWork({ id: "R4", notes: ["N1", "N2"] }, pipelines), "N1 N2");
  assert.equal(runWork({ id: "R9", notes: [] }, pipelines), "");
});

test("a run's card names the stage it ran though a retry took its place, and says it failed", () => {
  // Plan Judge R34 ended its turn with no verdict; its stage failed. Retried as R35.
  const failedJudge = {
    id: "R33",
    number: 33,
    status: "failed",
    stages: [
      { label: "Architect / Planner", runId: "R33", status: "completed" },
      { label: "Plan Judge & Proposals", runId: "R34", status: "failed" },
    ],
  };
  const judge = makeRun("R34", { notes: [] });
  assert.equal(runWork(judge, [failedJudge]), "#33 Plan Judge & Proposals");
  assert.deepEqual(runCardLine(judge, [failedJudge]), {
    text: "Plan Judge & Proposals failed",
    tone: "failed",
    word: "Failed",
  });
  // The planner's run ended well, and its stage too.
  assert.equal(runCardLine(makeRun("R33"), [failedJudge]).word, "Done");

  const retried = {
    ...failedJudge,
    status: "running",
    stages: [
      failedJudge.stages[0],
      { label: "Plan Judge & Proposals", runId: "R35", status: "running" },
    ],
    historyRunIds: ["R34", "R30"],
    earlierTries: [{ runId: "R34", stage: 1, error: "no verdict" }],
  };
  assert.equal(runWork(judge, [retried]), "#33 Plan Judge & Proposals");
  assert.equal(runCardLine(judge, [retried]).tone, "failed");

  // The pipeline's own id is its first stage's first run, after a revised plan too.
  const revised = { ...retried, stages: [{ ...retried.stages[0], runId: "R36" }] };
  assert.equal(runWork(makeRun("R33", { notes: [] }), [revised]), "#33 Architect / Planner");
  // A follow-up kept in the history has no stage to name.
  assert.equal(runWork(makeRun("R30", { notes: [] }), [retried]), "#33");

  // A stage stopped is marked failed, but its run that had ended its turn did not fail.
  const stoppedJudge = { ...failedJudge, status: "stopped" };
  assert.equal(runCardLine(judge, [stoppedJudge]).word, "Done");
  assert.equal(runWork(judge, [stoppedJudge]), "#33 Plan Judge & Proposals");

  // A run stopped, or of no lane, says what its own status says.
  const stopped = makeRun("R34", { entries: [{ kind: "ended", reason: "cancelled" }] });
  assert.equal(runCardLine(stopped, [failedJudge]).tone, "idle");
  assert.equal(runCardLine(makeRun("R9"), [failedJudge]).word, "Done");
});

test("a pipeline whose thread ended offers no Retry (#256)", () => {
  assert.equal(canRetryPipeline({ status: "stopped" }), true);
  assert.equal(canRetryPipeline({ status: "failed" }, "open"), true);
  assert.equal(canRetryPipeline({ status: "stopped" }, "evicted"), true);
  assert.equal(canRetryPipeline({ status: "stopped" }, "discarded"), false);
  assert.equal(canRetryPipeline({ status: "failed" }, "applied"), false);
  assert.equal(canRetryPipeline({ status: "completed" }, "open"), false);
  assert.equal(canRetryPipeline({ status: "awaitingGate" }), false);
  assert.equal(canRetryPipeline(null), false);
});
