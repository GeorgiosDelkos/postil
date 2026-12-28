import assert from "node:assert/strict";
import test from "node:test";

import { buildItemTimeline, defaultStageForTimeline, inspectedStage } from "./timeline-model.js";
import { formatElapsed } from "./timeline-parts.js";
import { issueStageOfPipeline } from "./pipeline-rules.js";
import {
  prNextStep,
  reviewComesFirst,
  reviewStanding,
  summarizePostFixReview,
} from "./review-standing.js";

function issueItem(overrides = {}) {
  return {
    id: "issue:/repo::42",
    kind: "issue",
    repoPath: "/repo",
    repoName: "postil",
    number: 42,
    title: "Fix PR description builder",
    hubItem: {
      repoPath: "/repo",
      repoName: "postil",
      kind: "issue",
      number: 42,
      title: "Fix PR description builder",
      priority: "P1",
      priorityScore: 82,
      priorityReason: "High impact",
      recommendedLane: "middle",
      aiEvaluation: {
        relevance: "relevant",
        summary: "PR descriptions omit changes and verification.",
      },
    },
    linkedPrItem: null,
    pipeline: null,
    prReviewPipeline: null,
    thread: null,
    plan: null,
    liveRun: null,
    postFixReview: null,
    ...overrides,
  };
}

test("issue timeline tracks real camelCase AI eval, Plan Gate, permissions, Open PR, CI, and Merge", () => {
  // 1. Fresh issue with real wire names (`aiEvaluating`, `aiEvalError`, `possiblyFixed`).
  const evaluating = buildItemTimeline(
    issueItem({
      hubItem: {
        kind: "issue",
        number: 42,
        priority: "P2",
        aiEvaluating: true,
        updatedAt: 1_700_000_000,
      },
    }),
    { nowMs: 1_700_000_120_000 },
  );
  assert.equal(evaluating.defaultStageId, "triage");
  assert.equal(evaluating.stages[0].state, "active");
  assert.equal(evaluating.stages[0].subline, "Updated 2m ago");
  assert.equal(evaluating.stages[0].headline, "Evaluating issue against codebase…");

  const possiblyFixed = buildItemTimeline(
    issueItem({
      hubItem: {
        kind: "issue",
        number: 42,
        priority: "P2",
        priorityScore: 40,
        recommendedLane: "easy",
        aiEvaluation: { relevance: "possiblyFixed", summary: "Fixed in commit abc123." },
      },
    }),
  );
  assert.equal(possiblyFixed.defaultStageId, "triage");
  assert.equal(possiblyFixed.stages[0].state, "attention");
  assert.equal(possiblyFixed.stages[0].headline, "May already be fixed in codebase");

  const evalFailed = buildItemTimeline(
    issueItem({
      hubItem: {
        kind: "issue",
        number: 42,
        priority: "P2",
        aiEvalError: "evaluation timed out after 90s",
      },
    }),
  );
  assert.equal(evalFailed.stages[0].state, "attention");
  assert.match(evalFailed.stages[0].preview, /90s/);

  // 2. Hard-lane Plan Gate & stopped during PlanJudge (PipelineRun::stop sets stage status=failed).
  const gated = buildItemTimeline(
    issueItem({
      pipeline: {
        id: "R1",
        lane: "hard",
        kind: "issue",
        number: 42,
        status: "awaitingGate",
        currentStage: 1,
        stages: [
          { kind: "plan", label: "Architect", status: "completed" },
          { kind: "planJudge", label: "Plan Judge", status: "completed" },
          { kind: "implement", label: "Implementer", status: "pending" },
        ],
        plan: {
          summary: "Add structured PR builder",
          steps: [{ path: "src/run/pull.rs", change: "format" }],
        },
        planJudge: { verdict: "approve", proposals: [{ id: "P1", title: "Add tests" }] },
      },
    }),
  );
  assert.equal(gated.defaultStageId, "plan");
  assert.equal(gated.stages[1].headline, "Plan Gate waiting for your approval");
  assert.match(gated.stages[1].subline, /^1 judge proposal ready to review$/);

  const stoppedInPlanJudge = buildItemTimeline(
    issueItem({
      pipeline: {
        id: "R1",
        lane: "hard",
        kind: "issue",
        number: 42,
        status: "stopped",
        currentStage: 1,
        stages: [
          { kind: "plan", label: "Architect", status: "completed" },
          { kind: "planJudge", label: "Plan Judge", status: "failed" },
          { kind: "implement", label: "Implementer", status: "pending" },
        ],
        plan: { summary: "Draft plan", steps: [] },
      },
    }),
  );
  assert.equal(stoppedInPlanJudge.stages[1].state, "attention");
  assert.equal(stoppedInPlanJudge.stages[1].headline, "Planning stopped");
  assert.equal(stoppedInPlanJudge.stages[2].state, "upcoming");

  // 3. Live Implement with permission request surfaces attention immediately.
  const nowMs = 1_700_000_125_000;
  const livePerm = buildItemTimeline(
    issueItem({
      pipeline: {
        id: "R2",
        lane: "easy",
        kind: "issue",
        number: 42,
        status: "running",
        currentStage: 0,
        stages: [
          {
            kind: "implement",
            label: "Implementer",
            agent: "Claude",
            model: "opus",
            status: "running",
          },
        ],
      },
      liveRun: {
        id: "R2",
        agent: "Claude",
        model: "opus",
        status: "waiting",
        startedAt: 1_700_000_000,
        entries: [
          {
            kind: "permission",
            request: 0,
            toolCall: "c1",
            title: "cargo test --locked",
            options: [{ id: "allow", name: "Allow", kind: "allow_once" }],
          },
        ],
      },
    }),
    { nowMs },
  );
  assert.equal(livePerm.defaultStageId, "implement");
  assert.equal(livePerm.stages[2].state, "attention");
  assert.match(livePerm.stages[2].headline, /cargo test --locked/);
  assert.match(livePerm.stages[2].subline, /Claude · opus · 2m 5s/);

  // 4. Pre-PR live peer review is reachable (does NOT get hijacked as Implement follow-up).
  const prePrReview = buildItemTimeline(
    issueItem({
      pipeline: {
        id: "R2",
        lane: "easy",
        kind: "issue",
        number: 42,
        status: "completed",
        currentStage: 0,
        stages: [{ kind: "implement", label: "Implementer", status: "completed" }],
      },
      thread: { id: "R2", branch: "postil/r2-fix", state: "open", tip: "abc", fork: "000" },
      liveRun: { id: "R3", status: "running", review: { of: "R2", reviewer: 1, reviewers: 1 } },
      postFixReview: { live: true, stages: [{ id: "R3", status: "running" }] },
    }),
  );
  assert.equal(prePrReview.stages[2].state, "done");
  assert.equal(prePrReview.stages[3].state, "active");
  assert.equal(prePrReview.defaultStageId, "open_pr");

  // 5. Ready non-draft PR with passing CI -> auto-focuses Merge stage.
  const readyMerge = buildItemTimeline(
    issueItem({
      pipeline: {
        id: "R2",
        lane: "easy",
        kind: "issue",
        number: 42,
        status: "completed",
        currentStage: 0,
        stages: [{ kind: "implement", label: "Implementer", status: "completed" }],
      },
      thread: {
        id: "R2",
        branch: "postil/r2-fix",
        state: "open",
        tip: "abc",
        pullRequest: {
          url: "https://github.com/o/r/pull/166",
          state: "open",
          isDraft: false,
          lastPushed: "abc",
        },
      },
      linkedPrItem: {
        kind: "pullRequest",
        number: 166,
        isDraft: false,
        mergeable: "MERGEABLE",
        reviewDecision: "APPROVED",
        checksState: "passing",
        checks: [{ name: "macos / test", status: "COMPLETED", conclusion: "SUCCESS" }],
      },
    }),
  );
  assert.equal(readyMerge.stages.find((s) => s.id === "review_ci").state, "done");
  assert.equal(readyMerge.defaultStageId, "merge");
  assert.equal(readyMerge.stages.at(-1).state, "attention");
});

test("handles non-active HubPipelineSummary, writable Fix PR permissions, and CI action-required", () => {
  // Compact HubPipelineSummary (omits `kind`, `stage.kind`, `plan`) on a non-active repo PR review.
  const nonActivePr = buildItemTimeline({
    id: "pr:/other::88",
    kind: "pr",
    repoPath: "/other",
    number: 88,
    title: "External repo PR",
    hubItem: { kind: "pullRequest", number: 88, isDraft: false, checks: [] },
    pipeline: {
      id: "R4",
      lane: "middle",
      status: "completed",
      currentStage: 1,
      stages: [
        { label: "Primary Reviewer", agent: "Claude", status: "completed", runId: "R4" },
        { label: "Synthesis Judge", agent: "Grok", status: "completed", runId: "R5" },
      ],
      prReviewSubmitted: false,
      writablePr: false,
    },
  });
  assert.equal(nonActivePr.defaultStageId, "review_ci");
  assert.equal(nonActivePr.stages[1].state, "attention");
  assert.equal(nonActivePr.stages[1].next, "submit");

  // Non-active Hard-lane planning, read from the Hub summary's stage kinds.
  const nonActiveHardPlan = buildItemTimeline(
    issueItem({
      pipeline: {
        id: "R7",
        lane: "hard",
        status: "running",
        currentStage: 0,
        stages: [
          { kind: "plan", label: "Architect / Planner", agent: "Claude", status: "running" },
          { kind: "planJudge", label: "Plan Judge & Proposals", agent: "Grok", status: "pending" },
        ],
      },
    }),
  );
  assert.equal(nonActiveHardPlan.stages[1].state, "active");
  assert.equal(nonActiveHardPlan.stages[2].state, "upcoming");

  // Writable Fix PR with open permission surfaces `attention` on Fix PR stage (not swallowed!).
  const writablePerm = buildItemTimeline({
    id: "pr:/repo::165",
    kind: "pr",
    repoPath: "/repo",
    number: 165,
    title: "Stabilize E2E",
    hubItem: { kind: "pullRequest", number: 165, isDraft: false, checks: [] },
    pipeline: {
      id: "R14",
      kind: "pullRequest",
      writablePr: true,
      lane: "middle",
      status: "running",
      currentStage: 0,
      stages: [{ kind: "implement", label: "Fixer", status: "running" }],
    },
    liveRun: {
      id: "R14",
      status: "waiting",
      needsAttention: true,
    },
  });
  assert.equal(writablePerm.stages[1].title, "Fix PR");
  assert.equal(writablePerm.stages[1].state, "attention");
  assert.equal(writablePerm.defaultStageId, "fix");

  // PR with `ACTION_REQUIRED` CI check does not fall through to ready-to-merge.
  const actionCi = buildItemTimeline({
    id: "pr:/repo::166",
    kind: "pr",
    repoPath: "/repo",
    number: 166,
    title: "Deploy PR",
    hubItem: {
      kind: "pullRequest",
      number: 166,
      isDraft: false,
      checks: [{ name: "deploy-approval", status: "COMPLETED", conclusion: "ACTION_REQUIRED" }],
    },
  });
  assert.equal(actionCi.defaultStageId, "review_ci");
  assert.equal(actionCi.stages[1].state, "attention");
  assert.match(actionCi.stages[1].headline, /requires action/);
});

test("an issue whose plan's split stopped halfway opens on its plan, until work began", () => {
  const plan = {
    id: "P2",
    status: "published",
    document: { summary: "Greet", approach: "By name", steps: [] },
    publishedIssues: [{ number: 42, role: "parent" }],
    subIssues: [{ id: "S1", title: "One", included: true }],
  };
  const issue = { id: "issue:/r#42", kind: "issue", number: 42, repoPath: "/r", plan };
  const halfway = buildItemTimeline(issue);
  const stage = halfway.stages.find((each) => each.id === "plan");
  assert.equal(stage.state, "attention");
  assert.equal(stage.headline, "1 issue still to publish");
  assert.equal(halfway.defaultStageId, "plan");

  const planOf = (item) => buildItemTimeline(item).stages.find((each) => each.id === "plan");
  const linkedPr = { number: 50, url: "https://github.com/o/r/pull/50" };
  assert.equal(planOf({ ...issue, hubItem: { linkedPr } }).state, "done", "a pull request");
  const pipeline = { id: "R9", lane: "easy", status: "running", currentStage: 0, stages: [] };
  assert.notEqual(planOf({ ...issue, pipeline }).state, "attention", "a lane at work");
  assert.equal(planOf({ ...issue, number: 44 }).state, "done", "a sub-issue of a closed parent");

  plan.subIssues[0].issueNumber = 43;
  const whole = buildItemTimeline(issue).stages.find((each) => each.id === "plan");
  assert.equal(whole.state, "done");
});

test("draft plan uses plan.live.activity, handles empty publishedIssues, and local threads handle stopped reviews", () => {
  const activePublishedPlan = buildItemTimeline({
    id: "plan:P1",
    kind: "plan",
    repoPath: "/repo",
    plan: {
      id: "P1",
      status: "published",
      activeRunId: "R20",
      activeRole: "planner",
      live: { runId: "R20", role: "planner", activity: "Reading ui/app.js" },
      publishedIssues: [],
      document: {
        summary: "Unify Hub",
        approach: "3 cols",
        steps: [{ path: "ui/app.js", change: "unify" }],
      },
    },
  });
  assert.equal(activePublishedPlan.defaultStageId, "plan");
  assert.equal(activePublishedPlan.stages[0].subline, "Reading ui/app.js");
  assert.equal(activePublishedPlan.stages[1].headline, "Published to GitHub");

  const stoppedReviewThread = buildItemTimeline({
    id: "thread:R5",
    kind: "thread",
    threadId: "R5",
    thread: { id: "R5", state: "open", mode: "work", branch: "postil/r5", fork: "aaa", tip: "bbb" },
    latestRun: { id: "R5", status: "ended", endReason: "end_turn", readOnly: false },
    postFixReview: {
      stopped: true,
      findings: [],
      stages: [{ id: "R6", status: "ended", endReason: "cancelled" }],
    },
  });
  assert.equal(stoppedReviewThread.stages[1].state, "attention");
  assert.equal(stoppedReviewThread.stages[1].headline, "Peer review stopped");
  assert.equal(stoppedReviewThread.defaultStageId, "peer_review");

  // A reviewer at work is the Review stage's alone: the run it reviews stays done, and there is
  // nothing to apply until the review ends.
  const reviewing = (status) => {
    const reviewer = { id: "R6", status, review: { of: "R5" } };
    return buildItemTimeline({
      id: "thread:R5",
      kind: "thread",
      threadId: "R5",
      thread: { id: "R5", state: "open", mode: "work", fork: "aaa", tip: "bbb" },
      liveRun: reviewer,
      latestRun: { id: "R5", status: "ended", endReason: "end_turn", readOnly: false },
      postFixReview: { findings: [], stages: [reviewer] },
    });
  };
  const atWork = reviewing("running");
  assert.deepEqual(
    atWork.stages.map((stage) => stage.state),
    ["done", "active", "upcoming"],
  );
  assert.equal(atWork.defaultStageId, "peer_review");
  const asks = reviewing("waiting");
  assert.deepEqual(
    asks.stages.map((stage) => stage.state),
    ["done", "attention", "upcoming"],
  );
  assert.equal(asks.stages[1].headline, "Waiting for your response");

  // Zero-edit standalone thread (`tip === fork`) does not show false Apply/Open PR attention.
  const noEditsThread = buildItemTimeline({
    id: "thread:R8",
    kind: "thread",
    threadId: "R8",
    thread: { id: "R8", state: "open", mode: "work", fork: "aaa", tip: "aaa" },
    latestRun: { id: "R8", status: "ended", endReason: "end_turn", readOnly: false },
  });
  assert.equal(noEditsThread.stages[2].state, "upcoming");
  assert.match(noEditsThread.stages[2].headline, /No committed changes/);

  // A run stopped is not one that finished, read whole or from the run list alone.
  for (const ended of [
    { endReason: "cancelled" },
    { entries: [{ kind: "ended", reason: "cancelled" }] },
  ]) {
    const stopped = buildItemTimeline({
      id: "thread:R8",
      kind: "thread",
      threadId: "R8",
      thread: { id: "R8", state: "open", mode: "work", fork: "aaa", tip: "bbb" },
      latestRun: { id: "R8", status: "ended", readOnly: false, ...ended },
    });
    assert.equal(stopped.stages[0].state, "attention");
    assert.equal(stopped.stages[0].headline, "Run stopped");
    const opened = buildItemTimeline({
      id: "thread:R8",
      kind: "thread",
      threadId: "R8",
      thread: { id: "R8", state: "open", mode: "work", pullRequest: { state: "open" } },
      latestRun: { id: "R8", status: "ended", readOnly: false, ...ended },
    });
    assert.equal(opened.stages[0].state, "done", "its pull request is what is next");
  }
});

test("defaultStageForTimeline advances to the next upcoming stage, and elapsed times read short", () => {
  const afterDone = defaultStageForTimeline([
    { id: "triage", state: "done" },
    { id: "plan", state: "done" },
    { id: "implement", state: "upcoming" },
  ]);
  assert.equal(afterDone, "implement");

  const tl = buildItemTimeline(issueItem({ pipeline: null }));
  assert.equal(inspectedStage(tl, "merge").id, "merge");
  assert.equal(inspectedStage(tl, "nonexistent").id, "triage");
  assert.equal(inspectedStage(tl).id, "triage");
  assert.equal(inspectedStage(null), null);

  assert.equal(formatElapsed(100, 145_000), "45s");
  assert.equal(formatElapsed(100, 290_000), "3m 10s");
  assert.equal(formatElapsed(100, 3_820_000), "1h 02m");

  // Unreviewed, unchecked non-draft PR stays on Review & CI instead of jumping to Merge.
  const unreviewedPr = buildItemTimeline({
    id: "pr:/repo::7",
    kind: "pr",
    repoPath: "/repo",
    number: 7,
    title: "Fresh non-draft PR",
    hubItem: { kind: "pullRequest", number: 7, isDraft: false, checks: [], reviewDecision: null },
  });
  assert.equal(unreviewedPr.defaultStageId, "review_ci");
  assert.equal(unreviewedPr.stages.find((s) => s.id === "review_ci").state, "attention");
  assert.equal(unreviewedPr.stages.find((s) => s.id === "merge").state, "upcoming");

  // After Post Review & Fix completes and pushes, Review & CI is done and Merge is the final step,
  // even if GitHub still reports CHANGES_REQUESTED from our posted requestChanges review.
  const fixedAfterPost = buildItemTimeline({
    id: "pr:/repo::7",
    kind: "pr",
    repoPath: "/repo",
    number: 7,
    title: "Fix after review",
    hubItem: {
      kind: "pullRequest",
      number: 7,
      isDraft: false,
      checks: [],
      reviewDecision: "CHANGES_REQUESTED",
    },
    pipeline: {
      id: "R22",
      kind: "pullRequest",
      writablePr: true,
      lane: "easy",
      status: "completed",
      currentStage: 0,
      stages: [{ kind: "implement", label: "Fixer", status: "completed" }],
      createdAt: 200,
    },
    prReviewPipeline: {
      id: "R21",
      kind: "pullRequest",
      writablePr: false,
      status: "completed",
      prReviewSubmitted: { verdict: "requestChanges", commentsCount: 1, submittedAt: 150 },
      createdAt: 100,
    },
    thread: {
      state: "open",
      fork: "aaa",
      tip: "bbb",
      pullRequest: {
        url: "https://github.com/o/r/pull/7",
        state: "open",
        isDraft: false,
        lastPushed: "bbb",
      },
    },
  });
  assert.equal(fixedAfterPost.stages.find((s) => s.id === "fix").state, "done");
  assert.equal(fixedAfterPost.stages.find((s) => s.id === "review_ci").state, "done");
  assert.equal(fixedAfterPost.stages.find((s) => s.id === "merge").state, "attention");
  assert.equal(fixedAfterPost.defaultStageId, "merge");

  // Post Only with findings on own PR (downgraded to comment with commentsCount > 0) does NOT
  // falsely mark Review & CI approved or advance to Merge.
  const postOnlyFindings = buildItemTimeline({
    id: "pr:/repo::8",
    kind: "pr",
    repoPath: "/repo",
    number: 8,
    title: "Own PR with findings",
    hubItem: { kind: "pullRequest", number: 8, isDraft: false, checks: [], reviewDecision: null },
    pipeline: {
      id: "R23",
      kind: "pullRequest",
      writablePr: false,
      status: "completed",
      prReviewSubmitted: { verdict: "comment", commentsCount: 2, submittedAt: 150 },
      createdAt: 100,
    },
  });
  assert.equal(postOnlyFindings.stages.find((s) => s.id === "review_ci").state, "attention");
  assert.equal(postOnlyFindings.stages.find((s) => s.id === "merge").state, "upcoming");
  assert.equal(postOnlyFindings.defaultStageId, "review_ci");

  // Failed writable Fix PR keeps Review & CI upcoming instead of jumping to Merge.
  const failedFix = buildItemTimeline({
    id: "pr:/repo::9",
    kind: "pr",
    repoPath: "/repo",
    number: 9,
    title: "Failed fix",
    hubItem: { kind: "pullRequest", number: 9, isDraft: false, checks: [], reviewDecision: null },
    pipeline: {
      id: "R25",
      kind: "pullRequest",
      writablePr: true,
      status: "failed",
      currentStage: 0,
      stages: [{ kind: "implement", label: "Fixer", status: "failed", error: "test failed" }],
      createdAt: 200,
    },
    prReviewPipeline: {
      id: "R24",
      kind: "pullRequest",
      writablePr: false,
      status: "completed",
      prReviewSubmitted: { verdict: "comment", commentsCount: 1, submittedAt: 150 },
      createdAt: 100,
    },
  });
  assert.equal(failedFix.stages.find((s) => s.id === "fix").state, "failed");
  assert.equal(failedFix.stages.find((s) => s.id === "review_ci").state, "upcoming");
  assert.equal(failedFix.stages.find((s) => s.id === "merge").state, "upcoming");

  // An older fix (createdAt < submittedAt) or one with zero commits does not satisfy a newer
  // review.
  const staleFix = buildItemTimeline({
    id: "pr:/repo::10",
    kind: "pr",
    repoPath: "/repo",
    number: 10,
    title: "Stale fix",
    hubItem: { kind: "pullRequest", number: 10, isDraft: false, checks: [], reviewDecision: null },
    pipeline: {
      id: "R27",
      kind: "pullRequest",
      writablePr: true,
      status: "completed",
      createdAt: 100,
    },
    prReviewPipeline: {
      id: "R26",
      kind: "pullRequest",
      writablePr: false,
      status: "completed",
      prReviewSubmitted: { verdict: "comment", commentsCount: 1, submittedAt: 200 },
      createdAt: 150,
    },
    thread: {
      state: "open",
      fork: "aaa",
      tip: "bbb",
      pullRequest: {
        url: "https://github.com/o/r/pull/10",
        state: "open",
        isDraft: false,
        lastPushed: "bbb",
      },
    },
  });
  assert.equal(staleFix.stages.find((s) => s.id === "review_ci").state, "attention");
  assert.equal(staleFix.stages.find((s) => s.id === "merge").state, "upcoming");

  // Issue with linked PR running writable Fix PR shows "Fixing PR · Implementer…" and
  // "Review: 2 findings" (never stale "Applying PR follow-up fixes…" or "Review: Not reviewed").
  const issueFixingPr = buildItemTimeline(
    issueItem({
      linkedPrItem: {
        kind: "pullRequest",
        number: 165,
        isDraft: true,
        checks: [],
        reviewDecision: null,
      },
      pipeline: { id: "R10", kind: "issue", number: 160, lane: "easy", status: "completed" },
      prReviewPipeline: {
        id: "R15",
        kind: "pullRequest",
        number: 165,
        writablePr: true,
        lane: "easy",
        status: "running",
        currentStage: 0,
        stages: [
          {
            kind: "implement",
            label: "Implementer",
            agent: "Antigravity",
            status: "running",
            runId: "R15",
          },
        ],
      },
      submittedPrReview: { verdict: "comment", commentsCount: 2, submittedAt: 100 },
      liveRun: { id: "R15", agent: "Antigravity", status: "running", startedAt: 100, entries: [] },
    }),
    129_000,
  );
  const reviewStage = issueFixingPr.stages.find((s) => s.id === "review_ci");
  assert.equal(reviewStage.state, "active");
  assert.equal(reviewStage.headline, "Fixing PR · Implementer…");
  assert.deepEqual(
    [reviewStage.review.state, reviewStage.review.findings],
    ["open", 2],
    "what the posted review found is still open",
  );
});

test("a pull request Postil just changed waits for its checks, whatever the Hub holds", () => {
  const stage = (conclusion, settling, mergeable = "MERGEABLE") =>
    buildItemTimeline({
      id: "pr:/repo::7",
      kind: "pr",
      repoPath: "/repo",
      number: 7,
      title: "A fix",
      hubItem: {
        kind: "pullRequest",
        number: 7,
        isDraft: false,
        checks: [{ name: "unit", status: "COMPLETED", conclusion }],
        mergeable,
        settling,
      },
    }).stages.find((s) => s.id === "review_ci");
  assert.deepEqual(
    [stage("SUCCESS", false).state, stage("SUCCESS", false).next],
    ["attention", "review"],
  );
  for (const before of ["SUCCESS", "FAILURE", "ACTION_REQUIRED"]) {
    for (const mergeable of ["MERGEABLE", "CONFLICTING"]) {
      const { state, headline } = stage(before, true, mergeable);
      assert.deepEqual([state, headline], ["active", "Waiting for its CI checks"]);
    }
  }
});

test("a draft waits for its review, and for Mark ready only once one is on record", () => {
  const draft = { kind: "pullRequest", number: 7, isDraft: true, checks: [], reviewDecision: null };
  const item = (extra = {}) => ({
    id: "pr:/repo::7",
    kind: "pr",
    repoPath: "/repo",
    number: 7,
    title: "A draft",
    hubItem: draft,
    ...extra,
  });
  const review = (given) => buildItemTimeline(given).stages.find((s) => s.id === "review_ci");

  const fresh = review(item());
  assert.equal(fresh.state, "attention");
  assert.equal(fresh.headline, "Draft PR open · review before triggering CI");
  assert.match(fresh.subline, /starts CI; it does not review/);

  // Reviewed on GitHub, or by a read-only review here that was posted clean: Mark ready is next,
  // and says what it starts.
  for (const reviewed of [
    item({ hubItem: { ...draft, reviewDecision: "APPROVED" } }),
    item({
      pipeline: {
        id: "R1",
        kind: "pullRequest",
        status: "completed",
        writablePr: false,
        prReviewSubmitted: { verdict: "comment", commentsCount: 0, submittedAt: 1 },
      },
    }),
  ]) {
    const stage = review(reviewed);
    assert.equal(stage.state, "attention");
    assert.equal(stage.headline, "Draft PR reviewed · mark ready to start CI");
    assert.equal(stage.next, "ready");
    assert.equal(stage.review.state, "done");
  }

  assert.equal(fresh.next, "review");
  assert.equal(fresh.prState, "open");

  // CI ran on the draft, as most repositories run it on drafts: marking it ready starts none,
  // and nothing says it does, failed, running or passed.
  for (const conclusion of ["SUCCESS", "FAILURE", null]) {
    const check = {
      name: "unittest",
      status: conclusion ? "COMPLETED" : "IN_PROGRESS",
      conclusion,
    };
    const ran = { ...draft, checks: [check] };
    const stages = [
      review(item({ hubItem: ran })),
      review(item({ hubItem: { ...ran, reviewDecision: "APPROVED" } })),
    ];
    for (const stage of stages) {
      const words = [stage.headline, stage.subline].join(" | ");
      assert.doesNotMatch(words, /start(s)? CI|CI starts|triggering CI/, words);
    }
  }

  const ran = {
    ...draft,
    checks: [{ name: "unittest", status: "COMPLETED", conclusion: "SUCCESS" }],
  };
  const ranFresh = review(item({ hubItem: ran }));
  assert.equal(ranFresh.headline, "Draft PR open · review it before marking it ready");
  assert.equal(ranFresh.subline, "Marking it ready does not review");
  const ranReviewed = review(item({ hubItem: { ...ran, reviewDecision: "APPROVED" } }));
  assert.equal(ranReviewed.headline, "Draft PR reviewed · its checks ran · mark it ready");
  assert.equal(ranReviewed.next, "ready");

  // Skipped checks did not run (Postil's own workflows skip drafts): CI still starts on ready.
  const skipped = { name: "test", status: "COMPLETED", conclusion: "SKIPPED" };
  const skippedReviewed = review(
    item({ hubItem: { ...draft, checks: [skipped], reviewDecision: "APPROVED" } }),
  );
  assert.equal(skippedReviewed.headline, "Draft PR reviewed · mark ready to start CI");
  const skippedFresh = review(item({ hubItem: { ...draft, checks: [skipped] } }));
  assert.equal(skippedFresh.subline, "Marking it ready starts CI; it does not review");
  const mixed = { ...ran, checks: [skipped, ...ran.checks], reviewDecision: "APPROVED" };
  assert.equal(
    review(item({ hubItem: mixed })).headline,
    "Draft PR reviewed · its checks ran · mark it ready",
  );

  assert.equal(reviewStanding().state, "none");
  assert.equal(reviewStanding({ postFix: summarizePostFixReview(null) }).state, "none");
  assert.equal(summarizePostFixReview(null).done, false);
});

test("the engineer's own review of a pull request counts for the commit it is of", () => {
  const checks = [{ name: "unit", status: "COMPLETED", conclusion: "SUCCESS" }];
  const says = (own, more = {}, reader = null) => {
    const ownReview = { headOid: "a", at: 100, ...own };
    const pull = { kind: "pullRequest", number: 7, isDraft: false, headOid: "a", checks };
    const linkedPrItem = { ...pull, ownReview, ...more };
    const { stages } = buildItemTimeline(issueItem({ linkedPrItem, prReviewPipeline: reader }));
    const stage = stages.find((each) => each.id === "review_ci");

    return [stage.next, stage.state];
  };
  const approve = { verdict: "approve" };
  assert.deepEqual(says(approve), ["merge", "done"]);
  assert.deepEqual(says(approve, { headOid: "b" }), ["review", "attention"]);
  assert.deepEqual(says({ verdict: "requestChanges" }), ["fix", "attention"]);
  // Posted with a review's findings, it is those that are to be fixed.
  const withFindings = reviewStanding({
    prItem: { headOid: "a", ownReview: { headOid: "a", at: 100, verdict: "requestChanges" } },
    submitted: { verdict: "requestChanges", submittedAt: 100 },
    posted: { postedUnfixedFindingsCount: 3 },
  });
  assert.deepEqual([withFindings.source, withFindings.findings], ["posted", 3]);
  // Another's request for changes stands beside an approval.
  assert.deepEqual(says(approve, { reviewDecision: "CHANGES_REQUESTED" }), ["fix", "attention"]);

  // An agent's findings the engineer had before them when they approved are settled; later ones
  // are not.
  const reader = (createdAt, endedAt = createdAt) => ({
    id: "R3",
    kind: "pullRequest",
    status: "completed",
    stages: [{ kind: "review", status: "completed", endedAt }],
    findings: [{ id: "F1", text: "Leaks" }],
    headOid: "a",
    createdAt,
  });
  assert.deepEqual(says(approve, {}, reader(50)), ["merge", "done"]);
  assert.deepEqual(says(approve, {}, reader(150)), ["submit", "attention"]);
  assert.deepEqual(says(approve, {}, reader(50, 150)), ["submit", "attention"]);

  // Asked for after a fix was pushed, or an approval on GitHub, the changes still come first.
  const asked = { state: "open", source: "you", findings: 0, why: "changes" };
  const approved = { reviewDecision: "APPROVED" };
  assert.equal(reviewComesFirst(approved, { standing: asked, fixed: true }), true);
  assert.equal(reviewComesFirst(approved, { standing: null }), false);
});

test("a pull request GitHub holds is not said to be ready to merge", () => {
  const checks = [{ name: "unit", status: "COMPLETED", conclusion: "SUCCESS" }];
  const stagesOf = (more, reader = {}) => {
    const linkedPrItem = { kind: "pullRequest", number: 7, isDraft: false, checks, ...more };
    const prReviewPipeline = {
      id: "R3",
      kind: "pullRequest",
      status: "completed",
      stages: [],
      findings: [],
      headOid: "a",
      prReviewSubmitted: { verdict: "approve", commentsCount: 0, submittedAt: 1 },
      ...reader,
    };
    const { stages } = buildItemTimeline(issueItem({ linkedPrItem, prReviewPipeline }));

    return Object.fromEntries(stages.map((stage) => [stage.id, stage]));
  };
  const says = (more) => {
    const { review_ci: review, merge } = stagesOf(more);

    return [review.next, review.state, merge.state];
  };
  assert.deepEqual(says({ headOid: "a" }), ["merge", "done", "attention"]);
  assert.deepEqual(says({ headOid: "a", mergeState: "BLOCKED" }), [
    "hold",
    "attention",
    "upcoming",
  ]);
  assert.deepEqual(says({ headOid: "a", inMergeQueue: true }), ["wait", "active", "upcoming"]);
  const queued = stagesOf({ headOid: "a", inMergeQueue: true }).merge;
  assert.equal(queued.headline, "In GitHub's merge queue");
  const approval = { headOid: "a", reviewDecision: "REVIEW_REQUIRED" };
  assert.deepEqual(says(approval), ["wait", "upcoming", "upcoming"]);

  // Someone pushed after the review was posted: it is of before, and another may approve.
  const moved = stagesOf({ headOid: "b" }).review_ci;
  assert.equal(moved.review.state, "stale");
  assert.match(moved.headline, /^Reviewed before the last commits/);
  assert.equal(stagesOf({ ...approval, headOid: "b" }).review_ci.next, "review");

  // So are findings posted: the new commits may deal with them, and are to be reviewed.
  const found = { prReviewSubmitted: { verdict: "comment", commentsCount: 3, submittedAt: 1 } };
  assert.equal(stagesOf({ headOid: "a" }, found).review_ci.next, "fix");
  const after = stagesOf({ headOid: "b" }, found).review_ci;
  assert.deepEqual(
    [after.next, after.headline],
    ["review", "3 findings posted before the last commits"],
  );
  const cleared = stagesOf({ headOid: "b", reviewDecision: "APPROVED" }, found).review_ci;
  assert.equal(cleared.next, "merge", "someone approved the new commits");
  assert.equal(cleared.reviewed, true);
  // What a review not posted yet found keeps the question open, whoever approved.
  const unposted = {
    prReviewSubmitted: null,
    findings: [{ id: "F1", file: "a.rs", line: 1, message: "Off by one" }],
  };
  const open = stagesOf({ headOid: "a", reviewDecision: "APPROVED" }, unposted).review_ci;
  assert.deepEqual([open.review.state, open.reviewed], ["open", false]);
  assert.equal(stagesOf({ headOid: "b", settling: true }).review_ci.review.state, "done");

  const rebased = stagesOf({ headOid: "a", mergeMethod: "rebase" }).merge;
  assert.equal(rebased.subline, "Rebased onto the base branch");
});

test("the Merge stage of a draft asks for its checks only while they are not through", () => {
  const says = (checks) => {
    const linkedPrItem = { kind: "pullRequest", number: 7, isDraft: true, checks };
    const { stages } = buildItemTimeline(issueItem({ linkedPrItem }));

    return stages.find((stage) => stage.id === "merge").headline;
  };
  const check = { name: "test", status: "COMPLETED", conclusion: "SUCCESS" };

  assert.equal(says([]), "Mark Ready & pass CI before merging");
  assert.equal(says([check]), "Mark it ready before merging");
  assert.equal(says([{ ...check, conclusion: "FAILURE" }]), "Mark Ready & pass CI before merging");
});

test("the Review stage says what it waits for, and never Mark ready over an open review", () => {
  const draft = { kind: "pullRequest", number: 7, isDraft: true, checks: [], reviewDecision: null };
  const pr = {
    url: "https://github.com/o/r/pull/7",
    state: "open",
    isDraft: true,
    lastPushed: "b",
  };
  const item = (extra = {}) =>
    issueItem({
      linkedPrItem: draft,
      pipeline: { id: "R1", kind: "issue", status: "completed", implementRunId: "R1", stages: [] },
      thread: { id: "R1", state: "open", tip: "b", fork: "a", pullRequest: pr },
      ...extra,
    });
  const review = (given) => buildItemTimeline(given).stages.find((s) => s.id === "review_ci");
  const run = (id, extra = {}) => ({
    id,
    status: "ended",
    entries: [],
    review: { of: "R1", reviewer: 1, reviewers: 1 },
    ...extra,
  });
  const chain = (findings = []) => ({ stages: [run("R2")], findings });
  const says = (stage) => [stage.next, stage.review.state, stage.headline];

  assert.deepEqual(says(review(item({ postFixReview: chain(), workAt: 1 }))), [
    "ready",
    "done",
    "Draft PR reviewed · mark ready to start CI",
  ]);
  // The work was changed after the review: it is reviewed again before it is marked ready.
  assert.deepEqual(says(review(item({ postFixReview: chain(), workAt: 3 }))), [
    "review",
    "stale",
    "Draft PR · reviewed before the last commits",
  ]);

  // What the review found is next, and old findings are no longer what the stage says.
  const found = chain([{ id: "F1" }, { id: "F2" }]);
  assert.deepEqual(says(review(item({ postFixReview: found }))), [
    "fix",
    "open",
    "Final review found 2 issues",
  ]);
  assert.deepEqual(says(review(item({ postFixReview: found, workAt: 3 })))[0], "review");

  // Changes requested on GitHub, and a posted review with comments, are open too.
  const asked = review(item({ linkedPrItem: { ...draft, reviewDecision: "CHANGES_REQUESTED" } }));
  assert.deepEqual(says(asked), ["fix", "open", "Changes requested on GitHub"]);
  const posted = review(item({ submittedPrReview: { verdict: "comment", commentsCount: 2 } }));
  assert.deepEqual(says(posted).slice(0, 2), ["fix", "open"]);

  // A lane's own review stage is named, and no reason to mark it ready.
  const lane = item();
  lane.pipeline.stages = [{ kind: "reviewPropose", status: "completed" }];
  assert.deepEqual(says(review(lane)), [
    "review",
    "lane",
    "Draft PR open · reviewed in the lane only",
  ]);

  // The Hub linked the issue to another pull request than its thread opened: the thread's
  // review and its lane say nothing of that one.
  const other = item({ linkedPrItem: { ...draft, number: 12 }, postFixReview: chain() });
  other.pipeline.stages = lane.pipeline.stages;
  assert.equal(review(other).review.state, "none");

  // Commits not pushed are pushed first; a run that asks is answered first.
  const ahead = item({ postFixReview: chain(), workAt: 1 });
  ahead.thread.tip = "c";
  assert.equal(review(ahead).next, "push");
  const asking = item({ liveRun: { id: "R5", status: "waiting", needsAttention: true } });
  assert.equal(review(asking).next, "respond");
  const working = item({ liveRun: { id: "R5", status: "running" } });
  assert.equal(review(working).next, "work");

  // Merged or closed, by the thread's record: nothing is next.
  for (const state of ["merged", "closed"]) {
    const over = item({ linkedPrItem: null, postFixReview: chain() });
    over.thread.pullRequest = { ...pr, state };
    const stage = review(over);
    assert.deepEqual([stage.next, stage.prState], [null, state]);
  }

  assert.equal(prNextStep({ ahead: true, isDraft: true }), "push");
  assert.equal(prNextStep({ isDraft: true }), "review");
  assert.equal(prNextStep({ isDraft: true, standing: { state: "stale" } }), "review");
  assert.equal(prNextStep({ isDraft: true, standing: { state: "lane" } }), "review");
  assert.equal(prNextStep({ isDraft: true, standing: { state: "open" } }), "fix");
  assert.equal(prNextStep({ isDraft: true, standing: { state: "done" } }), "ready");
  assert.equal(prNextStep({ isDraft: false }), "merge");
  assert.equal(prNextStep({ isDraft: false, reviewFirst: true }), "review");
  assert.equal(prNextStep({ isDraft: false, reviewFirst: true, ahead: true }), "push");
});

// A pull request that is not a draft, with one check of `conclusion` and what `extra` adds.
function openPr(conclusion, extra = {}) {
  return {
    id: "pr:/repo::7",
    kind: "pr",
    repoPath: "/repo",
    number: 7,
    title: "A fix",
    hubItem: {
      kind: "pullRequest",
      number: 7,
      isDraft: false,
      checks: [{ name: "unit", status: "COMPLETED", conclusion }],
      mergeable: "MERGEABLE",
    },
    ...extra,
  };
}

const reviewOfPr = (given) => buildItemTimeline(given).stages.find((s) => s.id === "review_ci");

// A read-only review of the pull request in `status`, not posted.
const readerOf = (status, extra = {}) => ({
  id: "R5",
  kind: "pullRequest",
  number: 7,
  writablePr: false,
  status,
  createdAt: 50,
  stages: [{ kind: "review", label: "Reviewer", status, error: "It broke" }],
  findings: [{ path: "a.rs", line: 1, finding: "x" }],
  ...extra,
});

test("failing checks come before what a review of the pull request left to do", () => {
  for (const status of ["completed", "failed", "stopped"]) {
    const failing = reviewOfPr(openPr("FAILURE", { pipeline: readerOf(status) }));
    assert.deepEqual(
      [failing.state, failing.byChecks, failing.next, failing.checksFailing],
      ["failed", true, "fix-ci", true],
      status,
    );
    assert.match(failing.headline, /^CI failing/, status);

    // With the checks passing the review is what waits, as before.
    const passing = reviewOfPr(openPr("SUCCESS", { pipeline: readerOf(status) }));
    assert.equal(passing.checksFailing, false, status);
    assert.equal(passing.byChecks, false, status);
    assert.notEqual(passing.next, "fix-ci", status);
  }

  assert.equal(
    reviewOfPr(openPr("SUCCESS", { pipeline: readerOf("completed") })).headline,
    "PR review ready · 1 finding",
  );

  // Conflicts lead the same way.
  const conflicting = openPr("SUCCESS", { pipeline: readerOf("completed") });
  conflicting.hubItem.mergeable = "CONFLICTING";
  assert.equal(reviewOfPr(conflicting).headline, "Merge conflicts with base branch");
  assert.equal(reviewOfPr(conflicting).checksFailing, false);

  // A review that asks the engineer something is answered first, and the lane still knows.
  const asks = reviewOfPr(openPr("FAILURE", { pipeline: readerOf("needsDecision") }));
  assert.deepEqual([asks.next, asks.checksFailing], ["respond", true]);

  // Checks still to be told, after a push, fail nothing.
  const settling = openPr("FAILURE", { pipeline: readerOf("completed") });
  settling.hubItem.settling = true;
  assert.equal(reviewOfPr(settling).checksFailing, false);
});

test("a decision whose answer is being carried out is work, not the engineer's", () => {
  const pipeline = {
    id: "R1",
    lane: "easy",
    kind: "issue",
    number: 42,
    status: "needsDecision",
    currentStage: 0,
    decision: { reason: "Two ways", questions: [] },
    stages: [{ kind: "implement", label: "Implementer", status: "completed" }],
  };
  const build = (liveRun) =>
    buildItemTimeline(issueItem({ pipeline, liveRun, isAnswered: Boolean(liveRun) })).stages.find(
      ({ id }) => id === "implement",
    );

  assert.equal(build(null).state, "attention");
  assert.equal(build({ id: "R2", status: "running" }).state, "active");

  // The turn asks something itself: that is what waits.
  const asks = build({ id: "R2", status: "waiting", waitingFor: { kind: "question" } });
  assert.equal(asks.state, "attention");
  assert.notEqual(asks.headline, build(null).headline);
});

test("commits of the pull request's own thread that are not pushed lead over failing checks", () => {
  const thread = {
    id: "R5",
    state: "open",
    tip: "bbb",
    fork: "aaa",
    pullRequest: { url: "https://github.com/o/r/pull/7", state: "open", lastPushed: "aaa" },
  };
  const ahead = reviewOfPr(
    openPr("FAILURE", { pipeline: readerOf("completed", { writablePr: true }), thread }),
  );
  assert.deepEqual([ahead.next, ahead.checksFailing], ["push", true]);
  assert.equal(ahead.unpushedFix, null);
});

test("a fix discarded with its pull request open leaves the pull request as before it", () => {
  const fixStages = (status, state, lastPushed = "aaa") => {
    const url = "https://github.com/o/r/pull/7";
    const pullRequest = { url, state: "open", lastPushed };
    const thread = { id: "R5", state, tip: "bbb", fork: "aaa", pullRequest };
    const pipeline = readerOf(status, { writablePr: true });
    const { defaultStageId, stages } = buildItemTimeline(openPr("FAILURE", { pipeline, thread }));
    const [fix, review] = ["fix", "review_ci"].map((id) => stages.find((s) => s.id === id));

    return [defaultStageId, fix.state, review.next];
  };

  assert.deepEqual(fixStages("failed", "open").slice(0, 2), ["fix", "failed"]);
  for (const status of ["failed", "stopped", "completed"]) {
    assert.deepEqual(fixStages(status, "discarded"), ["review_ci", "skipped", "fix-ci"], status);
  }
  assert.deepEqual(
    fixStages("completed", "discarded", "bbb"),
    ["review_ci", "done", "fix-ci"],
    "pushed before",
  );
});

test("a fix of another pipeline that is not pushed is what the pull request waits for", () => {
  const unpushedFix = { pipelineId: "R3", threadId: "R3", agent: "Claude" };
  const waits = reviewOfPr(openPr("FAILURE", { pipeline: readerOf("completed"), unpushedFix }));
  assert.deepEqual(
    [waits.state, waits.next, waits.headline],
    ["attention", "push", "A fix by Claude is not pushed yet"],
  );
  assert.deepEqual(waits.unpushedFix, unpushedFix);
  assert.equal(waits.checksFailing, true);
  assert.equal(waits.byChecks, false);

  // With no agent named, and whatever the checks say.
  const unnamed = reviewOfPr(
    openPr("SUCCESS", { pipeline: readerOf("failed"), unpushedFix: { pipelineId: "R3" } }),
  );
  assert.equal(unnamed.headline, "A fix by an agent is not pushed yet");
  assert.equal(unnamed.next, "push");

  // A review at work, or one that asks, is not talked over.
  const live = reviewOfPr(openPr("FAILURE", { pipeline: readerOf("running"), unpushedFix }));
  assert.equal(live.next, "wait");

  // A pull request that is closed has nothing to push.
  const closed = buildItemTimeline(
    issueItem({
      thread: {
        id: "R1",
        state: "open",
        pullRequest: { url: "https://github.com/o/r/pull/7", state: "closed" },
      },
      pipeline: { id: "R1", kind: "issue", status: "completed", stages: [] },
    }),
  ).stages.find((s) => s.id === "review_ci");
  assert.deepEqual([closed.unpushedFix, closed.checksFailing], [null, false]);
});

test("commits made on a head the pull request moved on from lead to no push", () => {
  const at = (headOid, headAsOf = 1) =>
    buildItemTimeline({
      id: "pr:/repo::7",
      kind: "pr",
      repoPath: "/repo",
      number: 7,
      title: "Fix",
      hubItem: {
        kind: "pullRequest",
        number: 7,
        isDraft: false,
        checks: [],
        reviewDecision: null,
        headOid,
        headAsOf,
      },
      pipeline: {
        id: "R20",
        kind: "pullRequest",
        writablePr: true,
        status: "completed",
        currentStage: 0,
        stages: [{ kind: "implement", label: "Fixer", status: "completed" }],
        createdAt: 200,
      },
      thread: {
        state: "open",
        fork: "bbb",
        tip: "ccc",
        pullRequest: {
          url: "https://github.com/o/r/pull/7",
          state: "open",
          isDraft: false,
          lastPushed: "bbb",
        },
      },
    }).stages.find((s) => s.id === "review_ci");
  assert.equal(at("bbb").next, "push");
  assert.equal(at(undefined).next, "push", "GitHub's head not read yet");
  assert.equal(at("ddd", null).next, "push", "nor since the last push");

  // Out of date, the item waits for what the pull request does, as one with nothing to push:
  // as one whose head is the tip, pushed from elsewhere.
  const says = (stage) => [stage.next, stage.headline];
  assert.deepEqual(says(at("ddd")), ["review", "Not reviewed · Not evaluated"]);
  assert.deepEqual(says(at("ccc")), ["review", "Not reviewed · Not evaluated"]);
});

// #246: a ready pull request whose checks pass and that nobody reviewed does not show its Review
// step as done, unless its evaluation found it trivial: it then opens on Merge.
test("a pull request nobody reviewed leads to its review, or to the merge when it is trivial", () => {
  const pr = (extra = {}) => ({
    id: "pr:/repo::21",
    kind: "pr",
    repoPath: "/repo",
    number: 21,
    title: "A fix",
    isActiveRepo: true,
    hubItem: {
      kind: "pullRequest",
      number: 21,
      isDraft: false,
      checks: [{ name: "unit", status: "COMPLETED", conclusion: "SUCCESS" }],
      mergeable: "MERGEABLE",
      ...extra,
    },
  });
  const unreviewed = buildItemTimeline(pr());
  const review = unreviewed.stages.find((s) => s.id === "review_ci");
  const merge = unreviewed.stages.find((s) => s.id === "merge");
  assert.deepEqual([review.state, review.tone, review.next], ["attention", "rest", "review"]);
  assert.equal(review.review.state, "none");
  assert.match(review.headline, /^Not reviewed · Not evaluated · /);
  assert.equal(merge.state, "upcoming");
  assert.equal(unreviewed.defaultStageId, "review_ci");

  const evaluated = (needsReview, extra = {}) =>
    buildItemTimeline(
      pr({
        headOid: "abc",
        brief: { headOid: "abc", needsReview, reason: "Changes a workflow" },
        ...extra,
      }),
    );
  const says = ({ stages, defaultStageId }) => {
    const { state, tone, next } = stages.find((s) => s.id === "review_ci");

    return [state, tone, next, defaultStageId];
  };
  const needed = evaluated(true);
  assert.deepEqual(says(needed), ["attention", "fail", "review", "review_ci"]);
  assert.equal(
    needed.stages.find((s) => s.id === "review_ci").headline,
    "Needs a review · Changes a workflow",
  );
  assert.deepEqual(says(evaluated(false)), ["done", null, "merge", "merge"]);
  assert.deepEqual(says(evaluated(false, { checks: [] })), ["done", null, "merge", "merge"]);

  // What stands in the way of a merge comes first, and a review that is done ends the question.
  const failing = [{ name: "unit", status: "COMPLETED", conclusion: "FAILURE" }];
  assert.equal(says(evaluated(false, { checks: failing }))[2], "fix-ci");
  assert.equal(says(evaluated(false, { mergeable: "CONFLICTING" }))[2], "fix-ci");
  // Its Merge stage says what that is.
  const mergeSays = (extra) => evaluated(true, extra).stages.find((s) => s.id === "merge").headline;
  const running = [{ name: "unit", status: "IN_PROGRESS" }];
  assert.equal(mergeSays({}), "Can be merged, but a review comes first");
  assert.equal(mergeSays({ checks: failing }), "Checks fail");
  assert.equal(mergeSays({ checks: running }), "Checks are still running");
  assert.equal(mergeSays({ mergeable: "CONFLICTING" }), "Conflicts with the base branch");
  assert.equal(mergeSays({ settling: true }), "Waiting for its CI checks");
  const autoMerged = { autoMerge: true, mergeState: "BLOCKED" };
  assert.equal(mergeSays({ ...autoMerged, checks: failing }), "Checks fail");
  assert.equal(mergeSays(autoMerged), "GitHub merges it once its rules allow it");
  assert.deepEqual(says(evaluated(true, { reviewDecision: "APPROVED" })), [
    "done",
    null,
    "merge",
    "merge",
  ]);
  const required = evaluated(true, { reviewDecision: "REVIEW_REQUIRED" });
  assert.deepEqual(says(required).slice(0, 3), ["attention", "fail", "review"]);

  // Trivial, it waits for an approval all the same: the engineer's own, where it counts.
  const trivial = { reviewDecision: "REVIEW_REQUIRED" };
  assert.deepEqual(says(evaluated(false, trivial)).slice(0, 3), ["upcoming", null, "review"]);
  assert.deepEqual(says(evaluated(false, { ...trivial, canApprove: true })).slice(0, 3), [
    "attention",
    null,
    "review",
  ]);

  // Asked of the engineer by name, it waits for them, trivial or still being evaluated.
  const reviewSays = ({ stages }) => stages.find((s) => s.id === "review_ci").headline;
  const askedOf = (needsReview, extra) => evaluated(needsReview, { reviewAsked: true, ...extra });
  const evaluating = { brief: null, aiEvaluating: true };
  const waits = ["attention", null, "review", "review_ci"];
  assert.deepEqual(says(askedOf(false)), waits);
  assert.deepEqual(says(askedOf(false, evaluating)), waits);
  assert.deepEqual(says(askedOf(true)), ["attention", "fail", "review", "review_ci"]);
  assert.equal(reviewSays(askedOf(false)), "Your review is asked for · Found trivial");
  assert.equal(
    reviewSays(askedOf(true)),
    "Your review is asked for · Needs a review · Changes a workflow",
  );

  // So it does whatever was said before, by them or by others, and whatever else holds it back.
  const saidBefore = { headOid: "abc", verdict: "requestChanges", at: 100 };
  for (const [extra, why] of [
    [trivial, "Needs an approving review on GitHub"],
    [{ ...trivial, ownReview: saidBefore }, "Needs an approving review on GitHub"],
    [{ reviewDecision: "CHANGES_REQUESTED" }, "Changes requested on GitHub"],
    [{ reviewDecision: "APPROVED" }, "Approved on GitHub already"],
    [{ mergeState: "BEHIND" }, "Behind its base branch: update it on GitHub before the merge"],
    [{ autoMerge: true }, "GitHub merges it once its rules allow it"],
  ]) {
    const item = askedOf(false, extra);
    assert.deepEqual(says(item), waits, why);
    assert.equal(reviewSays(item), `Your review is asked for · ${why}`);
    assert.equal(item.stages.find((s) => s.id === "review_ci").reviewed, false, why);
  }

  // Failing checks come first, and a draft is not to be reviewed yet.
  assert.doesNotMatch(reviewSays(askedOf(false, { isDraft: true })), /asked for/);
  assert.equal(says(askedOf(false, { checks: failing }))[2], "fix-ci");

  // Given already, and GitHub asks for one more: that is for someone else.
  const ownReview = { headOid: "abc", verdict: "approve", at: 100 };
  const approvedByYou = evaluated(false, { ...trivial, canApprove: true, ownReview });
  assert.deepEqual(says(approvedByYou).slice(0, 3), ["upcoming", null, "wait"]);
  assert.equal(reviewSays(approvedByYou), "You approved it", "GitHub was not read since");
  assert.equal(
    reviewSays(evaluated(false, { ...trivial, ownReview, headAsOf: 101 })),
    "You approved it · GitHub asks for another approval",
  );

  // Of an earlier commit: it is to be looked at again, unless what is there now is trivial.
  const past = { ...ownReview, headOid: "old" };
  const movedOn = evaluated(true, { ownReview: past });
  assert.equal(says(movedOn)[2], "review");
  assert.match(reviewSays(movedOn), /^You reviewed it before the last commits · review it/);
  assert.equal(says(evaluated(false, { ownReview: past }))[2], "merge");
  assert.doesNotMatch(reviewSays(evaluated(true, { ownReview: past, settling: true })), /^You/);

  // With a review of Postil's under way or not posted, it says so too.
  const withReview = (extra) => {
    const reader = { id: "R9", kind: "pullRequest", status: "completed", stages: [], ...extra };
    const { stages } = buildItemTimeline({ ...pr(), pipeline: reader });

    return stages.find((s) => s.id === "merge").headline;
  };
  const found = [{ id: "F1", severity: "high", text: "Leaks" }];
  const submitted = { verdict: "requestChanges", commentsCount: 1, submittedAt: 1 };
  assert.equal(withReview({ status: "running" }), "Its review is not done yet");
  assert.equal(withReview({ status: "needsDecision" }), "Your answer comes first");
  assert.equal(
    withReview({ status: "failed", writablePr: true }),
    "The work on it comes first",
    "a fix that failed",
  );
  assert.equal(mergeSays({ checks: [], checksState: "pending" }), "Checks are still running");
  assert.equal(withReview({ findings: found }), "Its review is still to be posted");
  assert.equal(
    withReview({ findings: found, prReviewSubmitted: submitted }),
    "What its review found comes first",
  );

  // A review made here ends the question too, with or without checks to pass.
  const clean = pr({ headOid: "abc", checks: [], brief: { headOid: "abc", needsReview: true } });
  clean.postFixReview = {
    stages: [{ id: "R30", status: "ended", endReason: "end_turn" }],
    outcome: { tone: "done", label: "No findings" },
    findings: [],
  };
  assert.deepEqual(says(buildItemTimeline(clean)), ["done", null, "merge", "merge"]);

  const approved = buildItemTimeline(pr({ reviewDecision: "APPROVED" }));
  assert.equal(approved.stages.find((s) => s.id === "review_ci").state, "done");
  assert.match(approved.stages.find((s) => s.id === "review_ci").headline, /^All clear/);

  // On one's own pull request GitHub takes a review only as a comment: an approval posted so
  // is a review, a request for changes posted so still asks for them.
  const posted = (requested) => {
    const item = pr();
    item.submittedPrReview = { verdict: "comment", requested, commentsCount: 0, submittedAt: 1 };
    return buildItemTimeline(item).stages.find((s) => s.id === "review_ci");
  };
  assert.equal(posted("approve").state, "done");
  assert.equal(posted("approve").review.state, "done");
  const asked = posted("requestChanges");
  assert.deepEqual(
    [asked.state, asked.next, asked.review.state, asked.review.why],
    ["attention", "review", "open", "changes"],
  );
  assert.match(asked.headline, /^Changes requested · /);
});

// #247: a pull request's own Merge stage says what its dock's Merge does: by the work that opened
// it, which is retired with it, or by its number, with no work here to clean up.
test("a pull request's Merge stage says what its merge does as its dock does it", () => {
  const pr = (extra = {}) => ({
    id: "pr:/repo::32",
    kind: "pr",
    repoPath: "/repo",
    number: 32,
    title: "A fix",
    isActiveRepo: true,
    hubItem: {
      kind: "pullRequest",
      number: 32,
      isDraft: false,
      checks: [{ name: "unit", status: "COMPLETED", conclusion: "SUCCESS" }],
      mergeable: "MERGEABLE",
      reviewDecision: "APPROVED",
    },
    ...extra,
  });
  const subline = (item) => buildItemTimeline(item).stages.find((s) => s.id === "merge").subline;
  const postil = "Regular merge commit · deletes the local branch & retires item";
  const byNumber = "Regular merge commit";
  assert.equal(subline(pr({ openedBy: { id: "R57", status: "completed" } })), postil);
  assert.equal(
    subline(pr({ pipeline: { id: "R60", status: "completed", writablePr: true } })),
    postil,
  );
  assert.equal(subline(pr({ thread: { id: "R61", mode: "work", state: "open" } })), postil);
  assert.equal(subline(pr()), byNumber);
  // A read-only review's thread, or a pipeline of another repository not known to have opened
  // it, is no work to merge it by.
  assert.equal(
    subline(
      pr({
        pipeline: { id: "R58", status: "completed", writablePr: false, prReviewSubmitted: true },
        thread: { id: "R58", mode: "read" },
      }),
    ),
    byNumber,
  );
  assert.equal(
    subline(pr({ isActiveRepo: false, openedBy: { id: "R57", status: "completed" } })),
    byNumber,
  );

  // Unless the thread there that opened it merges it in place (#311), as its dock offers (#341).
  const opened = {
    id: "R57",
    status: "completed",
    threadState: "open",
    pullRequest: { url: "https://github.com/o/r/pull/32", state: "open" },
  };
  assert.equal(subline(pr({ isActiveRepo: false, openedBy: opened })), postil);
  const another = {
    ...opened,
    pullRequest: { ...opened.pullRequest, url: "https://github.com/o/r/pull/33" },
  };
  assert.equal(subline(pr({ isActiveRepo: false, openedBy: another })), byNumber);
  // Not while it runs in another process either.
  assert.equal(
    subline(pr({ openedBy: { id: "R57", status: "running", runsElsewhere: true } })),
    byNumber,
  );
});

// #244: the Hub's summary of another repository's pipeline at its Plan Gate (stage kinds, the
// lanes' current labels, nothing implemented) keeps Build waiting and Open PR to come.
test("a Hub pipeline at its Plan Gate leaves Build waiting for the approved plan", () => {
  const timeline = buildItemTimeline(
    issueItem({
      isActiveRepo: false,
      pipeline: {
        id: "R9",
        lane: "hard",
        status: "awaitingGate",
        currentStage: 1,
        stages: [
          { kind: "plan", label: "Architect / Planner", status: "completed", runId: "R10" },
          { kind: "planJudge", label: "Plan Judge & Proposals", status: "completed" },
          { kind: "implement", label: "Implementer", status: "pending", runId: null },
          { kind: "reviewPropose", label: "Peer Reviewer", status: "pending", runId: null },
        ],
      },
    }),
  );
  const stage = (id) => timeline.stages.find((s) => s.id === id);
  assert.equal(timeline.defaultStageId, "plan");
  assert.equal(stage("implement").state, "upcoming");
  assert.equal(stage("implement").headline, "Waiting for approved plan");
  assert.equal(stage("open_pr").state, "upcoming");
  assert.doesNotMatch(stage("open_pr").headline, /Ready to open/);
});

// Stage kinds, not labels, mark the plan stages: a summary without them reads no plan phase.
test("plan stages are told by kind, never by a lane's label", () => {
  const timeline = buildItemTimeline(
    issueItem({
      pipeline: {
        id: "R9",
        lane: "hard",
        status: "awaitingGate",
        currentStage: 0,
        stages: [{ label: "Architect", status: "completed" }],
      },
    }),
  );
  assert.notEqual(
    timeline.stages.find((s) => s.id === "implement").headline,
    "Waiting for approved plan",
  );
});

test("an issue's page opens on the stage its lane pipeline is at (#259)", () => {
  const stages = [
    { kind: "plan", label: "Architect / Planner", status: "running" },
    { kind: "planJudge", label: "Plan Judge & Proposals", status: "pending" },
    { kind: "implement", label: "Implementer", status: "pending" },
  ];
  const hard = (status, currentStage) => ({ id: "R6", status, currentStage, stages });
  // Planning, judging, at the gate, and a judge that failed: Plan.
  assert.equal(issueStageOfPipeline(hard("running", 0)), "plan");
  assert.equal(issueStageOfPipeline(hard("running", 1)), "plan");
  assert.equal(issueStageOfPipeline(hard("awaitingGate", 1)), "plan");
  assert.equal(issueStageOfPipeline(hard("failed", 1)), "plan");
  // Building, and after: Implement.
  assert.equal(issueStageOfPipeline(hard("running", 2)), "implement");
  assert.equal(issueStageOfPipeline(hard("completed", 2)), "implement");

  // A lane with no plan stage builds from the start.
  const easy = { status: "running", currentStage: 0, stages: [stages[2]] };
  assert.equal(issueStageOfPipeline(easy), "implement");
});

test("a plan discarded at its Plan Gate leaves the issue to start afresh (#256)", () => {
  const stopped = {
    id: "R6",
    lane: "hard",
    kind: "issue",
    number: 42,
    status: "stopped",
    currentStage: 1,
    stages: [
      { kind: "plan", label: "Architect / Planner", status: "completed" },
      { kind: "planJudge", label: "Plan Judge & Proposals", status: "completed" },
      { kind: "implement", label: "Implementer", status: "pending" },
    ],
    plan: { summary: "Draft plan", steps: [] },
  };
  // From another repository: the Hub's summary carries the thread's state.
  for (const item of [
    issueItem({ pipeline: { ...stopped, threadState: "discarded" } }),
    issueItem({ pipeline: stopped, thread: { id: "R6", state: "discarded" } }),
  ]) {
    const discarded = buildItemTimeline(item);
    assert.equal(discarded.defaultStageId, "triage");
    assert.equal(discarded.needsAttention, false);
    assert.equal(discarded.stages[0].headline, "Ready to plan or implement");
    assert.equal(discarded.stages[1].state, "upcoming");
    assert.equal(discarded.stages[1].headline, "Plan discarded (Hard lane, R6)");
    for (const stage of discarded.stages.slice(2)) assert.equal(stage.state, "upcoming");
  }

  // A pull request another opened for the issue leaves it discarded too: no Retry, the pull
  // request leads.
  const linked = buildItemTimeline(
    issueItem({
      pipeline: stopped,
      thread: { id: "R6", state: "discarded" },
      hubItem: { ...issueItem().hubItem, linkedPr: { number: 9, state: "open" } },
    }),
  );
  assert.equal(linked.stages[1].headline, "Plan discarded (Hard lane, R6)");
  assert.notEqual(linked.stages[1].state, "attention");

  // Only stopped, its thread still there: Retry works, so it leads.
  const onlyStopped = buildItemTimeline(
    issueItem({ pipeline: stopped, thread: { id: "R6", state: "open" } }),
  );
  assert.equal(onlyStopped.stages[1].headline, "Planning stopped");
  assert.equal(onlyStopped.stages[1].state, "attention");
});

test("a lane discarded while it built leaves the issue to start afresh, unless it opened a PR (#269)", () => {
  // A Middle lane stopped while its Implementer ran, then discarded.
  const middle = {
    id: "R7",
    lane: "middle",
    kind: "issue",
    number: 42,
    status: "stopped",
    currentStage: 0,
    stages: [{ kind: "implement", label: "Implementer", status: "failed" }],
  };
  const hard = {
    id: "R6",
    lane: "hard",
    kind: "issue",
    number: 42,
    status: "failed",
    currentStage: 2,
    stages: [
      { kind: "plan", label: "Architect / Planner", status: "completed" },
      { kind: "planJudge", label: "Plan Judge & Proposals", status: "completed" },
      { kind: "implement", label: "Implementer", status: "failed" },
    ],
    plan: { summary: "Draft plan", steps: [] },
  };
  const finished = { ...middle, status: "completed", stages: [{ ...middle.stages[0] }] };
  finished.stages[0].status = "completed";
  for (const [pipeline, said] of [
    [middle, "Build discarded (Middle lane, R7)"],
    [hard, "Build discarded (Hard lane, R6)"],
    [finished, "Build discarded (Middle lane, R7)"],
  ]) {
    for (const item of [
      issueItem({ pipeline: { ...pipeline, threadState: "discarded" } }),
      issueItem({ pipeline, thread: { id: pipeline.id, state: "discarded" } }),
    ]) {
      const timeline = buildItemTimeline(item);
      assert.equal(timeline.defaultStageId, "triage");
      assert.equal(timeline.needsAttention, false);
      assert.equal(timeline.stages[0].headline, "Ready to plan or implement");
      const build = timeline.stages.find((stage) => stage.id === "implement");
      assert.equal(build.state, "upcoming");
      assert.equal(build.headline, said);
      for (const stage of timeline.stages.slice(1)) assert.equal(stage.state, "upcoming");
    }
  }

  // Only stopped, its thread still there: Retry works, and the build leads.
  const onlyStopped = buildItemTimeline(
    issueItem({ pipeline: middle, thread: { id: "R7", state: "open" } }),
  );
  assert.equal(onlyStopped.defaultStageId, "implement");
  assert.equal(onlyStopped.stages[2].headline, "Implementation stopped");

  // A lane whose thread opened a pull request keeps its stages, merged with cleanup or not.
  const opened = buildItemTimeline(
    issueItem({
      pipeline: { ...finished },
      thread: {
        id: "R7",
        state: "discarded",
        pullRequest: { url: "https://github.com/o/r/pull/5", state: "merged", isDraft: false },
      },
    }),
  );
  assert.equal(opened.stages[2].state, "done");
  assert.equal(opened.stages[3].state, "done");
  assert.notEqual(opened.defaultStageId, "triage");
});

// #359: a Hard lane that stopped or failed while it planned waits for no approved plan.
test("a lane that ended while it planned leaves its Build stage not reached", () => {
  for (const status of ["stopped", "failed"]) {
    const timeline = buildItemTimeline(
      issueItem({
        isActiveRepo: false,
        pipeline: {
          id: "R13",
          lane: "hard",
          status,
          threadState: "open",
          currentStage: 0,
          stages: [
            { kind: "plan", label: "Architect / Planner", status, runId: "R13" },
            { kind: "planJudge", label: "Plan Judge & Proposals", status: "pending" },
            { kind: "implement", label: "Implementer", status: "pending", runId: null },
          ],
        },
      }),
    );
    const stage = (id) => timeline.stages.find((s) => s.id === id);
    assert.equal(stage("implement").state, "upcoming");
    assert.equal(stage("implement").headline, `Not reached: planning ${status}`);
    assert.doesNotMatch(stage("open_pr").headline, /Ready to open/);
    assert.equal(stage("open_pr").headline, `Not reached: the lane ${status}`);
  }
});

// #376: a lane that ended while it built offers no draft PR "when code is ready".
test("a lane that ended while it built leaves its Open PR stage not reached", () => {
  for (const status of ["stopped", "failed"]) {
    const timeline = buildItemTimeline(
      issueItem({
        isActiveRepo: false,
        pipeline: {
          id: "R20",
          lane: "easy",
          status,
          threadState: "open",
          currentStage: 0,
          stages: [{ kind: "implement", label: "Implementer", status, runId: "R20" }],
        },
      }),
    );
    const openPr = timeline.stages.find((s) => s.id === "open_pr");
    assert.equal(openPr.state, "upcoming");
    assert.equal(openPr.headline, `Not reached: the lane ${status}`);
  }
});

// A pull request's Hard fix that stopped or failed while it planned ended on its Fix stage,
// the one stage of its lane: the stage says so, and is where the page opens.
test("a pull request's fix that ended while it planned says so on its Fix stage", () => {
  for (const status of ["stopped", "failed"]) {
    const timeline = buildItemTimeline({
      id: "pr:/api::19",
      kind: "pr",
      repoPath: "/api",
      number: 19,
      title: "Round the fees once",
      isActiveRepo: false,
      hubItem: { kind: "pullRequest", number: 19, isDraft: false, checks: [] },
      pipeline: {
        id: "R14",
        kind: "pullRequest",
        writablePr: true,
        lane: "hard",
        status,
        threadState: "open",
        currentStage: 0,
        stages: [
          { kind: "plan", label: "Architect / Planner", status, runId: "R14" },
          { kind: "planJudge", label: "Plan Judge & Proposals", status: "pending" },
          { kind: "implement", label: "Implementer", status: "pending" },
        ],
      },
    });
    const fix = timeline.stages.find((s) => s.id === "fix");
    assert.equal(fix.state, status === "failed" ? "failed" : "attention");
    assert.equal(fix.headline, status === "failed" ? "Planning failed" : "Planning stopped");
    assert.doesNotMatch(fix.headline, /Not reached|Waiting/);
    assert.equal(timeline.defaultStageId, "fix");
  }
});

test("work Autopilot asks about first says why where it waits, in any project", () => {
  const why = "it changes a workflow: ci.yml";
  const says = `Autopilot stopped to ask you: ${why}`;
  const built = { id: "R1", kind: "issue", status: "completed", stages: [] };
  for (const asks of [{ autopilotEnd: { state: "asks", why } }, { autopilotAsks: why }]) {
    const { stages } = buildItemTimeline(issueItem({ pipeline: { ...built, ...asks } }));
    const stage = stages.find((each) => each.id === "open_pr");
    assert.deepEqual([stage.state, stage.headline], ["attention", says]);
  }

  const fix = { pipelineId: "R2", threadId: "R2", agent: "Grok", outdated: false, asks: why };
  const review = (unpushedFix) =>
    buildItemTimeline({
      kind: "pr",
      number: 7,
      hubItem: { kind: "pullRequest", number: 7, headOid: "abc", checks: [] },
      unpushedFix,
    }).stages.find((each) => each.id === "review_ci").headline;
  assert.equal(review(fix), says);
  assert.equal(review({ ...fix, asks: null }), "A fix by Grok is not pushed yet");
});
