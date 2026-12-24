// The last two stages of an issue's and of a pull request's timeline: Review & CI, and Merge.

import { checksRanOn, isConflictingPr, summarizePrReadiness, unpushedState } from "./hub.js";
import { isLive } from "./run.js";
import { isFailingCheck, prNumberOf } from "./runs-overview.js";
import { reviewStanding, evaluatePostedPrReview } from "./review-standing.js";
import { effectivePullRequest } from "./pipeline-rules.js";
import {
  truncateText,
  mapReadinessTone,
  runAgentSubline,
  runAttentionReason,
} from "./timeline-parts.js";

export function buildReviewAndCiStage({
  prItem,
  prPipeline,
  ownerPipeline,
  submittedPrReview = null,
  thread,
  liveRun,
  postFix,
  hasPr,
  skippedByLocalEnd,
  nowMs,
  // The pipelines whose own review stage counts as a review in the lane, and the number of
  // the last run that could change the work (`reviewStanding`).
  lane = [],
  workAt = 0,
  // A fix of another pipeline of the pull request that is not pushed (`unpushedFixOf` in
  // hub-model.js), which `thread` does not show.
  unpushedFix = null,
}) {
  const pr = effectivePullRequest(thread, ownerPipeline);
  const prNumber = prItem?.number ?? (pr ? Number(prNumberOf(pr.url)) || null : null);
  const prOpen = prItem ? true : pr?.state === "open";
  const prMerged = !prItem && pr?.state === "merged";
  const prClosed = !prItem && pr?.state === "closed";
  const prDraft = prItem ? Boolean(prItem.isDraft) : pr ? pr.isDraft !== false : false;
  const threadMatchesPr =
    pr?.state === "open" && (!prNumber || Number(prNumberOf(pr.url)) === prNumber);
  // Commits made on a head the pull request has moved on from are no push (`unpushedState`;
  // `hasUnpushedCommits` of another repository's pipeline says so already).
  const ahead = Boolean(
    prOpen &&
    ((threadMatchesPr && unpushedState(pr, thread?.tip, prItem) === "push") ||
      pr?.hasUnpushedCommits),
  );

  // Another pipeline's fix that may still be pushed; one out of date leads nothing.
  const fixToPush = unpushedFix && !unpushedFix.outdated ? unpushedFix : null;
  const readiness = prItem ? summarizePrReadiness(prItem) : null;
  const hasConflicts = isConflictingPr(prItem);

  // Just pushed to or marked ready: the checks the Hub holds are of before.
  const settling = Boolean(prItem?.settling);
  const hasFailingCi =
    !settling && (prItem?.checksState === "failing" || (prItem?.checks ?? []).some(isFailingCheck));
  const hasActionCi = !settling && (readiness?.counts.action ?? 0) > 0;
  const hasRunningCi =
    settling || prItem?.checksState === "pending" || (readiness?.counts.running ?? 0) > 0;

  // Most repositories run CI on drafts: once a check ran, marking it ready starts none.
  const draftCiRan = checksRanOn(prItem);
  const readyAsk = draftCiRan
    ? "Marking it ready does not review"
    : "Marking it ready starts CI; it does not review";
  const prReviewLive = Boolean(
    prPipeline && (prPipeline.status === "running" || prPipeline.status === "awaitingGate"),
  );
  const isFollowUpLive =
    Boolean(liveRun && isLive(liveRun)) &&
    !prReviewLive &&
    !postFix.live &&
    hasPr &&
    ownerPipeline?.status !== "running";
  const permOrQuestion =
    hasPr && ownerPipeline?.status !== "running" ? runAttentionReason(liveRun) : null;
  const prReviewFailed = prPipeline?.status === "failed";
  const prReviewStopped = prPipeline?.status === "stopped";
  const prReviewNeedsDecision = prPipeline?.status === "needsDecision";
  const prReviewUnposted = Boolean(
    prPipeline &&
    prPipeline.kind !== "issue" &&
    !prPipeline.writablePr &&
    prPipeline.status === "completed" &&
    !prPipeline.prReviewSubmitted,
  );
  const fixPipeline = ownerPipeline?.writablePr
    ? ownerPipeline
    : prPipeline?.writablePr
      ? prPipeline
      : null;
  const reviewSubmitted =
    submittedPrReview ?? prPipeline?.prReviewSubmitted ?? ownerPipeline?.prReviewSubmitted ?? null;
  const fixNewerThanReview = Boolean(
    fixPipeline &&
    (!prPipeline ||
      prPipeline === fixPipeline ||
      (fixPipeline.createdAt ?? 0) >= (prPipeline.createdAt ?? 0)),
  );
  const posted = evaluatePostedPrReview({
    reviewSubmitted,
    fixPipeline,
    thread,
    prItem,
    pr,
    ahead,
  });
  const {
    fixedAfterReview,
    fixSuppressesChangesRequested,
    reviewClearedWithoutFix,
    postedUnfixedFindingsCount,
    changesRequestedLocally,
  } = posted;
  const ownerFixIncomplete = Boolean(
    ownerPipeline?.writablePr && ownerPipeline.status !== "completed",
  );
  const olderReadOnlyReview = Boolean(
    ownerPipeline?.writablePr && prPipeline && !prPipeline.writablePr && fixNewerThanReview,
  );

  // Failing checks or conflicts come before what a review of the pull request left to do (a
  // failed or stopped one to run again, a finished one to post): the fix changes the code
  // that review read. Commits not pushed come first still, as they may be the fix.
  const checksLead = prOpen && !ahead && !fixToPush && (hasConflicts || hasFailingCi);
  const standing = reviewStanding({
    postFix,
    lane,
    reader: prPipeline,
    submitted: reviewSubmitted,
    posted,
    prItem,
    workAt,
    fixNewer: Boolean(
      fixPipeline && prPipeline && prPipeline !== fixPipeline && fixNewerThanReview,
    ),
  });

  // What the review found counts until the work is changed: after that it is of before.
  const foundHere = postFix.findings > 0 && !(postFix.done && workAt > postFix.at);

  const chips = [];
  if (readiness) {
    const showPostedChip = Boolean(reviewSubmitted && readiness.review.label === "Not reviewed");
    chips.push({
      label: showPostedChip
        ? fixedAfterReview
          ? "Review: Fixes pushed"
          : postedUnfixedFindingsCount > 0
            ? `Review: ${postedUnfixedFindingsCount} ${postedUnfixedFindingsCount === 1 ? "finding" : "findings"}`
            : changesRequestedLocally
              ? "Review: Changes requested"
              : "Review: Posted"
        : `Review: ${readiness.review.label}`,
      tone: showPostedChip
        ? fixedAfterReview || reviewClearedWithoutFix
          ? "ok"
          : "warn"
        : mapReadinessTone(readiness.review.tone),
    });
    chips.push({
      label: `CI: ${readiness.failures.label}`,
      tone: mapReadinessTone(readiness.failures.tone),
    });
    if (readiness.counts.total > 0) {
      chips.push({
        label: `Tests: ${readiness.tests.label}`,
        tone: mapReadinessTone(readiness.tests.tone),
      });
    }
  }

  if (ahead) chips.push({ label: "Unpushed commits", tone: "warn" });
  if (hasConflicts) chips.push({ label: "Merge conflicts", tone: "bad" });

  let state = "upcoming";
  let headline = "Waiting for pull request";
  let subline = "";
  let preview = "";
  let actionHint = "";

  // Failed for what GitHub says of the pull request, not for a run of Postil's.
  let byChecks = false;

  // What the stage waits for, which every dock of the pull request leads with: "respond" to a
  // run that asks, "work" while a run changes it, "wait" for a review or the checks, "push",
  // "review", "fix" for what a review found, "submit" a review, "fix-ci", "checks", "ready"
  // to mark the draft ready, and "merge". Null when the pull request is not open.
  let next = null;

  if (skippedByLocalEnd && !hasPr) {
    state = "skipped";
    headline = "Skipped";
  } else if (hasPr) {
    if (prMerged) {
      state = "done";
      headline = "Reviewed & checks passed";
    } else if (prClosed) {
      state = "done";
      headline = "PR closed on GitHub";
    } else if (permOrQuestion) {
      state = "attention";
      next = "respond";
      headline = permOrQuestion;
      subline = runAgentSubline(liveRun, null, nowMs);
      actionHint = "Respond Now →";
    } else if (isFollowUpLive) {
      state = "active";
      next = "work";
      headline = "Applying PR follow-up fixes…";
      subline = runAgentSubline(liveRun, null, nowMs);
    } else if (prReviewLive) {
      const stage = prPipeline.stages?.[prPipeline.currentStage ?? 0] ?? null;
      state = prPipeline.status === "awaitingGate" ? "attention" : "active";
      next = state === "attention" ? "respond" : prPipeline.writablePr ? "work" : "wait";
      headline =
        prPipeline.status === "awaitingGate"
          ? "Fix PR Plan Gate awaiting approval"
          : prPipeline.writablePr
            ? `Fixing PR · ${stage?.label ?? "Implementer"}…`
            : `${stage?.label ?? "Reviewing PR"}…`;
      subline = runAgentSubline(liveRun, stage, nowMs);
      if (state === "attention") actionHint = "Approve Plan →";
    } else if (postFix.live) {
      state = "active";
      next = "wait";
      headline = "Running final pre-push review…";
      subline = runAgentSubline(liveRun, null, nowMs);
    } else if (ownerFixIncomplete) {
      state = "upcoming";
      next = "work";
      headline =
        ownerPipeline.status === "running"
          ? "Waiting for fixes to finish"
          : "Fix PR needs attention";
    } else if (ahead && olderReadOnlyReview) {
      state = "attention";
      next = "push";
      headline = "Unpushed fixes ready to push";
      actionHint = "Review & Push Updates →";
    } else if (fixToPush && !ahead) {
      state = "attention";
      next = "push";
      headline = `A fix by ${fixToPush.agent || "an agent"} is not pushed yet`;
      subline = "Its commits wait in the fix's own thread";
      actionHint = "Open the Fix →";
    } else if (prReviewFailed && !olderReadOnlyReview && !checksLead) {
      const failed = prPipeline.stages?.find((st) => st.status === "failed");
      state = "failed";
      next = "review";
      headline = `${failed?.label ?? "PR review"} failed`;
      preview = truncateText(failed?.error ?? "Retry PR review", 140);
      actionHint = "Retry Review →";
    } else if (prReviewNeedsDecision && !olderReadOnlyReview) {
      state = "attention";
      next = "respond";
      headline = "PR review needs your decision";
      preview = truncateText(prPipeline.decision?.reason ?? "", 140);
      actionHint = "Answer Decision →";
    } else if (prReviewStopped && !olderReadOnlyReview && !checksLead) {
      state = "attention";
      next = "review";
      headline = "PR review stopped";
      actionHint = "Retry Review →";
    } else if (postFix.failed) {
      state = "failed";
      next = "review";
      headline = "Final review failed";
      actionHint = "Inspect or Re-run Review →";
    } else if (postFix.stopped) {
      state = "attention";
      next = "review";
      headline = "Final review stopped";
      actionHint = "Re-run Review or Push →";
    } else if (foundHere) {
      state = "attention";
      next = "fix";
      headline = `Final review found ${postFix.findings} ${postFix.findings === 1 ? "issue" : "issues"}`;
      actionHint = "Fix Findings →";
    } else if (prReviewUnposted && !olderReadOnlyReview && !checksLead) {
      const n = prPipeline.findings?.length ?? 0;
      state = "attention";
      next = "submit";
      headline =
        n > 0
          ? `PR review ready · ${n} ${n === 1 ? "finding" : "findings"}`
          : "PR review clean · ready to submit";
      actionHint = "Submit PR Review →";
    } else if (ahead) {
      state = "attention";
      next = "push";
      headline = "Unpushed fixes ready to push";
      actionHint = "Review & Push Updates →";
    } else if (hasConflicts && hasFailingCi) {
      state = "failed";
      byChecks = true;
      next = "fix-ci";
      headline = "Merge conflicts & failing CI";
      preview = truncateText(prItem?.ciFailureExcerpt ?? "", 140);

      // The conflicts alone: fixing the checks is the step after, on the merged branch.
      actionHint = "Resolve Conflicts →";
    } else if (hasConflicts) {
      state = "failed";
      byChecks = true;
      next = "fix-ci";
      headline = "Merge conflicts with base branch";
      actionHint = "Resolve Conflicts →";
    } else if (hasFailingCi) {
      state = "failed";
      byChecks = true;
      next = "fix-ci";
      headline = `CI failing (${readiness?.failures.detail || "check logs"})`;
      preview = truncateText(prItem?.ciFailureExcerpt ?? "", 140);
      actionHint = "Fix Failing CI →";
    } else if (hasActionCi) {
      state = "attention";
      next = "checks";
      headline = `CI requires action (${readiness?.failures.detail || "approval needed"})`;
      actionHint = "Inspect CI Checks →";
    } else if (prItem?.reviewDecision === "CHANGES_REQUESTED" && !fixSuppressesChangesRequested) {
      state = "attention";
      next = "fix";
      headline = "Changes requested on GitHub";
      actionHint = "Address PR Comments →";
    } else if (postedUnfixedFindingsCount > 0) {
      state = "attention";
      next = "fix";
      headline = `Review posted · ${postedUnfixedFindingsCount} ${postedUnfixedFindingsCount === 1 ? "finding" : "findings"} to address`;
      actionHint = "Fix PR →";
    } else if (prDraft && standing.state === "done") {
      state = "attention";
      next = "ready";
      headline = draftCiRan
        ? "Draft PR reviewed · its checks ran · mark it ready"
        : "Draft PR reviewed · mark ready to start CI";
      subline = "Marking it ready promotes the draft on GitHub";
      actionHint = draftCiRan ? "Mark ready →" : "Mark ready (starts CI) →";
    } else if (prDraft && standing.state === "open") {
      // A review of the pull request that was not posted, behind a fix of before it.
      state = "attention";
      next = "fix";
      headline = "Draft PR reviewed · its findings are open";
      subline = readyAsk;
      actionHint = "See the Findings →";
    } else if (prDraft && standing.state === "stale") {
      state = "attention";
      next = "review";
      headline = "Draft PR · reviewed before the last commits";
      subline = draftCiRan
        ? "Review the new commits; marking it ready does not review"
        : "Review the new commits; marking it ready starts CI and does not review";
      actionHint = "Review Again →";
    } else if (prDraft && standing.state === "lane") {
      state = "attention";
      next = "review";
      headline = "Draft PR open · reviewed in the lane only";
      subline = readyAsk;
      actionHint = "Review the Draft →";
    } else if (prDraft) {
      state = "attention";
      next = "review";
      headline = draftCiRan
        ? "Draft PR open · review it before marking it ready"
        : "Draft PR open · review before triggering CI";
      subline = readyAsk;
      actionHint = "Review the Draft →";
    } else if (hasRunningCi) {
      state = "active";
      next = "wait";
      headline = settling
        ? "Waiting for its CI checks"
        : `CI checks running (${readiness?.failures.detail || "in progress"})`;
    } else if (
      prOpen &&
      ((readiness?.counts.passed ?? 0) > 0 ||
        prItem?.reviewDecision === "APPROVED" ||
        fixedAfterReview ||
        reviewClearedWithoutFix)
    ) {
      // Its checks alone let it be merged, but the review step is done only once it was
      // reviewed, as the stage's own card says (#246).
      const reviewed =
        standing.state === "done" || fixedAfterReview || prItem?.reviewDecision === "APPROVED";
      state = reviewed ? "done" : "upcoming";
      next = "merge";
      headline = fixedAfterReview
        ? "Review posted & fixes pushed · ready to merge"
        : !reviewed
          ? [unreviewedSays(standing), readiness?.failures.detail].filter(Boolean).join(" · ")
          : (readiness?.counts.passed ?? 0) > 0
            ? `All clear · ${readiness.failures.detail}`
            : "Review approved · ready to merge";
      if (!reviewed) actionHint = "Review PR →";
    } else if (prOpen) {
      state = "upcoming";
      next = "review";
      headline = "Awaiting review or CI checks";
      actionHint = "Review PR →";
    }
  }

  return {
    id: "review_ci",
    title: "Review & CI",
    state,
    byChecks,
    // The pull request's checks fail, whatever the stage waits for first.
    checksFailing: Boolean(hasPr && prOpen && hasFailingCi),
    unpushedFix: hasPr && prOpen ? unpushedFix : null,
    next,
    review: standing,
    prState: !hasPr ? null : prMerged ? "merged" : prClosed ? "closed" : "open",
    ahead,
    headline,
    subline,
    chips,
    preview,
    actionHint,
    target: {
      kind: "review_ci",
      prNumber,
      prPipelineId: prPipeline?.id ?? null,
      threadId: thread?.id ?? ownerPipeline?.id ?? null,
    },
  };
}

// What the Review stage of a pull request that can be merged says of a review not done, as
// its card does (mark-ready.js, `saysOf`).
function unreviewedSays(standing) {
  if (standing.state === "stale") return "Reviewed before the last commits";
  if (standing.state === "lane") return "Reviewed in the lane only";
  if (standing.state !== "open") return "Not reviewed";
  if (standing.why === "changes") return "Changes requested";

  const found = standing.findings;

  return `${found} ${found === 1 ? "finding" : "findings"} open`;
}

// `mergesHere`: Postil's Merge is offered, as the work that opened the pull request can merge
// it; else it is merged on GitHub. An issue's own thread is that work when it holds the record.
export function buildMergeStage({
  prItem,
  ownerPipeline,
  thread,
  reviewCiNext,
  hasPr,
  skippedByLocalEnd,
  mergesHere = null,
}) {
  const pr = effectivePullRequest(thread, ownerPipeline);
  const prNumber = prItem?.number ?? (pr ? Number(prNumberOf(pr.url)) || null : null);
  const prMerged = !prItem && pr?.state === "merged";
  const prClosed = !prItem && pr?.state === "closed";
  const prDraft = prItem ? Boolean(prItem.isDraft) : pr ? pr.isDraft !== false : false;
  const prOpen = Boolean(prItem || pr?.state === "open");

  const chips = [];
  if (prNumber) chips.push({ label: `PR #${prNumber}`, tone: prMerged ? "ok" : "neutral" });
  if (prOpen) {
    chips.push({ label: prDraft ? "Draft" : "Merge commit", tone: prDraft ? "warn" : "neutral" });
  }

  let state = "upcoming";
  let headline = "Auto-retires once merged";
  let subline = "";
  let actionHint = "";

  if (skippedByLocalEnd && !hasPr) {
    state = "skipped";
    headline = "Skipped";
  } else if (prMerged) {
    state = "done";
    headline = "Merged — lifecycle complete";
  } else if (prClosed) {
    state = "failed";
    headline = "Closed without merging";
    actionHint = "Clean Up Worktree →";
  } else if (hasPr && prDraft) {
    state = "upcoming";
    headline = "Mark Ready & pass CI before merging";
  } else if (hasPr && reviewCiNext === "merge" && prOpen) {
    state = "attention";
    headline = `PR #${prNumber ?? ""} ready to merge`.trim();

    // Postil merges only what a thread of its own opened (docs/design.md, "A pull request is
    // merged from the work that opened it"): the words follow the dock's Merge.
    subline =
      (mergesHere ?? Boolean(pr))
        ? "Regular merge commit · deletes the local branch & retires item"
        : "Merge it on GitHub";
    actionHint = "Merge PR →";
  }

  return {
    id: "merge",
    title: "Merge",
    state,
    headline,
    subline,
    chips,
    preview: "",
    actionHint,
    target: {
      kind: "merge",
      prNumber,
      threadId: thread?.id ?? ownerPipeline?.id ?? null,
    },
  };
}
