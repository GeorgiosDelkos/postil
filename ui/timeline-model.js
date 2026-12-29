// The timeline of an item of the Hub (an issue, a pull request, a plan, a local thread or the
// open notes): its stages in order, each with where it stands and what it says, and the stage to
// open on.
// Free of the DOM, so `node --test` tests every state directly.

import { countText } from "./dom.js";
import {
  authorOf,
  closedWords,
  evalFailureSays,
  formatAge,
  laneLabel,
  unpushedState,
} from "./hub.js";
import { blockerOf } from "./blocked.js";
import { whoRuns } from "./effort.js";
import {
  isPlanReadyToPublish,
  planStatusLabel,
  primaryPublishedIssue,
  splitRemainder,
} from "./plan-helpers.js";
import { isLive } from "./run.js";
import { autopilotAsksWhy, isPipelineActive, prNumberOf } from "./runs-overview.js";
import { endReason, runFailure } from "./run-reply.js";
import { summarizePostFixReview } from "./review-standing.js";
import {
  isPlanStageEntry,
  isPlanJudgeStageEntry,
  isPlanningPhase,
  effectivePullRequest,
  keepsUnpushed,
  pullRequestFacts,
  prMergeKey,
  elsewhereMergeId,
  effectiveThreadState,
  isItemLaneDiscarded,
} from "./pipeline-rules.js";
import { truncateText, runAgentSubline, runAttentionReason } from "./timeline-parts.js";
import { buildReviewAndCiStage, buildMergeStage } from "./timeline-review.js";

// Who drafted `plan` last, as it ran; before the first draft, who is picked to.
function plannedBy(plan) {
  const { agent, model, effort } =
    plan.turns?.findLast((turn) => turn.role === "planner" && turn.agent) ?? plan;

  return whoRuns(agent, model, typeof effort === "object" ? effort : null);
}

// The stage an item opens on: failed > attention > active > the first upcoming one after the last
// done > the last done > the first.
export function defaultStageForTimeline(stages) {
  const byState = (wanted) => stages.find((stage) => stage.state === wanted);
  const urgent = byState("failed") ?? byState("attention") ?? byState("active");
  if (urgent) return urgent.id;

  const lastDone = stages.findLastIndex((stage) => stage.state === "done");
  if (lastDone < 0) return stages[0].id;

  const next = stages.slice(lastDone + 1).find((stage) => stage.state === "upcoming");

  return (next ?? stages[lastDone]).id;
}

// The stage of `timeline` to show: the one the engineer picked (`manualStageId`), if it has it,
// else the one it opens on. Null without a stage.
export function inspectedStage(timeline, manualStageId = null) {
  const stages = timeline?.stages ?? [];
  const byId = (id) => stages.find((stage) => stage.id === id);

  return byId(manualStageId) ?? byId(timeline?.defaultStageId) ?? stages[0] ?? null;
}

// `asksAt` is the stage that says what `liveRun` asks the engineer, or null: the agent stands
// still until it is answered, so the item opens there, whatever else failed.
function timelineOf(stages, liveRun = null) {
  const asked = runAttentionReason(liveRun);
  const asking = asked && stages.find((s) => s.state === "attention" && s.headline === asked);
  const asksAt = asking?.id ?? null;

  return {
    asksAt,
    defaultStageId: asksAt ?? defaultStageForTimeline(stages),
    needsAttention: stages.some((s) => s.state === "attention" || s.state === "failed"),
    isActive: stages.some((s) => s.state === "active"),
    stages: stages.map((stage) => ({ subline: "", preview: "", ...stage })),
  };
}

// ---------------------------------------------------------------------------
// Track A — GitHub Issue Lifecycle (Triage -> Plan -> Implement -> Open PR -> Review & CI -> Merge)
// ---------------------------------------------------------------------------

function buildIssueTriageStage(hubItem, started, nowMs) {
  const ai = hubItem?.aiEvaluation ?? null;
  let state;
  let headline;
  if (hubItem?.aiEvaluating) {
    state = "active";
    headline = "Evaluating issue against codebase…";
  } else if (ai?.relevance === "possiblyFixed" || ai?.relevance === "irrelevant") {
    state = started ? "done" : "attention";
    headline =
      ai.relevance === "possiblyFixed"
        ? "May already be fixed in codebase"
        : "Flagged as stale or irrelevant";
  } else if (started) {
    state = "done";
    headline = !ai
      ? "Triaged"
      : ai.relevance === "needsRescoping"
        ? "Triaged · Needs rescoping"
        : "Triaged · Relevant";
  } else if (hubItem?.aiEvalError && !ai) {
    state = "attention";
    headline = "AI evaluation failed";
  } else if (blockerOf(hubItem)) {
    // Blocked (#296): not recommended to start, though it still can be.
    state = "upcoming";
    headline = blockerOf(hubItem).text;
  } else {
    state = "upcoming";
    headline = ai ? "Ready to plan or implement" : "Awaiting triage or launch";
  }

  return {
    id: "triage",
    title: "Triage",
    state,
    headline,
    subline: hubItem?.updatedAt ? `Updated ${formatAge(hubItem.updatedAt, nowMs)}` : "",
    preview: truncateText(
      ai?.summary || evalFailureSays(hubItem) || hubItem?.priorityReason || "",
      150,
    ),
  };
}

// How many issues of the plan behind issue `item` are still to publish, while no work on it began.
// The plan of a parent since closed is on one of its sub-issues, which has nothing to publish.
function issuesToPublish(item, pipeline, planSession, hasPr) {
  const main = primaryPublishedIssue(planSession);

  return pipeline || hasPr || main?.number !== item.number ? 0 : splitRemainder(planSession).length;
}

function buildIssuePlanStage(item, pipeline, planSession, liveRun, hasPr, nowMs) {
  const toPublish = issuesToPublish(item, pipeline, planSession, hasPr);
  const pipeStages = pipeline?.stages ?? [];
  const planStage = pipeStages.find(isPlanStageEntry) ?? null;
  const judgeStage = pipeStages.find(isPlanJudgeStageEntry) ?? null;
  const judging = judgeStage?.status === "running";
  const active = judging ? judgeStage : planStage;
  const inPlanPhase = isPlanningPhase(pipeline);
  const planDoc = pipeline?.plan ?? planSession?.document ?? null;
  const planJudge = pipeline?.planJudge ?? planSession?.judge ?? null;
  const proposalCount = planJudge?.proposals?.length ?? 0;
  const permOrQuestion = inPlanPhase ? runAttentionReason(liveRun) : null;

  let state = "upcoming";
  let headline = "Optional planning step";
  let subline = "";
  let preview = truncateText(planDoc?.summary ?? "", 140);

  if (pipeline?.status === "awaitingGate") {
    state = "attention";
    headline = "Plan Gate waiting for your approval";
    subline =
      proposalCount > 0
        ? `${countText(proposalCount, "judge proposal")} ready to review`
        : "Approve or revise";
  } else if (permOrQuestion) {
    state = "attention";
    headline = permOrQuestion;
    subline = runAgentSubline(liveRun, active, nowMs);
  } else if (pipeline?.status === "running" && inPlanPhase) {
    state = "active";
    headline = judging ? "Plan Judge critiquing plan…" : "Architect drafting plan…";
    subline = runAgentSubline(liveRun, active, nowMs);
  } else if (pipeline?.status === "failed" && inPlanPhase) {
    const failed = judgeStage?.status === "failed" ? judgeStage : planStage;
    state = "failed";
    headline = `${failed?.label ?? "Plan"} failed`;
    preview = truncateText(failed?.error ?? "Stage failed", 140);
  } else if (pipeline?.status === "stopped" && inPlanPhase) {
    state = "attention";
    headline = "Planning stopped";
  } else if ((planStage || judgeStage) && (planDoc || !inPlanPhase)) {
    state = "done";
    headline = "Architecture plan approved";
  } else if (planSession) {
    const running = Boolean(planSession.activeRunId) || planSession.status === "running";
    if (running) {
      state = "active";
      headline =
        planSession.activeRole === "judge" ? "Plan Judge reviewing…" : "Planner drafting spec…";
      subline = planSession.live?.activity ?? "";
    } else if (planSession.lastError) {
      state = "failed";
      headline = "Planning turn failed";
      preview = truncateText(planSession.lastError, 140);
    } else if (toPublish > 0) {
      state = "attention";
      headline = `${countText(toPublish, "issue")} still to publish`;
    } else if (planSession.status === "published" || pipeline) {
      state = "done";
      headline = "Plan finalized";
    } else if (isPlanReadyToPublish(planSession)) {
      state = "attention";
      headline = "Plan ready to launch";
    } else {
      state = "attention";
      headline = `Planning session ${planSession.id} (${planStatusLabel(planSession.status)})`;
    }
  } else if (pipeline || item.linkedPrItem) {
    state = "skipped";
    headline = pipeline
      ? `Skipped (${laneLabel(pipeline.lane)} lane)`
      : "Skipped (PR already open)";
  }

  return {
    id: "plan",
    title: "Plan",
    state,
    headline,
    subline,
    preview,
  };
}

// The stage that writes, of the lane of `item`: an issue's Build, or a pull request's Fix.
function buildIssueImplementStage(item, hasPr, postFix, nowMs) {
  const { pipeline = null, thread = null, liveRun = null, isAnswered = false } = item;
  const stages = pipeline?.stages ?? [];
  const currentStage = stages[pipeline?.currentStage ?? 0] ?? null;
  const inPlanPhase = isPlanningPhase(pipeline);
  const threadState = effectiveThreadState(thread, pipeline);
  const isFollowUpLive =
    Boolean(liveRun && isLive(liveRun)) && !postFix.live && pipeline?.status !== "running";
  const isAtWork = pipeline?.status === "running" || isAnswered;
  const permOrQuestion = runAttentionReason(liveRun);

  let state = "upcoming";
  let headline = "Not started yet";
  let subline = "";
  let preview = "";

  if (!pipeline) {
    if (hasPr) {
      state = "done";
      headline = "Implemented in linked PR";
    }
  } else if (inPlanPhase) {
    state = "upcoming";
    // A lane that stopped or failed while it planned waits for no plan: nothing reaches here
    // until it is retried (issue #359).
    headline =
      pipeline.status === "stopped" || pipeline.status === "failed"
        ? `Not reached: planning ${pipeline.status}`
        : "Waiting for approved plan";
  } else if (pipeline.status === "failed") {
    const failed = stages.find((st) => st.status === "failed") ?? currentStage;
    state = "failed";
    headline = `${failed?.label ?? "Implementation"} failed`;
    preview = truncateText(failed?.error ?? "Stage did not complete cleanly", 140);
  } else if (pipeline.status === "needsDecision" && !isAnswered) {
    state = "attention";
    headline = "Agent needs your decision";
    preview = truncateText(pipeline.decision?.reason ?? "Answer question to continue", 140);
  } else if (permOrQuestion && (isAtWork || !hasPr)) {
    state = "attention";
    headline = permOrQuestion;
    subline = runAgentSubline(liveRun, currentStage, nowMs);
  } else if (isAtWork || (isFollowUpLive && !hasPr)) {
    state = "active";
    headline = isFollowUpLive
      ? "Running follow-up turn…"
      : currentStage
        ? `${currentStage.label} (${(pipeline.currentStage ?? 0) + 1}/${stages.length})`
        : "Implementing issue…";
    subline = runAgentSubline(liveRun, currentStage, nowMs);
  } else if (pipeline.status === "stopped") {
    state = "attention";
    headline = "Implementation stopped";
  } else if (!hasPr && threadState === "applied") {
    state = "done";
    headline = "Applied directly to local working tree";
  } else {
    state = "done";
    headline = !hasPr
      ? "Implementation ready in isolated worktree"
      : keepsUnpushed(thread)
        ? "Implemented · commits not pushed"
        : "Implemented & pushed to PR";
    if (thread?.branch) subline = thread.branch;
  }

  return {
    id: "implement",
    title: "Implement",
    state,
    headline,
    subline,
    preview,
  };
}

function buildIssueOpenPrStage(item, pipeline, thread, hasPr, implState, postFix, nowMs) {
  const prItem = item.linkedPrItem ?? null;
  const pr = pullRequestFacts(prItem, effectivePullRequest(thread, pipeline));
  const name = `PR #${prItem?.number ?? item.hubItem?.linkedPr?.number ?? pr.number ?? ""}`;
  const threadState = effectiveThreadState(thread, pipeline);

  let state = "upcoming";
  let headline = "Open draft PR when code is ready";
  let subline = "";

  if (hasPr) {
    state = "done";
    headline = pr.merged
      ? `${name} merged`
      : pr.closed
        ? `${name} closed`
        : pr.draft
          ? `Draft ${name} opened`
          : `${name} open`;
    if (prItem?.headRef && prItem?.baseRef) subline = `${prItem.headRef} → ${prItem.baseRef}`;
    else if (thread?.branch) subline = thread.branch;
  } else if (threadState === "applied") {
    state = "skipped";
    headline = "Skipped (applied locally)";
  } else if (threadState === "discarded") {
    state = "skipped";
    headline = "Worktree discarded";
  } else if (
    implState !== "done" &&
    (pipeline?.status === "stopped" || pipeline?.status === "failed")
  ) {
    // A lane that ended before its code was ready opens nothing until it is retried, as its
    // Build stage says when it ended while it planned (issue #376).
    headline = `Not reached: the lane ${pipeline.status}`;
  } else if (implState === "done") {
    if (postFix.live) {
      state = "active";
      headline = "Running pre-PR peer review…";
      subline = runAgentSubline(item.liveRun, null, nowMs);
    } else if (postFix.failed) {
      state = "failed";
      headline = "Pre-PR review failed";
    } else if (postFix.stopped) {
      state = "attention";
      headline = "Pre-PR review stopped";
    } else if (postFix.findings > 0) {
      state = "attention";
      headline = `Pre-PR review found ${countText(postFix.findings, "issue")}`;
    } else {
      state = "attention";
      const asks = autopilotAsksWhy(pipeline);
      headline = asks ? `Autopilot stopped to ask you: ${asks}` : "Ready to open draft PR";
      subline = thread?.branch ? `Branch ${thread.branch}` : "Structured PR description ready";
    }
  }

  return {
    id: "open_pr",
    title: "Open PR",
    state,
    headline,
    subline,
  };
}

function buildIssueTimeline(item, nowMs, { discarded = null } = {}) {
  // A lane discarded leaves nothing of it to go on with: the issue reads as not started.
  if (isItemLaneDiscarded(item)) {
    return buildIssueTimeline({ ...item, pipeline: null, thread: null, liveRun: null }, nowMs, {
      discarded: item.pipeline,
    });
  }

  const hubItem = item.hubItem ?? null;
  const prItem = item.linkedPrItem ?? null;
  const pipeline = item.pipeline ?? null;
  const prPipeline = item.prReviewPipeline ?? null;
  const thread = item.thread ?? null;
  const planSession = item.plan ?? null;
  const liveRun = item.liveRun ?? null;
  const postFix = summarizePostFixReview(item.postFixReview);
  const pr = effectivePullRequest(thread, pipeline);
  const hasPr = Boolean(prItem || pr || hubItem?.linkedPr);
  const threadState = effectiveThreadState(thread, pipeline);

  const skippedByLocalEnd = !hasPr && (threadState === "applied" || threadState === "discarded");

  const triage = buildIssueTriageStage(hubItem, Boolean(pipeline || hasPr || planSession), nowMs);
  const plan = buildIssuePlanStage(item, pipeline, planSession, liveRun, hasPr, nowMs);
  const what = discarded ? `(${laneLabel(discarded.lane)} lane, ${discarded.id})` : "";
  if (discarded && isPlanningPhase(discarded) && plan.state === "upcoming") {
    plan.headline = `Plan discarded ${what}`;
  }

  const implement = buildIssueImplementStage(item, hasPr, postFix, nowMs);
  if (discarded && !isPlanningPhase(discarded) && implement.state === "upcoming") {
    implement.headline = `Build discarded ${what}`;
  }

  const openPr = buildIssueOpenPrStage(
    item,
    pipeline,
    thread,
    hasPr,
    implement.state,
    postFix,
    nowMs,
  );
  const prThread = item.prThread ?? thread;

  // The thread that built the issue speaks for the pull request only when that is the one it
  // opened: the Hub links an issue to any pull request that names it.
  const ownPr = !prItem || (pr && Number(prNumberOf(pr.url)) === prItem.number);
  const prPostFix = item.prPostFixReview
    ? summarizePostFixReview(item.prPostFixReview)
    : ownPr
      ? postFix
      : summarizePostFixReview(null);
  const reviewCi = buildReviewAndCiStage({
    lane: ownPr ? [pipeline] : [],
    workAt: Math.max(ownPr ? (item.workAt ?? 0) : 0, item.prWorkAt ?? 0),
    prItem,
    prPipeline,
    ownerPipeline: pipeline,
    submittedPrReview: item.submittedPrReview ?? null,
    thread: prThread,
    liveRun,
    postFix: prPostFix,
    hasPr,
    skippedByLocalEnd,
    nowMs,
  });
  const merge = buildMergeStage({
    prItem,
    ownerPipeline: pipeline,
    thread: prThread,
    reviewCiNext: reviewCi.next,
    isReviewLive: reviewCi.review?.state === "live",
    hasPr,
    skippedByLocalEnd,
  });

  return timelineOf([triage, plan, implement, openPr, reviewCi, merge], liveRun);
}

// ---------------------------------------------------------------------------
// Track B — Standalone / Child Pull Request Lifecycle (PR Context -> Review & CI -> Merge)
// ---------------------------------------------------------------------------

// Whether the fix of `item`, a pull request still open, was discarded with work GitHub never got:
// it stopped or failed, or its commits were not pushed. The pull request stands as before it.
export function isFixDropped({ pipeline, thread, hubItem }) {
  if (!pipeline?.writablePr || effectiveThreadState(thread, pipeline) !== "discarded") return false;

  const pr = effectivePullRequest(thread, pipeline);
  if (isPipelineActive(pipeline) || !pullRequestFacts(hubItem, pr).open) return false;

  return pipeline.status !== "completed" || unpushedState(pr, thread?.tip, hubItem) !== "none";
}

function buildPrTimeline(item, nowMs) {
  const prItem = item.hubItem ?? null;
  const pipeline = item.pipeline ?? null;
  const thread = item.thread ?? null;
  const liveRun = item.liveRun ?? null;
  const postFix = summarizePostFixReview(item.postFixReview);
  const isWritableFix = Boolean(pipeline?.writablePr);
  const isDropped = isFixDropped(item);

  const branches =
    prItem?.headRef && prItem?.baseRef ? `${prItem.headRef} → ${prItem.baseRef}` : "";
  const name = `PR #${item.number}`;
  const triageStage = {
    id: "triage",
    title: "PR Context",
    state: "done",
    headline: prItem?.endedAs
      ? `${name} · ${closedWords(prItem)}`
      : prItem?.isDraft
        ? `Draft ${name} open`
        : `${name} open`,
    subline: [branches, prItem?.author ? `by @${authorOf(prItem)}` : ""]
      .filter(Boolean)
      .join(" · "),
    preview: truncateText(prItem?.aiEvaluation?.summary || prItem?.priorityReason || "", 140),
  };

  const stages = [triageStage];

  if (isWritableFix) {
    const fixStage = buildIssueImplementStage(item, true, postFix, nowMs);
    fixStage.id = "fix";
    fixStage.title = "Fix PR";
    // A Hard fix that stopped or failed while it planned ended on this stage, the pull
    // request's one stage of its lane: not one it never reached.
    if (isPlanningPhase(pipeline) && ["stopped", "failed"].includes(pipeline.status)) {
      const failed = pipeline.status === "failed";
      fixStage.state = failed ? "failed" : "attention";
      fixStage.headline = failed ? "Planning failed" : "Planning stopped";
    }

    if (isDropped) {
      Object.assign(fixStage, { state: "skipped", headline: "Fix discarded", preview: "" });
    }

    stages.push(fixStage);
  }

  const reviewCi = buildReviewAndCiStage({
    prItem,
    prPipeline: isWritableFix ? item.prReviewPipeline : pipeline,
    ownerPipeline: isWritableFix && !isDropped ? pipeline : null,
    submittedPrReview:
      item.submittedPrReview ??
      item.prReviewPipeline?.prReviewSubmitted ??
      pipeline?.prReviewSubmitted ??
      null,
    thread,
    liveRun,
    postFix,
    hasPr: true,
    skippedByLocalEnd: false,
    nowMs,
    lane: isWritableFix ? [pipeline] : [],
    workAt: item.workAt ?? 0,
    unpushedFix: item.unpushedFix ?? null,
  });
  const merge = buildMergeStage({
    prItem,
    ownerPipeline: pipeline,
    thread,
    reviewCiNext: reviewCi.next,
    isReviewLive: reviewCi.review?.state === "live",
    hasPr: true,
    skippedByLocalEnd: false,
    // As the Merge stage's dock merges by the work (hub-stages.js, `availableEmbeddedKeyForStage`).
    mergesHere: Boolean((item.isActiveRepo && prMergeKey(item)) || elsewhereMergeId(item)),
  });
  stages.push(reviewCi, merge);

  return timelineOf(stages, liveRun);
}

// ---------------------------------------------------------------------------
// Track C — Draft Planning Session Lifecycle (Draft & Refine -> Sub-Issues & Export -> Launch)
// ---------------------------------------------------------------------------

function buildPlanTimeline(item) {
  const plan = item.plan;
  const running = Boolean(plan?.activeRunId) || plan?.status === "running";
  const ready = isPlanReadyToPublish(plan);
  const publishedCount = plan?.publishedIssues?.length ?? 0;
  const published = plan?.status === "published" || publishedCount > 0;
  const doc = plan?.document ?? null;
  const subCount = plan?.subIssues?.length ?? 0;

  let draftState = "attention";
  let draftHeadline = "Draft your architecture plan";
  if (running) {
    draftState = "active";
    draftHeadline = plan.activeRole === "judge" ? "Plan Judge critiquing…" : "Planner drafting…";
  } else if (plan?.lastError) {
    draftState = "failed";
    draftHeadline = "Planning run failed";
  } else if (ready || published) {
    draftState = "done";
    draftHeadline = "Architecture spec drafted";
  }

  const draftStage = {
    id: "plan",
    title: "Draft & Refine",
    state: draftState,
    headline: draftHeadline,
    subline: running ? (plan.live?.activity ?? "") : plan?.agent ? plannedBy(plan) : "",
    preview: truncateText(plan?.lastError || doc?.summary || plan?.goal || "", 140),
  };

  const publishStage = {
    id: "publish",
    title: "Sub-Issues & Export",
    state: published ? "done" : ready && !running ? "attention" : "upcoming",
    headline: published
      ? publishedCount > 0
        ? `Published ${countText(publishedCount, "GitHub issue")}`
        : "Published to GitHub"
      : ready
        ? subCount > 0
          ? `${subCount} sub-issues ready to publish`
          : "Ready to publish or export to docs/plans/"
        : "Complete draft before publishing",
  };

  const launchStage = {
    id: "launch",
    title: "Launch",
    state: published && !running ? "attention" : "upcoming",
    headline: published ? "Ready to launch implementation" : "Starts once published",
  };

  return timelineOf([draftStage, publishStage, launchStage]);
}

// ---------------------------------------------------------------------------
// Track D — Standalone Local Thread & Open Margin Notes
// ---------------------------------------------------------------------------

function buildThreadTimeline(item, nowMs) {
  const thread = item.thread ?? null;
  const review = summarizePostFixReview(item.postFixReview);

  // A reviewer at work is the Review stage's, not the run it reviews come alive again.
  const reviewer =
    item.postFixReview?.stages?.some((stage) => stage.id === item.liveRun?.id) && item.latestRun
      ? item.liveRun
      : null;
  const run = (reviewer ? null : item.liveRun) ?? item.latestRun ?? null;
  const reviewerWaits = runAttentionReason(reviewer);
  const pr = thread?.pullRequest ?? null;
  const isLiveRun = Boolean(run && isLive(run));
  const permOrQuestion = runAttentionReason(run);
  const cancelledOrUnfinished =
    run &&
    !isLiveRun &&
    // The thread went on since: its pull request, or what was applied, has the next step.
    !pr &&
    thread?.state !== "applied" &&
    (run.status === "unfinished" ||
      (run.status === "ended" && (endReason(run) ?? "end_turn") !== "end_turn"));

  let runState = "done";
  let runHeadline = run?.readOnly ? "Read-only ask answered" : "Changes ready in worktree";
  if (permOrQuestion) {
    runState = "attention";
    runHeadline = permOrQuestion;
  } else if (isLiveRun) {
    runState = "active";
    runHeadline = "Agent working…";
  } else if (run?.status === "failed") {
    runState = "failed";
    runHeadline = "Run failed";
  } else if (cancelledOrUnfinished) {
    runState = "attention";
    runHeadline = run.status === "unfinished" ? "Run interrupted" : "Run stopped";
  }

  const failureDetail = run && Array.isArray(run.entries) ? runFailure(run) : run?.problem;
  const runStage = {
    id: "run",
    title: run?.readOnly ? "Ask" : "Run",
    state: runState,
    headline: runHeadline,
    subline: runAgentSubline(run, null, nowMs),
    preview: truncateText(failureDetail ?? "", 140),
  };

  if (run?.readOnly || thread?.mode === "read") return timelineOf([runStage]);

  let peerState = "upcoming";
  let peerHeadline = "Optional peer review";
  if (reviewerWaits) {
    peerState = "attention";
    peerHeadline = reviewerWaits;
  } else if (review.live) {
    peerState = "active";
    peerHeadline = "Peer reviewers auditing changes…";
  } else if (review.failed) {
    peerState = "failed";
    peerHeadline = "Peer review failed";
  } else if (review.stopped) {
    peerState = "attention";
    peerHeadline = "Peer review stopped";
  } else if (review.findings > 0) {
    peerState = "attention";
    peerHeadline = `${countText(review.findings, "finding")} to address`;
  } else if (item.postFixReview) {
    peerState = "done";
    peerHeadline = review.label || "Peer review clean";
  } else if (thread?.state === "applied" || pr) {
    peerState = "skipped";
    peerHeadline = "Skipped";
  }

  const peerStage = {
    id: "peer_review",
    title: "Peer Review",
    state: peerState,
    headline: peerHeadline,
  };

  const hasChanges = Boolean(thread && (!thread.fork || !thread.tip || thread.tip !== thread.fork));
  let finishState = "upcoming";
  let finishHeadline = "Apply locally or open PR";
  if (keepsUnpushed(thread)) {
    finishState = "attention";
    finishHeadline = `PR #${prNumberOf(pr.url) ?? ""} ${pr.state} with commits not pushed`;
  } else if (pr?.state === "merged" || thread?.state === "applied") {
    finishState = "done";
    finishHeadline = pr?.state === "merged" ? "PR merged" : "Applied to working tree";
  } else if (pr?.state === "closed") {
    finishState = "failed";
    finishHeadline = `PR #${prNumberOf(pr.url) ?? ""} closed on GitHub`;
  } else if (pr?.state === "open") {
    finishState = "attention";
    finishHeadline = `PR #${prNumberOf(pr.url) ?? ""} open`;
  } else if (thread?.state === "discarded") {
    finishState = "skipped";
    finishHeadline = "Discarded";
  } else if (runState === "done" && !reviewer) {
    if (hasChanges) {
      finishState = "attention";
      finishHeadline = "Ready to apply or open PR";
    } else {
      finishState = "upcoming";
      finishHeadline = thread ? "No committed changes yet" : "Loading worktree state…";
    }
  }

  const finishStage = {
    id: "apply_or_pr",
    title: "Apply / Open PR",
    state: finishState,
    headline: finishHeadline,
    subline: thread?.branch ?? "",
  };

  return timelineOf([runStage, peerStage, finishStage]);
}

function buildOpenNotesTimeline(item) {
  const count = item.openNotes?.length ?? 0;

  return timelineOf([
    {
      id: "notes",
      title: "Open Margin Notes",
      state: count > 0 ? "attention" : "done",
      headline: `${countText(count, "unsent margin note")} ready`,
      subline: "Review notes and send to an agent in an isolated worktree",
      preview: truncateText(item.openNotes?.[0]?.body ?? "", 140),
    },
  ]);
}

// The timeline of `item`, whatever its kind.
export function buildItemTimeline(item, { nowMs = Date.now() } = {}) {
  if (!item) return null;
  switch (item.kind) {
    case "issue":
      return buildIssueTimeline(item, nowMs);
    case "pr":
      return buildPrTimeline(item, nowMs);
    case "plan":
      return buildPlanTimeline(item);
    case "thread":
      return buildThreadTimeline(item, nowMs);
    case "open-notes":
      return buildOpenNotesTimeline(item);
    default:
      return null;
  }
}
