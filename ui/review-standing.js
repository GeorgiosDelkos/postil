// Where the review of a pull request stands, from the reviews on record and the runs after them.

import { isReviewAsked, ownReviewOf, pastOwnReviewOf, reviewNeed } from "./hub.js";
import { isLive } from "./run.js";
import { openFindingsOf, reviewOutcome } from "./run-review.js";

// The number of run `id` ("R82" is 82), by which runs are told earlier from later; 0 for none.
const runAt = (id) => (typeof id === "string" ? Number(id.slice(1)) || 0 : 0);

const lastRunAt = (ids) => Math.max(0, ...ids.map(runAt));

// How many findings `review` has: a pipeline or a thread's review read in full holds them, and
// one known by its summary, as of another repository, only their number.
export const findingsCountOf = (review) => review?.findings?.length ?? review?.findingsCount ?? 0;

// What became of a thread's review by the settings' reviewers. `done` is a review that ran to
// its end and was read, with findings or without: one known only by its runs' summaries, whose
// findings were not read yet, is not, nor one with nothing open whose reviewer could not be read.
// `findings` is how many its judge has not dealt with, `fixed` how many it changed the work for,
// and `at` the number of its last run.
export function summarizePostFixReview(postFixReview) {
  const review = postFixReview ?? {};
  const stages = review.stages ?? [];
  const live = Boolean(review.live || stages.some((stage) => isLive(stage)));
  const read = stages.length > 0 && stages.every((stage) => Array.isArray(stage.entries));
  const outcome = live ? null : (review.outcome ?? (read ? reviewOutcome(review) : null));

  // Without an outcome, the runs' summaries tell a review that did not end well.
  const byRuns = !live && !outcome;
  const failed =
    outcome?.tone === "failed" || (byRuns && stages.some((stage) => stage.status === "failed"));
  const stopped =
    outcome?.icon === "stopped" ||
    Boolean(review.stopped) ||
    (byRuns && stages.some((stage) => stage.endReason && stage.endReason !== "end_turn"));

  const findings = review.findings ? openFindingsOf(review).length : findingsCountOf(review);
  const isUnread = findings === 0 && Boolean(review.problems?.length);

  return {
    live,
    failed,
    stopped,
    done: Boolean(outcome) && !failed && !stopped && !isUnread,
    findings,
    fixed: (review.findings ?? []).filter(({ verdict }) => verdict?.word === "accepted").length,
    label: outcome?.label ?? "",
    at: lastRunAt(stages.map((stage) => stage?.id)),
  };
}

// The stages of `pipeline` that reviewed its own work and completed.
const laneReviews = (pipeline) =>
  (pipeline?.stages ?? []).filter(
    (stage) => stage.kind === "reviewPropose" && stage.status === "completed",
  );

// Whether `pipeline` reviewed its own work, as one of its stages.
export function laneReviewed(pipeline) {
  return laneReviews(pipeline).length > 0;
}

// Where the review of a pull request stands, `{ state, source, findings, why }`. The state:
//
// - "live": a review of it runs.
// - "open": a review found what is not dealt with, asked for changes, or fixed what it found where
//   GitHub does not have it (`why` is "findings", "changes" or "unpushed", `findings` how many).
// - "done": a review of the work as it is now ended without that.
// - "stale": a review is on record, and the work was changed after it.
// - "lane": only the lane that built the work reviewed it, as one of its own stages.
// - "none": nothing is on record.
//
// `source` is where the review is: "here" for one by the settings' reviewers (`postFix`, as
// `summarizePostFixReview` gives it), "pr" for a read-only review of the pull request
// (`reader`), "posted" for one posted to GitHub (`submitted`, with `posted` as
// `evaluatePostedPrReview` reads it), "you" for the engineer's own from the page and "github" for
// a decision there (both `prItem`'s), and "lane" for a review stage of one of `lane`'s
// pipelines. A review is tied to no commit, so it is told
// stale by the runs: `workAt` is the number of the last run that could change the work, and a
// review whose own last run is before it reviewed something older; so did a read-only review
// that a fix came after (`fixNewer`), and one that read another head than the pull request is at
// now, whoever pushed since.
//
// Marking a draft ready reviews nothing, and starts its CI only where none ran on the draft:
// it leads only at "done", and asks once more at every other state. What a review found
// outranks a clean one elsewhere, and a review of the lane's own counts for least: the lane
// does not check itself.
export function reviewStanding({
  postFix = null,
  lane = [],
  reader = null,
  submitted = null,
  posted = null,
  prItem = null,
  workAt = 0,
  fixNewer = false,
  isPushed = true,
} = {}) {
  const read = reader && !reader.writablePr ? reader : null;
  if (postFix?.live) return { state: "live", source: "here", findings: 0, why: null };

  if (read?.status === "running" || read?.status === "awaitingGate") {
    return { state: "live", source: "pr", findings: 0, why: null };
  }

  const marks = [];
  const mark = (source, state, findings = 0, why = null) => {
    marks.push({ state, source, findings, why: state === "open" ? why : null });
  };
  if (postFix?.done) {
    const isKept = postFix.fixed > 0 && !isPushed;
    const isOpen = postFix.findings > 0 || isKept;
    const state = workAt > postFix.at ? "stale" : isOpen ? "open" : "done";
    mark("here", state, postFix.findings, postFix.findings > 0 ? "findings" : "unpushed");
  }

  const readAt = read
    ? lastRunAt([read.id, ...(read.stages ?? []).map((stage) => stage.runId)])
    : 0;
  const head = prItem?.settling ? null : prItem?.headOid;
  // The engineer's own word on it as it is now, and whether it came after the review read here
  // had ended: they had that one before them.
  const own = prItem?.settling ? null : ownReviewOf(prItem);
  const lastRead = Math.max(
    read?.createdAt ?? 0,
    submitted?.submittedAt ?? 0,
    ...(read?.stages ?? []).map((each) => each.endedAt ?? 0),
  );
  const isSettled = own?.verdict === "approve" && lastRead <= own.at;
  const movedOn = Boolean(read?.headOid && head && read.headOid !== head);
  const readStale = fixNewer || movedOn || (readAt > 0 && workAt > readAt);
  // One posted with findings asks for changes by them.
  const isCounted = own?.verdict === "requestChanges" && posted?.postedUnfixedFindingsCount > 0;
  const markOwn = () => mark("you", own.verdict === "approve" ? "done" : "open", 0, "changes");
  if (own && !isCounted) markOwn();
  if (submitted && !isSettled) {
    const found = posted?.postedUnfixedFindingsCount ?? 0;
    const asked = Boolean(posted?.changesRequestedLocally);
    const state =
      posted?.fixedAfterReview || readStale ? "stale" : found > 0 || asked ? "open" : "done";
    mark("posted", state, found, found > 0 ? "findings" : "changes");
  } else if (read?.status === "completed" && !isSettled) {
    const found = findingsCountOf(read);
    mark("pr", readStale ? "stale" : found > 0 ? "open" : "done", found, "findings");
  }

  if (isCounted) markOwn();
  if (prItem?.reviewDecision === "APPROVED") mark("github", "done");
  if (prItem?.reviewDecision === "CHANGES_REQUESTED") {
    mark("github", posted?.fixSuppressesChangesRequested ? "stale" : "open", 0, "changes");
  }

  if (pastOwnReviewOf(prItem)) mark("you", "stale");

  const ownReviews = lane.flatMap(laneReviews);
  if (ownReviews.length > 0) {
    mark("lane", "lane");
    // Who reviewed in the lane: the agents of its review stages.
    marks.at(-1).by = [...new Set(ownReviews.map((stage) => stage.agent).filter(Boolean))];
  }

  for (const state of ["open", "done", "stale", "lane"]) {
    const found = marks.find((each) => each.state === state);
    if (found) return found;
  }

  return { state: "none", source: null, findings: 0, why: null };
}

// Whether pull request `prItem`, open and ready, is to be reviewed before the merge leads, from
// where its review stands: always while a review of it left something open, and with none of the
// work as it is now, unless its evaluation found it trivial (hub.js, `reviewNeed`) and nobody asks
// the engineer for theirs. `fixed` is
// whether a fix of what a review found was pushed. False for one the Hub does not list, of which
// nothing is known.
export function reviewComesFirst(prItem, { standing = null, fixed = false } = {}) {
  if (!prItem) return false;
  // The engineer's own request for changes is newer than all that is known otherwise.
  if (standing?.source === "you" && standing.state === "open") return true;
  // Whoever asks for their review waits, whatever was said before.
  if (isReviewAsked(prItem)) return true;
  if (fixed || prItem.reviewDecision === "APPROVED") return false;
  if (standing?.state === "done") return false;

  return standing?.state === "open" || reviewNeed(prItem) !== "trivial";
}

// What leads the dock of a pull request that is open, from where its review stands
// (`reviewStanding`): new commits are pushed first, a draft is reviewed before it is marked
// ready, and what a review found is dealt with before that; a ready one is merged, or reviewed
// before (`reviewFirst`, as `reviewComesFirst` says).
export function prNextStep({
  ahead = false,
  isDraft = false,
  standing = null,
  reviewFirst = false,
} = {}) {
  if (ahead) return "push";
  if (!isDraft) {
    if (!reviewFirst) return "merge";

    return standing?.state === "open" && standing.findings > 0 ? "fix" : "review";
  }

  if (standing?.state === "done") return "ready";

  return standing?.state === "open" && standing.why !== "unpushed" ? "fix" : "review";
}

// Evaluates whether a locally posted PR review is cleared (clean approval / zero-comment review
// or followed by a completed, pushed Fix PR) versus still having unaddressed findings or changes
// requested. Shared between the timeline `review_ci` stage and the Merge Readiness Checklist.
export function evaluatePostedPrReview({
  reviewSubmitted = null,
  fixPipeline = null,
  thread = null,
  prItem = null,
  pr = null,
  ahead = false,
} = {}) {
  const fixOrderValid = Boolean(
    fixPipeline &&
    reviewSubmitted &&
    (typeof fixPipeline.createdAt !== "number" ||
      typeof reviewSubmitted.submittedAt !== "number" ||
      fixPipeline.createdAt >= reviewSubmitted.submittedAt),
  );
  const fixCommitsPushed = Boolean(
    !ahead &&
    thread &&
    thread.state !== "discarded" &&
    thread.tip &&
    thread.fork &&
    thread.tip !== thread.fork &&
    pr?.lastPushed === thread.tip &&
    (!prItem?.headOid || prItem.headOid === pr.lastPushed),
  );
  const fixedAfterReview = Boolean(
    fixPipeline && fixPipeline.status === "completed" && fixOrderValid && fixCommitsPushed,
  );
  const fixSuppressesChangesRequested = Boolean(
    fixedAfterReview && reviewSubmitted?.verdict === "requestChanges",
  );

  // GitHub takes no request for changes on one's own pull request: Postil posts it as a
  // comment, which asks for the changes all the same (`requested`).
  const askedChanges =
    reviewSubmitted?.verdict === "requestChanges" ||
    (reviewSubmitted?.verdict === "comment" && reviewSubmitted.requested === "requestChanges");
  const reviewClearedWithoutFix = Boolean(
    reviewSubmitted?.verdict === "approve" ||
    (reviewSubmitted?.verdict === "comment" &&
      !askedChanges &&
      (reviewSubmitted.commentsCount ?? 0) === 0),
  );
  const postedUnfixedFindingsCount =
    !fixedAfterReview && !reviewClearedWithoutFix && reviewSubmitted
      ? (reviewSubmitted.commentsCount ?? 0)
      : 0;
  const changesRequestedLocally = Boolean(!fixedAfterReview && askedChanges);

  return {
    fixedAfterReview,
    fixSuppressesChangesRequested,
    reviewClearedWithoutFix,
    postedUnfixedFindingsCount,
    changesRequestedLocally,
  };
}
