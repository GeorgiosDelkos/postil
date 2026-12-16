import assert from "node:assert/strict";
import test from "node:test";

import {
  availableEmbeddedKeyForStage,
  hasDualPlanModes,
  hasUnpushedStageCommits,
  resolveEmbeddedTarget,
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
  // review_ci embeds PR review pipeline with review tab unless user toggled to "ci".
  const rev = resolveEmbeddedTarget(issue, { id: "review_ci" });
  assert.equal(rev?.key, "pipeline:R20");
  assert.equal(rev?.prViewTab, "review");
  assert.equal(rev?.canToggleNative, true);
  assert.equal(resolveEmbeddedTarget(issue, { id: "review_ci" }, { reviewSubMode: "ci" }), null);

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
  assert.equal(
    resolveEmbeddedTarget(activeIssue, { id: "review_ci" }, { localPipelineIds: localIds })?.key,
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
  assert.equal(
    resolveEmbeddedTarget(threadBackedIssue, { id: "review_ci" }, { localPipelineIds: new Set() })
      ?.key,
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
