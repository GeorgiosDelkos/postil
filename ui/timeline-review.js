// The last two stages of an issue's and of a pull request's timeline: Review & CI, and Merge.

import { countText } from "./dom.js";
import {
  briefOf,
  isReviewAsked,
  checksRanOn,
  closedWords,
  isConflictingPr,
  mergeHold,
  prStanding,
  reviewNeed,
  summarizePrReadiness,
  unpushedState,
} from "./hub.js";
import { isLive } from "./run.js";
import { autopilotAsksWhy, checkState, isFailingCheck, prNumberOf } from "./runs-overview.js";
import {
  evaluatePostedPrReview,
  findingsCountOf,
  reviewComesFirst,
  reviewStanding,
} from "./review-standing.js";
import { effectivePullRequest, keepsUnpushed, pullRequestFacts } from "./pipeline-rules.js";
import { truncateText, runAgentSubline, runAttentionReason } from "./timeline-parts.js";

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
  // hub-model-pipelines.js), which `thread` does not show.
  unpushedFix = null,
}) {
  const pr = effectivePullRequest(thread, ownerPipeline);
  const {
    number: prNumber,
    draft: prDraft,
    open: prOpen,
    merged: prMerged,
    closed: prClosed,
    gone: prGone,
  } = pullRequestFacts(prItem, pr);
  const threadMatchesPr =
    pr?.state === "open" && (!prNumber || Number(prNumberOf(pr.url)) === prNumber);
  // Commits made on a head the pull request has moved on from are no push (`unpushedState`;
  // `hasUnpushedCommits` of another repository's pipeline says so already).
  // Nor are those of a thread that was discarded.
  const hasWork = threadMatchesPr && thread?.state !== "discarded";
  const commits = hasWork ? unpushedState(pr, thread?.tip, prItem) : "none";
  const ahead = Boolean(prOpen && (commits === "push" || pr?.hasUnpushedCommits));

  // Another pipeline's fix that may still be pushed; one out of date leads nothing.
  const fixToPush = unpushedFix && !unpushedFix.outdated ? unpushedFix : null;
  const readiness = prItem ? summarizePrReadiness(prItem) : null;
  // Why Autopilot asks the engineer first, of the fix that is still to be pushed.
  const pushAsks = ahead
    ? (autopilotAsksWhy(ownerPipeline) ?? autopilotAsksWhy(prPipeline))
    : fixToPush?.asks;
  const askedFirst = pushAsks ? `Autopilot stopped to ask you: ${pushAsks}` : null;
  const hasConflicts = isConflictingPr(prItem);

  // Just pushed to or marked ready: the checks the Hub holds are of before.
  const settling = Boolean(prItem?.settling);
  const hasFailingCi =
    !settling && (prItem?.checksState === "failing" || (prItem?.checks ?? []).some(isFailingCheck));
  const hasActionCi = !settling && (readiness?.counts.action ?? 0) > 0;
  const approvalOf = readiness?.sortedChecks.find((check) => checkState(check) === "WAITING");
  const hasRunningCi =
    settling || prItem?.checksState === "pending" || (readiness?.counts.running ?? 0) > 0;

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
  // What goes on, waits for an answer or can still be posted comes before how the pull request
  // ended, unless its thread read that it did and nothing runs.
  const goesOn = Boolean(permOrQuestion || isFollowUpLive || prReviewLive || postFix.live);
  const outlasts = goesOn || (prGone && (prReviewNeedsDecision || prReviewUnposted));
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
  } = posted;
  const hold = mergeHold(prItem, { answered: fixSuppressesChangesRequested });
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
    isPushed: !ahead && commits === "none",
  });

  // Reviewed as it is, by whoever: it needs no other review before the merge.
  const isReviewed =
    standing.state === "done" || fixedAfterReview || prItem?.reviewDecision === "APPROVED";

  const isAsked = isReviewAsked(prItem);

  // "done" or "open" once the engineer's own word on it, from its page, is what stands: not one
  // on an earlier commit.
  const isTheirs = standing.source === "you" && standing.state !== "stale";
  const engineerSays = isTheirs ? standing.state : null;

  // What the review found counts until the work is changed: after that it is of before.
  const foundHere = postFix.findings > 0 && !(postFix.done && workAt > postFix.at);

  let state = "upcoming";
  let headline = "Waiting for pull request";
  let subline = "";
  let preview = "";

  // The colour of the stage, when it is not its state's: "fail" for a review that is needed.
  let tone = null;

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
    if (prMerged && !outlasts) {
      state = "done";
      headline = "Reviewed & checks passed";
    } else if (prClosed && !outlasts) {
      state = "done";
      headline = prGone ? closedWords(prItem) : "PR closed on GitHub";
    } else if (permOrQuestion) {
      state = "attention";
      next = "respond";
      headline = permOrQuestion;
      subline = runAgentSubline(liveRun, null, nowMs);
    } else if (isFollowUpLive) {
      state = "active";
      next = "work";
      headline = liveRun.readOnly
        ? "Answering your question about it…"
        : "Applying PR follow-up fixes…";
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
      headline = askedFirst ?? "Unpushed fixes ready to push";
    } else if (fixToPush && !ahead) {
      state = "attention";
      next = "push";
      headline = askedFirst ?? `A fix by ${fixToPush.agent || "an agent"} is not pushed yet`;
      subline = "Its commits wait in the fix's own thread";
    } else if (prReviewFailed && !olderReadOnlyReview && !checksLead) {
      const failed = prPipeline.stages?.find((st) => st.status === "failed");
      state = "failed";
      next = "review";
      headline = `${failed?.label ?? "PR review"} failed`;
      preview = truncateText(failed?.error ?? "Retry PR review", 140);
    } else if (prReviewNeedsDecision && !olderReadOnlyReview) {
      state = "attention";
      next = "respond";
      headline = "PR review needs your decision";
      preview = truncateText(prPipeline.decision?.reason ?? "", 140);
    } else if (prReviewStopped && !olderReadOnlyReview && !checksLead) {
      state = "attention";
      next = "review";
      headline = "PR review stopped";
    } else if (postFix.failed) {
      state = "failed";
      next = "review";
      headline = "Final review failed";
    } else if (postFix.stopped) {
      state = "attention";
      next = "review";
      headline = "Final review stopped";
    } else if (foundHere) {
      state = "attention";
      next = "fix";
      headline = `Final review found ${countText(postFix.findings, "issue")}`;
    } else if (prReviewUnposted && !olderReadOnlyReview && !checksLead && !engineerSays) {
      const n = findingsCountOf(prPipeline);
      state = "attention";
      next = "submit";
      headline =
        n > 0
          ? `PR review ready · ${countText(n, "finding")}`
          : "PR review clean · ready to submit";
    } else if (ahead) {
      state = "attention";
      next = "push";
      headline = askedFirst ?? "Unpushed fixes ready to push";
    } else if (hasConflicts || hasFailingCi) {
      state = "failed";
      byChecks = true;
      next = "fix-ci";
      headline = !hasConflicts
        ? `CI failing (${readiness?.failures.detail || "check logs"})`
        : hasFailingCi
          ? "Merge conflicts & failing CI"
          : "Merge conflicts with base branch";
      if (hasFailingCi) preview = truncateText(prItem?.ciFailureExcerpt ?? "", 140);
    } else if (hasActionCi) {
      state = "attention";
      next = "checks";
      headline =
        approvalOf && readiness.counts.action === 1
          ? `Waits for a deployment to be approved (${approvalOf.name})`
          : `CI requires action (${readiness?.failures.detail || "approval needed"})`;
    } else if (isAsked && prOpen && !hasRunningCi && hold?.id !== "queue") {
      ({ state, tone, next, headline } = askedStands(prItem, standing, hold));
    } else if (prItem?.reviewDecision === "CHANGES_REQUESTED" && !fixSuppressesChangesRequested) {
      state = "attention";
      next = "fix";
      headline = "Changes requested on GitHub";
    } else if (engineerSays === "open") {
      state = "attention";
      next = "fix";
      headline = "You asked for changes";
    } else if (postedUnfixedFindingsCount > 0 && standing.state === "stale" && !prDraft) {
      // Whether the new commits deal with them is for another review to say.
      state = "attention";
      next = "review";
      headline = `${countText(postedUnfixedFindingsCount, "finding")} posted before the last commits`;
    } else if (postedUnfixedFindingsCount > 0 && standing.state === "open") {
      state = "attention";
      next = "fix";
      headline = `Review posted · ${countText(postedUnfixedFindingsCount, "finding")} to address`;
    } else if (prDraft) {
      state = "attention";
      ({ next, headline, subline } = draftSays(standing, checksRanOn(prItem)));
    } else if (prOpen && ["queue", "auto"].includes(hold?.id)) {
      state = "active";
      next = "wait";
      headline = hold.says;
    } else if (hasRunningCi) {
      state = "active";
      next = "wait";
      headline = settling
        ? "Waiting for its CI checks"
        : `CI checks running (${readiness?.failures.detail || "in progress"})`;
    } else if (prOpen && hold?.id === "review") {
      // One more review, posted from here, may be the approval it needs.
      state = "upcoming";
      next = standing.state === "done" ? "wait" : "review";
      headline = hold.says;
      const need = reviewNeed(prItem);
      if (next === "review" && need === "review") {
        state = "attention";
        tone = "fail";
      } else if (next === "review" && prItem.canApprove && need !== "evaluating") {
        // The engineer's own approval is what it waits for, not only someone else's.
        state = "attention";
        headline = `${hold.says} · yours counts`;
      } else if (engineerSays === "done") {
        // Until GitHub was read after it, what GitHub makes of the approval is not known.
        const isRead = (prItem.headAsOf ?? 0) >= prItem.ownReview.at;
        headline = isRead
          ? "You approved it · GitHub asks for another approval"
          : "You approved it";
      }
    } else if (prOpen && hold) {
      state = hold.waits ? "active" : "attention";
      next = hold.waits ? "wait" : "hold";
      headline = hold.says;
    } else if (prOpen && (prItem || fixedAfterReview || reviewClearedWithoutFix)) {
      // Its checks alone let it be merged, but the review step is done only once it was
      // reviewed, as the stage's own card says (#246), or its evaluation found it trivial.
      if (isReviewed) {
        state = "done";
        next = "merge";
        headline = fixedAfterReview
          ? "Review posted & fixes pushed · ready to merge"
          : (readiness?.counts.passed ?? 0) > 0
            ? `All clear · ${readiness.failures.detail}`
            : prItem?.reviewDecision === "APPROVED"
              ? "Review approved · ready to merge"
              : "Reviewed · ready to merge";
      } else {
        ({ state, tone, next, headline } = unreviewedStands(prItem, standing));
        const passed = (readiness?.counts.passed ?? 0) > 0 && tone !== "fail";
        if (passed) headline = `${headline} · ${readiness.failures.detail}`;
      }
    } else if (prOpen) {
      state = "upcoming";
      next = "review";
      headline = "Awaiting review or CI checks";
    }

    // Whoever asked waits for the engineer, however far an agent's review of it got.
    if (isAsked && prOpen && ["review", "submit"].includes(next)) {
      headline = `Your review is asked for · ${headline}`;
    }
  }

  return {
    id: "review_ci",
    title: "Review & CI",
    state,
    tone,
    byChecks,
    // The pull request's checks fail, whatever the stage waits for first.
    checksFailing: Boolean(hasPr && prOpen && hasFailingCi),
    unpushedFix: hasPr && prOpen ? unpushedFix : null,
    next,
    review: standing,
    // Whether a review of the work as it is now ended the question of whether it needs one. What
    // one found, and nobody dealt with, keeps it open whoever else approved.
    reviewed: Boolean(
      hasPr &&
      prOpen &&
      !isAsked &&
      (standing.state === "done" || (isReviewed && standing.state !== "open" && next !== "fix")),
    ),
    prState: !hasPr ? null : prMerged ? "merged" : prClosed ? "closed" : "open",
    headline,
    subline,
    preview,
  };
}

// What the Review stage of a draft waits for and says, from where its review stands
// (`reviewStanding`). Most repositories run CI on drafts: once a check ran (`ciRan`), marking it
// ready starts none.
function draftSays({ state, why }, ciRan) {
  const readyAsk = ciRan
    ? "Marking it ready does not review"
    : "Marking it ready starts CI; it does not review";
  if (state === "open" && why === "unpushed") {
    return {
      next: "review",
      headline: "Draft PR · its review's fixes are not on GitHub",
      subline: readyAsk,
    };
  }

  switch (state) {
    case "done":
      return {
        next: "ready",
        headline: ciRan
          ? "Draft PR reviewed · its checks ran · mark it ready"
          : "Draft PR reviewed · mark ready to start CI",
        subline: "Marking it ready promotes the draft on GitHub",
      };
    case "open":
      // A review of the pull request that was not posted, behind a fix of before it.
      return {
        next: "fix",
        headline: "Draft PR reviewed · its findings are open",
        subline: readyAsk,
      };
    case "stale":
      return {
        next: "review",
        headline: "Draft PR · reviewed before the last commits",
        subline: ciRan
          ? "Review the new commits; marking it ready does not review"
          : "Review the new commits; marking it ready starts CI and does not review",
      };
    case "lane":
      return {
        next: "review",
        headline: "Draft PR open · reviewed in the lane only",
        subline: readyAsk,
      };
    default:
      return {
        next: "review",
        headline: ciRan
          ? "Draft PR open · review it before marking it ready"
          : "Draft PR open · review before triggering CI",
        subline: readyAsk,
      };
  }
}

// How the Review stage of pull request `prItem` stands, which GitHub would merge and nobody
// reviewed as it is now: `{ state, tone, next, headline }`. Its evaluation says whether it needs
// a review; until it does, the review leads.
function unreviewedStands(prItem, standing) {
  if (prItem && !reviewComesFirst(prItem, { standing })) {
    return { state: "done", tone: null, next: "merge", headline: "Trivial, no review needed" };
  }

  const need = reviewNeed(prItem);
  if (standing.state === "open" || need === "review") {
    const why = briefOf(prItem)?.reason;
    const headline =
      standing.state === "none" ? "Needs a review" : `${unreviewedSays(standing)} · review it`;

    return {
      state: "attention",
      tone: "fail",
      next: "review",
      headline: [headline, why].filter(Boolean).join(" · "),
    };
  }

  // Nothing says that it can go unread, so it waits for the engineer; its evaluation, which is
  // under way, may say so in a moment.
  const isEvaluating = need === "evaluating";
  const known = isEvaluating ? "Evaluating whether it needs a review" : "Not evaluated";

  return {
    state: isEvaluating ? "upcoming" : "attention",
    tone: "rest",
    next: "review",
    headline: `${unreviewedSays(standing)} · ${known}`,
  };
}

// What the Review stage of a pull request says while someone waits for the engineer's own review of
// it: GitHub drops the request once they review, so whatever was said before, by them or by others,
// they are to look again. `hold` is what holds its merge back (`mergeHold`).
function askedStands(prItem, standing, hold) {
  const need = reviewNeed(prItem);
  const isApproved = prItem.reviewDecision === "APPROVED";
  const isNeeded = need === "review" && !isApproved;
  const says = isNeeded
    ? ["Needs a review", briefOf(prItem).reason].filter(Boolean).join(" · ")
    : (hold?.says ??
      (isApproved
        ? "Approved on GitHub already"
        : need === "trivial"
          ? "Found trivial"
          : unreviewedSays(standing)));

  return { state: "attention", tone: isNeeded ? "fail" : null, next: "review", headline: says };
}

// What the Review stage of a pull request that can be merged says of a review not done, as
// its card does (mark-ready.js, `saysOf`).
function unreviewedSays(standing) {
  if (standing.state === "stale") {
    return standing.source === "you"
      ? "You reviewed it before the last commits"
      : "Reviewed before the last commits";
  }

  if (standing.state === "lane") return "Reviewed in the lane only";
  if (standing.state !== "open") return "Not reviewed";
  if (standing.why === "changes") return "Changes requested";
  if (standing.why === "unpushed") return "Its review's fixes are not on GitHub";

  return `${countText(standing.findings, "finding")} open`;
}

// How a pull request is merged where its repository allows no merge commit.
const MERGE_SAYS = { squash: "Squashed into one commit", rebase: "Rebased onto the base branch" };

// What stands in the way of a merge, by how GitHub says that the pull request stands
// (hub.js, `prStanding`).
const IN_THE_WAY = {
  conflicts: "Conflicts with the base branch",
  failing: "Checks fail",
  action: "A check waits for approval",
  running: "Checks are still running",
};

// What a merge waits for here, by what the Review stage is to do next (`buildReviewAndCiStage`).
const COMES_FIRST = {
  respond: "Your answer comes first",
  work: "The work on it comes first",
  wait: "Its review is not done yet",
  push: "A fix is still to be pushed",
  review: "Can be merged, but a review comes first",
  fix: "What its review found comes first",
  submit: "Its review is still to be posted",
};

// `mergesHere`: the work that opened the pull request merges it, and is retired with it; else
// Postil merges it by its number, while the Hub lists it. An issue's own thread is that work
// when it holds the record.
export function buildMergeStage({
  prItem,
  ownerPipeline,
  thread,
  reviewCiNext,
  isReviewLive,
  hasPr,
  skippedByLocalEnd,
  mergesHere = null,
}) {
  const pr = effectivePullRequest(thread, ownerPipeline);
  const {
    number: prNumber,
    draft: prDraft,
    open: prOpen,
    merged: prMerged,
    closed: prClosed,
    gone: prGone,
  } = pullRequestFacts(prItem, pr);

  const hold = mergeHold(prItem, { answered: reviewCiNext === "merge" });

  const standing = prStanding(prItem);
  const inTheWay = prItem?.settling ? "Waiting for its CI checks" : IN_THE_WAY[standing];
  // Failing checks are the engineer's to fix, whatever else GitHub waits for.
  const isHeld = hold && (standing !== "failing" || hold.id === "queue");

  let state = "upcoming";
  let headline = "Auto-retires once merged";
  let subline = "";

  // What the lane's button says, when it is not Merge.
  let ask = null;

  if (skippedByLocalEnd && !hasPr) {
    state = "skipped";
    headline = "Skipped";
  } else if (keepsUnpushed(thread) && (prMerged || prClosed)) {
    // Only the engineer can say what becomes of them: applied, or cleaned up.
    state = "attention";
    ask = "Look";
    headline = `${prMerged ? "Merged" : "Closed"} with commits not pushed`;
    subline = "Apply them or clean them up";
  } else if (prMerged) {
    state = "done";
    headline = "Merged — lifecycle complete";
  } else if (prClosed) {
    // Merged or not is not known of one only gone from GitHub's list: nothing failed.
    state = prGone ? "upcoming" : "failed";
    headline = prGone ? closedWords(prItem) : "Closed without merging";
  } else if (hasPr && prDraft) {
    state = "upcoming";
    headline =
      checksRanOn(prItem) && !inTheWay
        ? "Mark it ready before merging"
        : "Mark Ready & pass CI before merging";
  } else if (hasPr && prOpen && isHeld) {
    headline = hold.says;
  } else if (hasPr && prOpen && reviewCiNext !== "merge" && inTheWay) {
    headline = inTheWay;
  } else if (hasPr && prOpen && COMES_FIRST[reviewCiNext]) {
    // With no review at work it is GitHub's checks that are waited for, told by their sum alone.
    const isByChecks = reviewCiNext === "wait" && !isReviewLive;
    headline = isByChecks ? IN_THE_WAY.running : COMES_FIRST[reviewCiNext];
  } else if (hasPr && reviewCiNext === "merge" && prOpen) {
    state = "attention";
    headline = `PR #${prNumber ?? ""} ready to merge`;

    // The words follow the dock's Merge (docs/design.md, "A pull request is merged from the work
    // that opened it").
    const how = MERGE_SAYS[prItem?.mergeMethod] ?? "Regular merge commit";
    if (mergesHere ?? Boolean(pr)) {
      subline = `${how} · deletes the local branch & retires item`;
    } else if (prItem) {
      subline = how;
    }
  }

  return {
    id: "merge",
    title: "Merge",
    state,
    ask,
    headline,
    subline,
  };
}
