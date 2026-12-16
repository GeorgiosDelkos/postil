import assert from "node:assert/strict";
import test from "node:test";

import {
  TIMELINE_DEFAULT_WIDTH,
  TIMELINE_MAX_WIDTH,
  TIMELINE_MIN_WIDTH,
  buildItemTimeline,
  clampTimelineWidth,
  defaultStageForTimeline,
  formatElapsed,
  resolveInspectedStage,
  shouldAutoCollapseTimeline,
} from "./timeline-model.js";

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

test("issue timeline tracks Triage -> Plan Gate -> Implement -> Open PR -> Review & CI -> Merge", () => {
  // 1. Fresh issue flagged as possibly fixed auto-focuses Triage with Close hint.
  const possiblyFixed = buildItemTimeline(
    issueItem({
      hubItem: {
        kind: "issue",
        number: 42,
        priority: "P2",
        priorityScore: 40,
        recommendedLane: "easy",
        aiEvaluation: { relevance: "possibly_fixed", summary: "Fixed in commit abc123." },
      },
    }),
  );
  assert.equal(possiblyFixed.track, "issue");
  assert.equal(possiblyFixed.stages.length, 6);
  assert.equal(possiblyFixed.defaultStageId, "triage");
  assert.equal(possiblyFixed.stages[0].state, "attention");
  assert.match(possiblyFixed.stages[0].actionHint, /Close Issue/);
  assert.equal(possiblyFixed.microBadge.label, "Fixed?");

  // 2. Hard-lane Plan Gate auto-focuses Plan stage with Judge verdict & proposals chips.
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
  assert.equal(gated.needsAttention, true);
  assert.equal(gated.microBadge.label, "Plan Gate");
  const planStage = gated.stages.find((s) => s.id === "plan");
  assert.equal(planStage.state, "attention");
  assert.ok(planStage.chips.some((c) => c.label === "Judge: approve"));
  assert.ok(planStage.chips.some((c) => c.label === "1 proposal"));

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
  assert.equal(livePerm.stages.find((s) => s.id === "plan").state, "skipped");
  const implStage = livePerm.stages.find((s) => s.id === "implement");
  assert.equal(implStage.state, "attention");
  assert.match(implStage.headline, /cargo test --locked/);
  assert.match(implStage.subline, /Claude · opus · 2m 5s/);

  // 4. Implementation complete, no PR yet -> auto-focuses Open PR stage.
  const readyForPr = buildItemTimeline(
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
      thread: { id: "R2", branch: "postil/r2-fix", state: "open", tip: "abc" },
    }),
  );
  assert.equal(readyForPr.defaultStageId, "open_pr");
  assert.equal(readyForPr.stages.find((s) => s.id === "open_pr").actionHint, "Open Draft PR →");

  // 5. Open PR with failing CI and merge conflicts -> auto-focuses Review & CI as failed.
  const brokenPr = buildItemTimeline(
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
        mergeable: "CONFLICTING",
        checksState: "failing",
        ciFailureExcerpt: "error[E0308]: mismatched types",
        checks: [{ name: "clippy", status: "COMPLETED", conclusion: "FAILURE" }],
      },
    }),
  );
  assert.equal(brokenPr.defaultStageId, "review_ci");
  const reviewStage = brokenPr.stages.find((s) => s.id === "review_ci");
  assert.equal(reviewStage.state, "failed");
  assert.match(reviewStage.headline, /Merge conflicts & failing CI/);
  assert.match(reviewStage.preview, /mismatched types/);

  // 6. Ready non-draft PR with passing CI -> auto-focuses Merge stage.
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
  assert.equal(readyMerge.stages.find((s) => s.id === "merge").actionHint, "Merge PR →");
  assert.equal(readyMerge.microBadge.label, "Merge");
});

test("standalone PR timeline handles read-only review submission and writable fix stage", () => {
  const unposted = buildItemTimeline({
    id: "pr:/repo::165",
    kind: "pr",
    repoPath: "/repo",
    number: 165,
    title: "Stabilize E2E",
    hubItem: {
      kind: "pullRequest",
      number: 165,
      isDraft: false,
      priority: "P1",
      changedFiles: 2,
      additions: 120,
      deletions: 40,
      headRef: "postil/r10",
      baseRef: "main",
      author: "GeorgiosDelkos",
      checks: [],
    },
    pipeline: {
      id: "R12",
      kind: "pullRequest",
      writablePr: false,
      status: "completed",
      prReviewSubmitted: null,
      findings: [{ id: "F1", finding: "Missing wait" }],
    },
  });
  assert.equal(unposted.track, "pr");
  assert.equal(unposted.stages.length, 3);
  assert.equal(unposted.defaultStageId, "review_ci");
  assert.equal(unposted.stages[1].actionHint, "Submit PR Review →");

  const writableFix = buildItemTimeline({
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
  });
  assert.equal(writableFix.stages.length, 4);
  assert.equal(writableFix.stages[1].title, "Fix PR");
  assert.equal(writableFix.defaultStageId, "implement");
});

test("draft plan, standalone thread, and open notes timelines route to their active milestones", () => {
  const readyPlan = buildItemTimeline({
    id: "plan:P1",
    kind: "plan",
    repoPath: "/repo",
    plan: {
      id: "P1",
      status: "ready",
      document: {
        summary: "Unify Hub views",
        approach: "3-column layout",
        steps: [{ path: "ui/app.js", change: "unify" }],
      },
      subIssues: [
        { id: "S1", title: "Model" },
        { id: "S2", title: "Shell" },
      ],
      judge: { verdict: "approve" },
    },
  });
  assert.equal(readyPlan.track, "plan");
  assert.equal(readyPlan.defaultStageId, "publish");
  assert.equal(readyPlan.microBadge.label, "Ready");

  const localThread = buildItemTimeline({
    id: "thread:R5",
    kind: "thread",
    threadId: "R5",
    thread: { id: "R5", state: "open", mode: "work", branch: "postil/r5-note" },
    latestRun: { id: "R5", status: "ended", readOnly: false },
    postFixReview: { findings: [{ id: "F1" }] },
  });
  assert.equal(localThread.track, "thread");
  assert.equal(localThread.defaultStageId, "peer_review");

  const openNotes = buildItemTimeline({
    id: "open-notes",
    kind: "open-notes",
    openNotes: [
      { id: "N1", body: "Rename slot lock" },
      { id: "N2", body: "Add test" },
    ],
  });
  assert.equal(openNotes.defaultStageId, "notes");
  assert.equal(openNotes.microBadge.label, "2 open");
});

test("resolveInspectedStage respects manual clicks and timeline layout math clamps cleanly", () => {
  const tl = buildItemTimeline(issueItem({ pipeline: null }));
  // Default on a fresh evaluated issue with no pipeline: triage is upcoming, stages[0] = triage.
  assert.equal(defaultStageForTimeline(tl.stages), "triage");
  const manual = resolveInspectedStage(tl, "merge");
  assert.equal(manual.stage.id, "merge");
  assert.equal(manual.isManual, true);
  const fallback = resolveInspectedStage(tl, "nonexistent");
  assert.equal(fallback.stage.id, "triage");
  assert.equal(fallback.isManual, false);

  assert.equal(clampTimelineWidth(NaN), TIMELINE_DEFAULT_WIDTH);
  assert.equal(clampTimelineWidth(120), TIMELINE_MIN_WIDTH);
  assert.equal(clampTimelineWidth(900), TIMELINE_MAX_WIDTH);
  assert.equal(clampTimelineWidth(500, 800), 350);
  assert.equal(shouldAutoCollapseTimeline(740), true);
  assert.equal(shouldAutoCollapseTimeline(900), false);
  assert.equal(formatElapsed(100, 145_000), "45s");
  assert.equal(formatElapsed(100, 290_000), "3m 10s");
  assert.equal(formatElapsed(100, 3_820_000), "1h 02m");
});
