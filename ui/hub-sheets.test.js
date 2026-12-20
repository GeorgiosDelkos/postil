import test from "node:test";
import assert from "node:assert/strict";

import {
  AUTOPILOT_OFF_SAYS,
  autopilotIdle,
  autopilotOutcome,
  autopilotReasonIsMarkdown,
  autopilotRule,
  eventIsAlert,
} from "./hub-sheets.js";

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
    deferredUnknownUser: "Waiting for your GitHub sign-in",
    deferredEvaluation: "Waiting for its evaluation",
    deferredCiFix: "Waiting for the fix of its checks",
    deferredChecks: "Waiting for its checks",
    skippedDuplicate: "Skipped: already covered",
    skippedActivePipeline: "Skipped: already under way",
    skippedIgnoredLabel: "Skipped: label",
    skippedNotMyPr: "Skipped: not your pull request",
    skippedNotMyIssue: "Skipped: not your issue",
    skippedForkPr: "Skipped: from a fork",
    skippedNeedsDecision: "Skipped: needs your decision",
    skippedConflictingPr: "Skipped: has conflicts",
    droppedPending: "No longer needed",
    openedPullRequest: "Opened a draft pull request",
    pushedFix: "Pushed the fix",
    skippedPullRequest: "Left for you to finish",
    failed: "Failed",
  };
  for (const [outcome, words] of Object.entries(said)) {
    assert.equal(autopilotOutcome(outcome).words, words);
  }
  assert.equal(autopilotOutcome("launched").tone, "work");
  assert.equal(autopilotOutcome("deferredConcurrency").tone, "you");
  assert.equal(autopilotOutcome("skippedIgnoredLabel").tone, "rest");
  assert.equal(autopilotOutcome("pushedFix").tone, "work");
  assert.equal(autopilotOutcome("skippedPullRequest").tone, "you");
  assert.equal(autopilotOutcome("failed").tone, "fail");
});

test("an outcome a newer server sends is said by its name, in words", () => {
  assert.deepEqual(autopilotOutcome("skippedArchivedRepo"), {
    words: "Skipped archived repo",
    tone: "rest",
  });
  assert.deepEqual(autopilotOutcome("deferredRateLimit"), {
    words: "Deferred rate limit",
    tone: "you",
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

test("an agent that waits for the engineer, or was stopped for want of an answer, is an alert", () => {
  for (const eventKind of ["agentWaits", "agentStopped", "prCiFailed"]) {
    assert.equal(eventIsAlert({ eventKind, priority: "P2" }), true, eventKind);
  }
  assert.equal(eventIsAlert({ eventKind: "prUpdated", priority: "P2" }), false);
  assert.equal(eventIsAlert({ eventKind: "prUpdated", priority: "P0" }), true);
});

test("Turn off says Autopilot then takes no further step of a pipeline it launched", () => {
  assert.match(AUTOPILOT_OFF_SAYS, /no further step/);
  assert.match(AUTOPILOT_OFF_SAYS, /left for you/);
});
