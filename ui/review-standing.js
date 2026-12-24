// Where the review of a pull request stands, from the reviews on record and the runs after them.

import { isLive } from "./run.js";
import { reviewOutcome } from "./run-review.js";

// The number of run `id` ("R82" is 82), by which runs are told earlier from later; 0 for none.
const runAt = (id) => (typeof id === "string" ? Number(id.slice(1)) || 0 : 0);

const lastRunAt = (ids) => Math.max(0, ...ids.map(runAt));

// What became of a thread's review by the settings' reviewers. `done` is a review that ran to
// its end and was read, with findings or without: one known only by its runs' summaries, whose
// findings were not read yet, is not. `at` is the number of its last run.
export function summarizePostFixReview(postFixReview) {
  if (!postFixReview) {
    return {
      live: false,
      failed: false,
      stopped: false,
      done: false,
      findings: 0,
      label: "",
      at: 0,
    };
  }

  const live = Boolean(postFixReview.live || postFixReview.stages?.some((stage) => isLive(stage)));
  const hasFullStages =
    Array.isArray(postFixReview.stages) &&
    postFixReview.stages.length > 0 &&
    postFixReview.stages.every((s) => Array.isArray(s.entries));
  const outcome = !live
    ? (postFixReview.outcome ?? (hasFullStages ? reviewOutcome(postFixReview) : null))
    : null;
  const findings = postFixReview.findings?.length ?? postFixReview.findingsCount ?? 0;
  const failed =
    outcome?.tone === "failed" ||
    (!outcome && !live && Boolean(postFixReview.stages?.some((s) => s.status === "failed")));
  const stopped =
    outcome?.icon === "stopped" ||
    Boolean(postFixReview.stopped) ||
    (!outcome &&
      !live &&
      Boolean(postFixReview.stages?.some((s) => s.endReason && s.endReason !== "end_turn")));

  return {
    live,
    failed,
    stopped,
    done: Boolean(outcome) && !live && !failed && !stopped,
    findings,
    label: outcome?.label ?? "",
    at: lastRunAt((postFixReview.stages ?? []).map((stage) => stage?.id)),
  };
}

// Whether `pipeline` reviewed its own work, as one of its stages.
export function laneReviewed(pipeline) {
  return (pipeline?.stages ?? []).some(
    (st) => st.kind === "reviewPropose" && st.status === "completed",
  );
}

// Where the review of a pull request stands, `{ state, source, findings, why }`. The state:
//
// - "live": a review of it runs.
// - "open": a review found what is not dealt with, or asked for changes (`why` is "findings" or
//   "changes", `findings` how many).
// - "done": a review of the work as it is now ended without that.
// - "stale": a review is on record, and the work was changed after it.
// - "lane": only the lane that built the work reviewed it, as one of its own stages.
// - "none": nothing is on record.
//
// `source` is where the review is: "here" for one by the settings' reviewers (`postFix`, as
// `summarizePostFixReview` gives it), "pr" for a read-only review of the pull request
// (`reader`), "posted" for one posted to GitHub (`submitted`, with `posted` as
// `evaluatePostedPrReview` reads it), "github" for a decision there (`prItem`) and "lane" for
// a review stage of one of `lane`'s pipelines. A review is tied to no commit, so it is told
// stale by the runs: `workAt` is the number of the last run that could change the work, and a
// review whose own last run is before it reviewed something older; so did a read-only review
// that a fix came after (`fixNewer`).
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
    const state = workAt > postFix.at ? "stale" : postFix.findings > 0 ? "open" : "done";
    mark("here", state, postFix.findings, "findings");
  }

  const readAt = read
    ? lastRunAt([read.id, ...(read.stages ?? []).map((stage) => stage.runId)])
    : 0;
  const readStale = fixNewer || (readAt > 0 && workAt > readAt);
  if (submitted) {
    const found = posted?.postedUnfixedFindingsCount ?? 0;
    const asked = Boolean(posted?.changesRequestedLocally);
    const state =
      posted?.fixedAfterReview || readStale ? "stale" : found > 0 || asked ? "open" : "done";
    mark("posted", state, found, found > 0 ? "findings" : "changes");
  } else if (read?.status === "completed") {
    const found = read.findings?.length ?? 0;
    mark("pr", readStale ? "stale" : found > 0 ? "open" : "done", found, "findings");
  }

  if (prItem?.reviewDecision === "APPROVED") mark("github", "done");
  if (prItem?.reviewDecision === "CHANGES_REQUESTED") {
    mark("github", posted?.fixSuppressesChangesRequested ? "stale" : "open", 0, "changes");
  }

  if (lane.some(laneReviewed)) {
    mark("lane", "lane");
    // Who reviewed in the lane: the agents of its review stages that completed.
    const reviewers = lane
      .flatMap((pipeline) => pipeline?.stages ?? [])
      .filter((st) => st.kind === "reviewPropose" && st.status === "completed")
      .map((st) => st.agent)
      .filter(Boolean);
    marks.at(-1).by = [...new Set(reviewers)];
  }

  for (const state of ["open", "done", "stale", "lane"]) {
    const found = marks.find((each) => each.state === state);
    if (found) return found;
  }

  return { state: "none", source: null, findings: 0, why: null };
}

// What leads the dock of a pull request that is open, from where its review stands
// (`reviewStanding`): new commits are pushed first, a draft is reviewed before it is marked
// ready, and what a review found is dealt with before that; a ready one is merged.
export function prNextStep({ ahead = false, isDraft = false, standing = null } = {}) {
  if (ahead) return "push";
  if (!isDraft) return "merge";
  if (standing?.state === "done") return "ready";

  return standing?.state === "open" ? "fix" : "review";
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
    reviewSubmitted === true ||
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
