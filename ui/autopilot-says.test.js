import test from "node:test";
import assert from "node:assert/strict";

import {
  AUTOPILOT_OFF_SAYS,
  autopilotDockLabel,
  autopilotIdle,
  autopilotPausedSays,
  autopilotQuotaHoldSays,
  autopilotCatchUpHeldSays,
  autopilotDailyHoldSays,
  autopilotDiskHoldSays,
  autopilotQueueSays,
  autopilotQueuedSays,
  autopilotOutcome,
  autopilotReasonIsMarkdown,
  autopilotRows,
  autopilotRule,
  autopilotTurnOnSays,
  autopilotWaiting,
  autopilotWaitingTone,
} from "./autopilot-says.js";

test("the Autopilot sheet says why nothing was done", () => {
  const rules = { autoReviewPrs: false, autoImplementLabel: null };
  assert.equal(autopilotIdle(null, rules), "Reading…");
  assert.equal(autopilotIdle({ enabled: false }, rules), "Nothing done yet");
  assert.match(autopilotIdle({ enabled: true }, rules), /^No rule is on/);
  const ruled = { ...rules, autoImplementLabel: "postil:auto" };
  assert.match(autopilotIdle({ enabled: true }, ruled), /new on GitHub from now on/);
});

test("what Autopilot did is said in plain words, never by the server's names", () => {
  const said = {
    launched: "Started",
    deferredQuota: "Waiting for quota",
    deferredConcurrency: "Waiting for a free slot",
    deferredPlanGate: "Waiting for your approval",
    deferredUnknownUser: "Waiting for your GitHub sign-in",
    deferredEvaluation: "Waiting for its evaluation",
    deferredCiFix: "Waiting for the fix of its checks",
    deferredChecks: "Waiting for its checks",
    deferredDisk: "Waiting for disk space",
    deferredFirstCommit: "Waiting for a first commit",
    skippedDuplicate: "Skipped: already covered",
    skippedOutOfTries: "Left for you to fix",
    skippedActivePipeline: "Skipped: already under way",
    skippedIgnoredLabel: "Skipped: label",
    skippedNotMyPr: "Skipped: not your pull request",
    skippedNotMyIssue: "Skipped: not your issue",
    skippedForkPr: "Skipped: from a fork",
    skippedNeedsDecision: "Skipped: needs your decision",
    skippedConflictingPr: "Skipped: has conflicts",
    skippedBlocked: "Skipped: blocked",
    droppedPending: "No longer needed",
    openedPullRequest: "Opened a draft pull request",
    pushedFix: "Pushed the fix",
    skippedPullRequest: "Left for you to finish",
    askedFirst: "Stopped to ask you",
    failed: "Failed",
  };
  for (const [outcome, words] of Object.entries(said)) {
    assert.equal(autopilotOutcome(outcome).words, words);
  }

  assert.equal(autopilotOutcome("launched").tone, "work");
  assert.equal(autopilotOutcome("deferredConcurrency").tone, "info");
  assert.equal(autopilotOutcome("skippedIgnoredLabel").tone, "rest");
  assert.equal(autopilotOutcome("pushedFix").tone, "work");
  assert.equal(autopilotOutcome("skippedPullRequest").tone, "you");
  assert.equal(autopilotOutcome("deferredPlanGate").tone, "you");
  assert.equal(autopilotOutcome("failed").tone, "fail");
});

test("an outcome a newer server sends is said by its name, in words", () => {
  assert.deepEqual(autopilotOutcome("skippedArchivedRepo"), {
    words: "Skipped archived repo",
    tone: "rest",
  });
  assert.deepEqual(autopilotOutcome("deferredRateLimit"), {
    words: "Deferred rate limit",
    tone: "info",
  });
  assert.deepEqual(autopilotOutcome("launchFailed"), { words: "Launch failed", tone: "fail" });
  assert.deepEqual(autopilotOutcome("handed_over"), { words: "Handed over", tone: "work" });
  assert.deepEqual(autopilotOutcome(undefined), { words: "Noted", tone: "work" });
  assert.deepEqual(autopilotOutcome(""), { words: "Noted", tone: "work" });
});

test("a rule is named as its switch in Settings is", () => {
  assert.equal(autopilotRule("reviewPr"), "Review pull requests");
  assert.equal(autopilotRule("planIssue"), "Plan urgent issues");
  assert.equal(autopilotRule("fixFailingCi"), "Fix my failing checks");
  assert.equal(autopilotRule("implementEasyIssue"), "Build labelled issues");
  assert.equal(autopilotRule("closeStaleIssue"), "Close stale issue");
  assert.equal(autopilotRule(undefined), "");
});

test("a failure's reason is an error's words and is shown as they are", () => {
  assert.equal(autopilotReasonIsMarkdown("failed"), false);
  for (const outcome of [
    "launched",
    "deferredConcurrency",
    "skippedIgnoredLabel",
    "somethingNew",
  ]) {
    assert.equal(autopilotReasonIsMarkdown(outcome), true, outcome);
  }
});

test("Turn off says Autopilot then takes no further step of a pipeline it launched", () => {
  assert.match(AUTOPILOT_OFF_SAYS, /no further step/);
  assert.match(AUTOPILOT_OFF_SAYS, /left for you/);
});

test("off, the Autopilot sheet says what turning it on would take up", () => {
  assert.equal(autopilotTurnOnSays(null), null);
  const none = { autoReviewPrs: false, autoImplementLabel: "  " };
  assert.match(autopilotTurnOnSays(none), /^No rule is on/);
  const some = {
    autoReviewPrs: true,
    autoPlanHighPriorityIssues: false,
    autoFixMyFailingCi: true,
    autoImplementLabel: "postil:auto",
  };
  assert.equal(
    autopilotTurnOnSays(some),
    "Turned on, it first takes up what is open now under: Review pull requests, " +
      "Fix my failing checks, Build labelled issues (postil:auto). Change them under Rules first.",
  );
});

test("the Autopilot button counts what waits in the queue, paused or off too", () => {
  const queued = {
    repoName: "playground",
    number: 13,
    rule: "implementEasyIssue",
    reason: "Easy issue #13 carries `autopilot`",
  };
  assert.equal(autopilotDockLabel(null), "Autopilot: off");
  assert.equal(
    autopilotDockLabel({ enabled: true, activeCount: 0, pendingCount: 0 }),
    "Autopilot: active",
  );
  assert.equal(
    autopilotDockLabel({ enabled: true, activeCount: 1, pendingCount: 1, pending: [queued] }),
    "Autopilot: 2 in hand",
  );
  assert.equal(
    autopilotDockLabel({ enabled: true, paused: true, pendingCount: 1, pending: [queued] }),
    "Autopilot: paused · 1 waiting",
  );
  assert.equal(
    autopilotDockLabel({ enabled: true, paused: true, pendingCount: 0 }),
    "Autopilot: paused",
  );
  assert.equal(
    autopilotDockLabel({ enabled: false, pendingCount: 2 }),
    "Autopilot: off · 2 waiting",
  );
  // The corner counts what the label and the list do.
  assert.equal(autopilotWaiting({ enabled: false, pendingCount: 1, pending: [queued, queued] }), 2);
  assert.equal(autopilotWaiting(null), 0);
});

test("the Autopilot sheet says a pause holds in every window and after a restart", () => {
  assert.equal(autopilotPausedSays(null), null);
  assert.equal(autopilotPausedSays({ enabled: true, paused: false }), null);
  assert.equal(autopilotPausedSays({ enabled: false, paused: true }), null, "off says off");
  assert.equal(
    autopilotPausedSays({ enabled: true, paused: true }),
    "Paused in every Postil window, and after a restart too, until Resume: nothing new starts. What it started goes on to its end.",
  );
});

test("the Autopilot sheet says what becomes of the launches that wait", () => {
  assert.equal(autopilotQueueSays(null), null);
  assert.equal(autopilotQueueSays({ enabled: true, paused: true, pendingCount: 0 }), null);
  const paused = autopilotQueueSays({ enabled: true, paused: true, pendingCount: 1 });
  assert.match(paused, /^1 launch waits for Resume\. Resumed, it starts within the limits/);
  assert.match(paused, /Turned off, it waits until Autopilot is on again\.$/);
  assert.match(
    autopilotQueueSays({ enabled: false, pendingCount: 2 }),
    /^2 launches wait for Autopilot to be turned on\. Then they start/,
  );
  assert.match(
    autopilotQueueSays({ enabled: true, paused: false, pendingCount: 1 }),
    /^1 launch waits to start, tried again until it can/,
  );
});

test("the Autopilot sheet says when the disk holds launches back, while it runs (#368)", () => {
  const ap = {
    enabled: true,
    paused: false,
    pendingCount: 1,
    diskHold: {
      free: 5_000_000_000,
      floor: 20_000_000_000,
      detail: "5 GB is free on the worktrees' disk, under the 20 GB Postil keeps free",
    },
  };
  assert.equal(
    autopilotDiskHoldSays(ap),
    "Launches are held: 5 GB is free on the worktrees' disk, under the 20 GB Postil keeps free. They start once there is room; ending threads frees some.",
  );
  assert.equal(autopilotDiskHoldSays({ ...ap, paused: true }), null);
  assert.equal(autopilotDiskHoldSays({ ...ap, enabled: false }), null);
  assert.equal(autopilotDiskHoldSays({ enabled: true }), null, "an older server says none");
  assert.equal(autopilotDiskHoldSays(null), null);
  // None queued, none is said to start: a catch-up queues nothing (#381).
  assert.equal(
    autopilotDiskHoldSays({ ...ap, pendingCount: 0 }),
    "Launches are held: 5 GB is free on the worktrees' disk, under the 20 GB Postil keeps free. Ending threads frees some.",
  );
});

test("the Autopilot sheet says when the daily limit lets the next launch start", () => {
  const ap = { enabled: true, paused: false, dailyHold: { limit: 10, until: 10_000 } };
  assert.equal(
    autopilotDailyHoldSays(ap, 10_000 - 3 * 3600 + 60),
    "Launches are held: Autopilot is at your daily limit of 10. The next may start in 3 h.",
  );
  assert.match(autopilotDailyHoldSays(ap, 10_000 - 90), /in 2 min\.$/);
  assert.match(autopilotDailyHoldSays(ap, 10_001), /in 1 min\.$/);
  assert.equal(autopilotDailyHoldSays({ ...ap, paused: true }), null);
  assert.equal(autopilotDailyHoldSays({ enabled: true }), null);
});

test("the Autopilot sheet lists what its catch-up holds for the disk, while it runs (#381)", () => {
  const ap = {
    enabled: true,
    paused: false,
    catchUpHeld: [
      {
        repoPath: "/r",
        repoName: "api",
        kind: "issue",
        number: 21,
        title: "Fix the typo",
        url: "https://github.com/o/api/issues/21",
        rule: "implementEasyIssue",
      },
    ],
  };
  assert.deepEqual(autopilotCatchUpHeldSays(ap), [
    "Catching up on what was open when Autopilot was turned on waits for disk space, from api #21 · Fix the typo (Build labelled issues). Nothing is queued for it: it is tried again every 30 seconds while Autopilot runs.",
  ]);
  const behind = { ...ap.catchUpHeld[0], rule: "planIssue", behindPlanOf: 12 };
  assert.deepEqual(autopilotCatchUpHeldSays({ ...ap, catchUpHeld: [behind] }), [
    "api #21 · Fix the typo (Plan urgent issues) waits until you answer the plan of api #12: one plan at a time in each project.",
  ]);
  const uncommitted = { ...ap.catchUpHeld[0], needsCommit: true };
  assert.deepEqual(autopilotCatchUpHeldSays({ ...ap, catchUpHeld: [uncommitted] }), [
    "api #21 · Fix the typo (Build labelled issues) waits for the project's first commit, which an agent's branch starts from. Commit once there, or start work on it yourself and Postil offers to.",
  ]);
  assert.deepEqual(autopilotCatchUpHeldSays({ ...ap, paused: true }), []);
  assert.deepEqual(autopilotCatchUpHeldSays({ ...ap, enabled: false }), []);
  assert.deepEqual(autopilotCatchUpHeldSays({ enabled: true }), [], "an older server says none");
  assert.deepEqual(autopilotCatchUpHeldSays(null), []);
});

test("the Autopilot sheet says whose quota holds launches back, while it runs (#346)", () => {
  const ap = {
    enabled: true,
    paused: false,
    quotaHolds: [
      {
        agent: "Claude",
        unknown: true,
        detail: "its last check failed: rate-limited (HTTP 429)",
        retryAt: 1_000,
      },
      { agent: "Codex", unknown: false, detail: "at 93% (limit 80%)" },
    ],
  };
  assert.deepEqual(autopilotQuotaHoldSays(ap, 1_000 - 9 * 60), [
    "Launches that need Claude are held: its quota is unknown: its last check failed: rate-limited (HTTP 429). It is checked again in 9m.",
    "Launches that need Codex are held: its quota is at 93% (limit 80%).",
  ]);
  assert.deepEqual(autopilotQuotaHoldSays({ ...ap, paused: true }), []);
  assert.deepEqual(autopilotQuotaHoldSays({ ...ap, enabled: false }), []);
  assert.deepEqual(autopilotQuotaHoldSays({ enabled: true }), [], "an older server says none");
  assert.deepEqual(autopilotQuotaHoldSays(null), []);
});

const entryOf = (id, number, rule, outcome, more = {}) => ({
  id,
  repoPath: "/r",
  kind: "issue",
  number,
  rule,
  outcome,
  ...more,
});

test("the Autopilot sheet leaves out what an item has gone on from", () => {
  const ids = (ap) => autopilotRows(ap).done.map(({ id }) => id);
  const entries = [
    entryOf("ended", 8, "fixFailingCi", "skippedPullRequest", { pipelineId: "R4" }),
    entryOf("started", 45, "planIssue", "launched", { pipelineId: "R9" }),
    entryOf("dropped", 45, "implementEasyIssue", "droppedPending"),
    entryOf("waited", 45, "planIssue", "deferredConcurrency"),
    entryOf("begun", 8, "fixFailingCi", "launched", { pipelineId: "R4" }),
    entryOf("elsewhere", 45, "planIssue", "deferredQuota", { repoPath: "/other" }),
    entryOf("skipped", 45, "planIssue", "skippedIgnoredLabel"),
    entryOf("gone", 46, "planIssue", "droppedPending"),
    entryOf("let go late", 47, "implementEasyIssue", "droppedPending", { revision: "2" }),
    entryOf("taken", 47, "planIssue", "launched", { revision: "2", pipelineId: "R7" }),
    entryOf("let go", 48, "implementEasyIssue", "droppedPending", { revision: "2" }),
    entryOf("taken before", 48, "planIssue", "launched", { revision: "1", pipelineId: "R8" }),
    entryOf("fix", 9, "fixFailingCi", "launched", { kind: "pullRequest", pipelineId: "R5" }),
    entryOf("review lost", 9, "reviewPr", "droppedPending", { kind: "pullRequest" }),
    entryOf("gave up", 10, "fixFailingCi", "skippedOutOfTries"),
    entryOf("gave up before", 10, "fixFailingCi", "skippedOutOfTries"),
    entryOf("same id, other project", 8, "reviewPr", "launched", {
      repoPath: "/other",
      pipelineId: "R4",
    }),
  ];

  assert.deepEqual(ids({ entries }), [
    "ended",
    "started",
    "elsewhere",
    "skipped",
    "gone",
    "taken",
    "let go",
    "taken before",
    "fix",
    "review lost",
    "gave up",
    "same id, other project",
  ]);
  assert.deepEqual(ids(null), []);
});

test("the queue's count is orange once one of its launches waits for the engineer", () => {
  const launch = (number) => ({ repoPath: "/r", kind: "issue", number, rule: "planIssue" });
  const slot = entryOf("slot", 45, "planIssue", "deferredConcurrency");
  const gate = entryOf("gate", 46, "planIssue", "deferredPlanGate");
  const on = { enabled: true, pending: [launch(45)], entries: [slot, gate] };

  assert.equal(autopilotWaitingTone(on), "info");
  assert.equal(autopilotWaitingTone({ ...on, pending: [launch(45), launch(46)] }), "you");
  assert.equal(autopilotWaitingTone({ ...on, paused: true }), "you");
});

test("a queued launch says what it waits for, once", () => {
  const launch = { repoPath: "/r", kind: "issue", number: 45, rule: "planIssue", reason: "P0" };
  const wait = entryOf("now", 45, "planIssue", "deferredConcurrency", {
    detail: "Deferred: a pipeline already runs in this repository",
  });
  const earlier = entryOf("before", 45, "planIssue", "deferredEvaluation");
  const { queued, done } = autopilotRows({ pending: [launch], entries: [wait, earlier] });

  assert.deepEqual(done, []);
  assert.deepEqual(autopilotQueuedSays("on", queued[0]), {
    words: "Waiting for a free slot",
    reason: "a pipeline already runs in this repository",
    tone: "info",
  });
  assert.deepEqual(autopilotQueuedSays("paused", queued[0]), {
    words: "Waiting: paused",
    reason: "P0",
    tone: "you",
  });

  const [unsaid] = autopilotRows({ pending: [launch], entries: [] }).queued;
  assert.deepEqual(autopilotQueuedSays("on", unsaid), {
    words: "Waiting to start",
    reason: "P0",
    tone: "info",
  });
});
