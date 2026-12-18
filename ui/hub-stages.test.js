import assert from "node:assert/strict";
import test from "node:test";

import {
  availableEmbeddedKeyForStage,
  hasDualPlanModes,
  hasUnpushedStageCommits,
  itemHasPr,
  markReadyTitle,
  MARK_READY_LABEL,
  prArrivals,
  prNextStep,
  resolveEmbeddedTarget,
  reviewEmbedsBuild,
  reviewRecordOf,
  reviewStageActs,
  reviewSubModeFor,
  summarizeMergeCodeReview,
} from "./hub-stages.js";

test("resolveEmbeddedTarget routes local open-notes, plans, and thread stages cleanly", () => {
  const notesItem = { id: "open-notes", kind: "open-notes", isActiveRepo: true };
  assert.deepEqual(resolveEmbeddedTarget(notesItem, { id: "notes" }), {
    kind: "runs",
    key: "open-notes",
    prViewTab: null,
    canToggleNative: false,
  });

  const planItem = { id: "plan:P1", kind: "plan", plan: { id: "P1" }, isActiveRepo: false };
  assert.deepEqual(resolveEmbeddedTarget(planItem, { id: "draft" }), {
    kind: "plan",
    key: "P1",
    prViewTab: null,
    canToggleNative: false,
  });

  const issueWithPlan = {
    id: "issue:/other::10",
    kind: "issue",
    isActiveRepo: false,
    plan: { id: "P2" },
  };
  assert.deepEqual(resolveEmbeddedTarget(issueWithPlan, { id: "plan" }), {
    kind: "plan",
    key: "P2",
    prViewTab: null,
    canToggleNative: false,
  });

  const threadItem = {
    id: "thread:R12",
    kind: "thread",
    threadId: "R12",
    isActiveRepo: true,
    postFixReview: { stages: [{ id: "R13" }] },
  };
  assert.equal(resolveEmbeddedTarget(threadItem, { id: "run" })?.key, "thread:R12");
  assert.equal(resolveEmbeddedTarget(threadItem, { id: "peer_review" })?.key, "thread:R12:review");
  assert.equal(resolveEmbeddedTarget(threadItem, { id: "apply_or_pr" })?.key, "thread:R12");
});

test("resolveEmbeddedTarget mounts active-repo Issue stages and falls back for other repos", () => {
  const issue = {
    id: "issue:/repo::42",
    kind: "issue",
    isActiveRepo: true,
    hubItem: { kind: "issue", number: 42 },
    linkedPrItem: { kind: "pullRequest", number: 99 },
    pipeline: {
      id: "R10",
      status: "awaitingGate",
      stages: [{ kind: "plan" }, { kind: "planJudge" }, { kind: "implement" }],
      pullRequest: { url: "https://github.com/o/r/pull/99", state: "open" },
    },
    prReviewPipeline: { id: "R20", status: "completed", writablePr: false },
  };

  assert.equal(resolveEmbeddedTarget(issue, { id: "triage" }), null);
  assert.equal(resolveEmbeddedTarget(issue, { id: "plan" })?.key, "pipeline:R10");
  assert.equal(resolveEmbeddedTarget(issue, { id: "implement" })?.key, "pipeline:R10");
  // Already has a linkedPrItem -> open_pr stays native summary card.
  assert.equal(resolveEmbeddedTarget(issue, { id: "open_pr" }), null);
  // review_ci embeds PR review pipeline with review tab unless user toggled to "ci": a review of
  // the pull request is the review, so Review opens on it.
  assert.equal(reviewSubModeFor(issue, { id: "review_ci" }), "embedded");
  assert.equal(reviewEmbedsBuild(issue), false);
  const rev = resolveEmbeddedTarget(issue, { id: "review_ci" });
  assert.equal(rev?.key, "pipeline:R20");
  assert.equal(rev?.prViewTab, "review");
  assert.equal(rev?.canToggleNative, true);
  assert.equal(resolveEmbeddedTarget(issue, { id: "review_ci" }, { reviewSubMode: "ci" }), null);
  // One that does not run here cannot be shown: Review then opens on its own page, not on the
  // build that would be embedded in its place.
  const elsewhere = { localPipelineIds: new Set(["R10"]) };
  assert.equal(reviewEmbedsBuild(issue, elsewhere), true);
  assert.equal(reviewSubModeFor(issue, { id: "review_ci" }, elsewhere), "ci");

  // merge defaults to native checklist, switches to embedded PR controls on demand.
  assert.equal(resolveEmbeddedTarget(issue, { id: "merge" }), null);
  assert.equal(
    resolveEmbeddedTarget(issue, { id: "merge" }, { mergeSubMode: "embedded" })?.key,
    "pipeline:R10",
  );
  assert.equal(availableEmbeddedKeyForStage(issue, { id: "merge" }), "pipeline:R10");

  // Non-active repository never mounts active-repo runsView.
  const remoteIssue = { ...issue, isActiveRepo: false };
  assert.equal(resolveEmbeddedTarget(remoteIssue, { id: "plan" }), null);
  assert.equal(resolveEmbeddedTarget(remoteIssue, { id: "implement" }), null);
  assert.equal(resolveEmbeddedTarget(remoteIssue, { id: "review_ci" }), null);
  assert.equal(availableEmbeddedKeyForStage(remoteIssue, { id: "review_ci" }), null);
});

test("resolveEmbeddedTarget routes PR fix, review_ci, and merge stages cleanly", () => {
  const pr = {
    id: "pr:/repo::7",
    kind: "pr",
    isActiveRepo: true,
    hubItem: { kind: "pullRequest", number: 7 },
    pipeline: { id: "R30", status: "running", writablePr: true },
  };
  assert.equal(resolveEmbeddedTarget(pr, { id: "fix" })?.key, "pipeline:R30");
  const rev = resolveEmbeddedTarget(pr, { id: "review_ci" });
  assert.equal(rev?.key, "pipeline:R30");
  assert.equal(rev?.prViewTab, null);
  assert.equal(
    resolveEmbeddedTarget(pr, { id: "merge" }, { mergeSubMode: "embedded" })?.key,
    "pipeline:R30",
  );
});

test("resolveEmbeddedTarget handles real active-repo PipelineRun (PR on thread) and refuses runsElsewhere/stale pipelines", () => {
  // Real active-repo PipelineRun omits `.pullRequest`; PR metadata lives on `item.thread`.
  const activeIssue = {
    id: "issue:/repo::55",
    kind: "issue",
    isActiveRepo: true,
    hubItem: { kind: "issue", number: 55 },
    linkedPrItem: { kind: "pullRequest", number: 120 },
    pipeline: { id: "R55", status: "completed", stages: [{ kind: "implement" }] },
    thread: {
      id: "R55",
      state: "open",
      tip: "deadbeef",
      pullRequest: {
        url: "https://github.com/o/r/pull/120",
        state: "open",
        isDraft: false,
        lastPushed: "cafebabe",
      },
    },
  };
  const localIds = new Set(["R55"]);
  assert.equal(
    availableEmbeddedKeyForStage(activeIssue, { id: "merge" }, { localPipelineIds: localIds }),
    "pipeline:R55",
  );
  assert.equal(
    resolveEmbeddedTarget(
      activeIssue,
      { id: "merge" },
      { mergeSubMode: "embedded", localPipelineIds: localIds },
    )?.key,
    "pipeline:R55",
  );
  // With only the build to embed, Review opens on its own page: the pull request, not the build
  // again. The build stays one choice away, on the same key the Build stage shows.
  const review = { id: "review_ci" };
  const opens = reviewSubModeFor(activeIssue, review, { localPipelineIds: localIds });
  assert.equal(opens, "ci");
  assert.equal(
    resolveEmbeddedTarget(activeIssue, review, {
      reviewSubMode: opens,
      localPipelineIds: localIds,
    }),
    null,
  );
  const work = resolveEmbeddedTarget(activeIssue, review, {
    reviewSubMode: "embedded",
    localPipelineIds: localIds,
  });
  assert.equal(work?.key, "pipeline:R55");
  assert.equal(work?.embeddedLabel, "Work");
  assert.equal(
    resolveEmbeddedTarget(activeIssue, { id: "implement" }, { localPipelineIds: localIds })?.key,
    "pipeline:R55",
  );
  assert.equal(hasUnpushedStageCommits(activeIssue), true);

  // `runsElsewhere` or missing from local `pipelineGate` refuses embedding.
  const remoteProcIssue = {
    ...activeIssue,
    pipeline: { id: "R99", status: "running", runsElsewhere: true },
  };
  assert.equal(
    resolveEmbeddedTarget(remoteProcIssue, { id: "implement" }, { localPipelineIds: localIds }),
    null,
  );
  assert.equal(
    resolveEmbeddedTarget(activeIssue, { id: "implement" }, { localPipelineIds: new Set() }),
    null,
  );

  // Dual plan modes: issue with both Hard-Lane Plan Gate and attached Draft Plan switches cleanly.
  const dualPlanIssue = {
    id: "issue:/repo::77",
    kind: "issue",
    isActiveRepo: true,
    plan: { id: "P77" },
    pipeline: { id: "R77", status: "awaitingGate", stages: [{ kind: "plan" }] },
  };
  const dualIds = new Set(["R77"]);
  assert.equal(
    hasDualPlanModes(dualPlanIssue, { id: "plan" }, { localPipelineIds: dualIds }),
    true,
  );
  assert.equal(
    resolveEmbeddedTarget(
      dualPlanIssue,
      { id: "plan" },
      { planSubMode: "gate", localPipelineIds: dualIds },
    )?.kind,
    "runs",
  );
  assert.deepEqual(
    resolveEmbeddedTarget(
      dualPlanIssue,
      { id: "plan" },
      { planSubMode: "plan", localPipelineIds: dualIds },
    ),
    { kind: "plan", key: "P77", prViewTab: null, canToggleNative: false },
  );

  // Issue whose linked PR was opened by a standalone thread (no pipeline) still embeds thread.
  const threadBackedIssue = {
    id: "issue:/repo::88",
    kind: "issue",
    isActiveRepo: true,
    linkedPrItem: { kind: "pullRequest", number: 89 },
    thread: { id: "R88", state: "open" },
  };
  const none = { localPipelineIds: new Set() };
  assert.equal(reviewSubModeFor(threadBackedIssue, { id: "review_ci" }, none), "ci");
  assert.equal(
    resolveEmbeddedTarget(
      threadBackedIssue,
      { id: "review_ci" },
      { reviewSubMode: "embedded", ...none },
    )?.key,
    "thread:R88",
  );
  assert.equal(
    availableEmbeddedKeyForStage(
      threadBackedIssue,
      { id: "review_ci" },
      { localPipelineIds: new Set() },
    ),
    "thread:R88",
  );
});

test("hasUnpushedStageCommits pairs tip with the thread that owns pullRequest and ignores discarded threads", () => {
  const mismatchedPrThread = {
    thread: {
      id: "R1",
      state: "open",
      tip: "same-sha",
      pullRequest: { url: "https://github.com/o/r/pull/1", state: "open", lastPushed: "same-sha" },
    },
    prThread: {
      id: "R2",
      state: "open",
      tip: "unrelated-review-sha",
    },
  };
  assert.equal(hasUnpushedStageCommits(mismatchedPrThread), false);

  const discardedPrThread = {
    prThread: {
      id: "R3",
      state: "discarded",
      tip: "new-local-sha",
      pullRequest: { url: "https://github.com/o/r/pull/1", state: "open", lastPushed: "old-sha" },
    },
  };
  assert.equal(hasUnpushedStageCommits(discardedPrThread), false);

  const activePrThread = {
    prThread: {
      id: "R4",
      state: "open",
      tip: "new-local-sha",
      pullRequest: { url: "https://github.com/o/r/pull/1", state: "open", lastPushed: "old-sha" },
    },
  };
  assert.equal(hasUnpushedStageCommits(activePrThread), true);
});

test("summarizeMergeCodeReview requires clean or pushed-fix review before marking green", () => {
  const prHub = { kind: "pullRequest", number: 42, reviewDecision: null, headOid: "sha-2" };
  const prThread = { url: "https://github.com/o/r/pull/42", state: "open", lastPushed: "sha-2" };

  // Post Only with 2 findings (no fix yet) stays attention, never green.
  const postedFindings = summarizeMergeCodeReview(
    {
      submittedPrReview: { verdict: "comment", commentsCount: 2, submittedAt: 100 },
    },
    { prHub, prThread, unpushed: false },
  );
  assert.deepEqual(postedFindings, {
    value: "Review posted · 2 findings",
    tone: "attention",
    icon: "alertCircle",
  });

  // Locally requested changes without a pushed fix stays attention.
  const localRequestChanges = summarizeMergeCodeReview(
    {
      submittedPrReview: { verdict: "requestChanges", commentsCount: 1, submittedAt: 100 },
    },
    { prHub, prThread, unpushed: false },
  );
  assert.deepEqual(localRequestChanges, {
    value: "Changes requested",
    tone: "attention",
    icon: "alertCircle",
  });

  // Clean zero-finding comment review or approve marks done.
  assert.deepEqual(
    summarizeMergeCodeReview(
      { submittedPrReview: { verdict: "comment", commentsCount: 0, submittedAt: 100 } },
      { prHub, prThread, unpushed: false },
    ),
    { value: "Review posted", tone: "done", icon: "check" },
  );

  // Completed & pushed Fix PR after posted review clears findings to done.
  const fixedAndPushed = summarizeMergeCodeReview(
    {
      submittedPrReview: { verdict: "comment", commentsCount: 2, submittedAt: 100 },
      pipeline: { id: "R5", writablePr: true, status: "completed", createdAt: 150 },
      thread: { id: "R5", state: "open", fork: "sha-1", tip: "sha-2", pullRequest: prThread },
    },
    { prHub, prThread, unpushed: false },
  );
  assert.deepEqual(fixedAndPushed, {
    value: "Review posted & fixes pushed",
    tone: "done",
    icon: "check",
  });

  // Running Fix PR still holds attention until completed and pushed.
  const stillFixing = summarizeMergeCodeReview(
    {
      submittedPrReview: { verdict: "comment", commentsCount: 2, submittedAt: 100 },
      pipeline: { id: "R5", writablePr: true, status: "running", createdAt: 150 },
      thread: { id: "R5", state: "open", fork: "sha-1", tip: "sha-1", pullRequest: prThread },
    },
    { prHub, prThread, unpushed: false },
  );
  assert.deepEqual(stillFixing, {
    value: "Review posted · 2 findings",
    tone: "attention",
    icon: "alertCircle",
  });
});

test("the Review stage opens on the checks when they hold something to fix", () => {
  const failed = { id: "review_ci", state: "failed", byChecks: true };
  const pr = { kind: "pullRequest", number: 7, mergeable: "CONFLICTING", headRefName: "topic" };
  assert.equal(reviewSubModeFor({ kind: "issue", linkedPrItem: pr }, failed), "ci");
  assert.equal(reviewSubModeFor({ kind: "pr", hubItem: pr }, failed), "ci");
  const clear = { ...pr, mergeable: "MERGEABLE" };
  assert.equal(reviewSubModeFor({ kind: "pr", hubItem: clear }, failed), "embedded");
  // An issue with nothing of the pull request's to embed opens on its own page either way.
  assert.equal(reviewSubModeFor({ kind: "issue", linkedPrItem: null }, failed), "ci");
  const reviewedApart = { kind: "issue", linkedPrItem: clear, prReviewPipeline: { id: "R2" } };
  assert.equal(reviewSubModeFor(reviewedApart, failed), "embedded");
  assert.equal(reviewSubModeFor({ ...reviewedApart, linkedPrItem: pr }, failed), "ci");
  const run = { ...failed, byChecks: false };
  assert.equal(reviewSubModeFor({ kind: "pr", hubItem: pr }, run), "embedded", "a run failed");
  assert.equal(reviewSubModeFor({ kind: "pr", hubItem: pr }, undefined), "embedded");
});

test("a pull request that opens for an issue is noticed once, and not on first sight", () => {
  const thread = (pullRequest) => ({ id: "R1", state: "open", pullRequest });
  const issue = (extra = {}) => ({ id: "issue:/r::1", kind: "issue", ...extra });
  const open = { url: "https://github.com/o/r/pull/9", state: "open", isDraft: true };
  assert.equal(itemHasPr(issue()), false);
  assert.equal(itemHasPr(issue({ thread: thread(open) })), true);
  assert.equal(itemHasPr(issue({ linkedPrItem: { kind: "pullRequest", number: 9 } })), true);
  assert.equal(itemHasPr({ id: "pr:/r::9", kind: "pr" }), true);

  const had = new Map();
  // Seen with its pull request already: nothing was shown of it without one.
  assert.deepEqual(prArrivals(had, [issue({ thread: thread(open) })]), []);
  had.clear();
  assert.deepEqual(prArrivals(had, [issue({ thread: thread(null) })]), []);
  assert.deepEqual(prArrivals(had, [issue({ thread: thread(null) })]), []);
  assert.deepEqual(prArrivals(had, [issue({ thread: thread(open) })]), ["issue:/r::1"]);
  assert.deepEqual(prArrivals(had, [issue({ thread: thread(open) })]), [], "once");
  // Its thread forgotten to be read again shows no pull request for a moment: no second arrival.
  const reading = () => true;
  assert.deepEqual(prArrivals(had, [issue({ thread: null })], reading), []);
  assert.deepEqual(prArrivals(had, [issue({ thread: thread(open) })], reading), []);
  // An item gone from the Hub is forgotten, and a pull request's own item never arrives.
  assert.deepEqual(prArrivals(had, [{ id: "pr:/r::9", kind: "pr" }]), []);
  assert.equal(had.size, 0);
});

test("a review is on record once one ran to its end, was posted, or was decided on GitHub", () => {
  const pr = { kind: "pullRequest", number: 9, isDraft: true };
  const issue = (extra = {}) => ({ kind: "issue", linkedPrItem: pr, ...extra });
  const ended = (status = "ended") => ({ id: "R2", status, entries: [], review: { reviewer: 1 } });
  assert.equal(reviewRecordOf(null), "none");
  assert.equal(reviewRecordOf(issue()), "none");
  // The work alone, however it ended, is no review of it.
  const built = {
    id: "R1",
    status: "completed",
    stages: [{ kind: "implement", status: "completed" }],
  };
  assert.equal(reviewRecordOf(issue({ pipeline: built })), "none");
  // The settings' reviewers: running, ended, and stopped halfway.
  const chain = (stage, extra = {}) => ({ stages: [stage], findings: [], ...extra });
  assert.equal(reviewRecordOf(issue({ postFixReview: chain(ended("running")) })), "live");
  assert.equal(reviewRecordOf(issue({ postFixReview: chain(ended()) })), "done");
  assert.equal(reviewRecordOf(issue({ postFixReview: chain(ended(), { stopped: true }) })), "none");
  assert.equal(reviewRecordOf(issue({ postFixReview: chain(ended("failed")) })), "none");
  // A lane that reviews its own work has reviewed it.
  const reviewedLane = {
    ...built,
    stages: [...built.stages, { kind: "reviewPropose", status: "completed" }],
  };
  assert.equal(reviewRecordOf(issue({ pipeline: reviewedLane })), "done");
  // A read-only review of the pull request, running and done; its fix is no review.
  const reader = (status) => ({ id: "R3", status, writablePr: false });
  assert.equal(reviewRecordOf(issue({ prReviewPipeline: reader("running") })), "live");
  assert.equal(reviewRecordOf(issue({ prReviewPipeline: reader("completed") })), "done");
  assert.equal(reviewRecordOf(issue({ prReviewPipeline: reader("failed") })), "none");
  const fix = { id: "R4", status: "completed", writablePr: true };
  assert.equal(reviewRecordOf(issue({ prReviewPipeline: fix })), "none");
  assert.equal(reviewRecordOf({ kind: "pr", hubItem: pr, pipeline: reader("completed") }), "done");
  assert.equal(reviewRecordOf({ kind: "pr", hubItem: pr, pipeline: fix }), "none");
  // Posted from here, or decided on GitHub by whoever reviewed it there.
  const posted = { verdict: "comment", commentsCount: 2 };
  assert.equal(reviewRecordOf(issue({ submittedPrReview: posted })), "done");
  const approved = { ...pr, reviewDecision: "APPROVED" };
  assert.equal(reviewRecordOf(issue({ linkedPrItem: approved })), "done");
  assert.equal(reviewRecordOf({ kind: "pr", hubItem: approved }), "done");
  assert.equal(
    reviewRecordOf(issue({ linkedPrItem: { ...pr, reviewDecision: "REVIEW_REQUIRED" } })),
    "none",
  );
});

test("the review leads a draft no review is on record for, and Mark ready only after one", () => {
  const ids = (acts) => acts.map((act) => (act.main ? `${act.id}!` : act.id));
  const draft = { isDraft: true, canMarkReady: true, review: "start" };
  // A fresh draft: Review is the main action, Mark ready stands by it.
  assert.deepEqual(ids(reviewStageActs(draft)), ["ready", "review!"]);
  assert.deepEqual(ids(reviewStageActs({ ...draft, record: "live", review: "open" })), [
    "ready",
    "review!",
  ]);
  // Reviewed: marking it ready is next, and the review can be run again.
  assert.deepEqual(ids(reviewStageActs({ ...draft, record: "done" })), ["review", "ready!"]);
  // Nothing here can review it: Mark ready is offered, and still does not lead.
  assert.deepEqual(ids(reviewStageActs({ ...draft, review: null })), ["ready"]);
  // Ready already: no Mark ready, and the merge leads once the stage is done.
  const ready = { isDraft: false, canMarkReady: true, review: "start" };
  assert.deepEqual(ids(reviewStageActs(ready)), ["review!"]);
  assert.deepEqual(ids(reviewStageActs({ ...ready, record: "done" })), ["review"]);
  assert.deepEqual(ids(reviewStageActs({ ...ready, record: "done", canMerge: true })), [
    "review",
    "merge!",
  ]);
  // A fix the checks wait for leads over all of it.
  assert.deepEqual(ids(reviewStageActs({ ...draft, fixLeads: true })), ["ready", "review", "fix!"]);

  assert.equal(prNextStep({ ahead: true, isDraft: true }), "push");
  assert.equal(prNextStep({ isDraft: true }), "review");
  assert.equal(prNextStep({ isDraft: true, reviewed: true }), "ready");
  assert.equal(prNextStep({ isDraft: false }), "merge");
});

test("Mark ready says that it starts CI and reviews nothing", () => {
  assert.equal(MARK_READY_LABEL, "Mark ready (starts CI)");
  for (const reviewed of [true, false]) {
    const title = markReadyTitle(reviewed);
    assert.match(title, /Promotes the draft on GitHub, which starts its CI/);
    assert.match(title, /does not review/);
    assert.equal(/click twice/.test(title), !reviewed);
  }
});
