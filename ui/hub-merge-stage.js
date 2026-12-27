// The Merge stage of an item: what is still to do before the merge, and the merge.

import { confirmPill, lamps, pill, mainPill } from "./cockpit-parts.js";
import { el, webUrl } from "./dom.js";
import { uiIcon } from "./ui-icons.js";
import { confirmOf } from "./confirm-keys.js";
import {
  checkBucket,
  checksRanOn,
  closedWords,
  isConflictingPr,
  mergeHold,
  needLight,
  openPrInfo,
} from "./hub.js";
import { isFailingCheck, prNumberOf, pullWorkText } from "./runs-overview.js";
import { evaluatePostedPrReview } from "./review-standing.js";
import { effectiveStagePr, stageCommitsState, reviewStageOf } from "./hub-stages.js";
import { saysOf, markReadyPill, markReadyArmKey } from "./mark-ready.js";
import { buildStageFallbackCard, switchPill } from "./hub-stage-cards.js";
import { reviewLightHere, reviewPill } from "./hub-review-stage.js";

// The Review light of the Merge stage, as `evaluatePostedPrReview` judges the review: one posted
// from here is green only when it was clean or a completed fix, pushed, followed it, and is
// `standing` (review-standing.js, `reviewStanding`) of the commits there are now.
export function summarizeMergeCodeReview(
  item,
  { prHub = null, prThread = null, unpushed = false, standing = null } = {},
) {
  const { pipeline, prReviewPipeline } = item;
  const decision = prHub?.reviewDecision ?? null;
  const submitted =
    item.submittedPrReview ??
    prReviewPipeline?.prReviewSubmitted ??
    pipeline?.prReviewSubmitted ??
    null;
  const posted = evaluatePostedPrReview({
    reviewSubmitted: submitted,
    fixPipeline: [pipeline, prReviewPipeline].find((pipe) => pipe?.writablePr) ?? null,
    thread: item.prThread?.pullRequest ? item.prThread : (item.thread ?? null),
    prItem: prHub,
    pr: prThread,
    ahead: unpushed,
  });
  const findings = posted.postedUnfixedFindingsCount;

  const own = standing?.source === "you" ? standing.state : null;
  if (own === "open") return { value: "Changes requested", tone: "attention", title: "By you" };

  if (decision === "APPROVED") return { value: "Approved", tone: "done" };

  if (decision === "CHANGES_REQUESTED" && !posted.fixSuppressesChangesRequested) {
    return { value: "Changes requested", tone: "attention" };
  }

  if (own === "done") return { value: "Approved", tone: "done", title: "By you" };

  if (posted.fixedAfterReview) return { value: "Review posted & fixes pushed", tone: "done" };
  if (submitted && standing?.state === "stale") {
    return { value: "Before the last commits", tone: "attention" };
  }

  if (posted.reviewClearedWithoutFix) return { value: "Review posted", tone: "done" };
  if (posted.changesRequestedLocally) return { value: "Changes requested", tone: "attention" };

  if (findings > 0) {
    const word = findings === 1 ? "finding" : "findings";

    return { value: `Review posted · ${findings} ${word}`, tone: "attention" };
  }

  if (submitted) return { value: "Review posted", tone: "attention" };

  const isPast = standing?.state === "stale" || standing?.state === "lane";
  const here = isPast ? null : reviewLightHere(prHub, standing);
  if (here) return { value: here.label, tone: here.tone, title: here.detail };

  const needed = prHub && needLight(prHub);
  if (needed) return { value: needed.label, tone: needed.tone, title: needed.detail };

  return { value: "Awaiting review", tone: "neutral" };
}

// What must be right before a merge, a light each. `merge` is what merges the pull request here
// (hub-merge.js, `stageMerge`), `{ id, head, record, failure, run }`: its thread, or its number
// when no thread of Postil's merges it, with the head it merges then; the thread's record (its
// pull request work under way or failed); why the last merge asked from here was refused; and
// the merge itself, the thread's own (runs-view.js, `mergeThread`), the same sent to the runner
// of a repository that is not open (issue #311), or the pull request's by its number. With it,
// Merge merges at its second click, as the thread's does; without, Merge… opens the work.
// `onReview` goes to the Review stage: the main thing to do for a draft whose review is not
// done, and for a ready one that needs a review first.
export function buildMergeChecklistStage(
  item,
  {
    launching = false,
    canOpenEmbedded = false,
    merge = null,
    isUnposted = () => false,
    onMarkReady,
    onReview,
    onFixConflicts,
    onOpenEmbeddedControls,
    onSwitchRepo,
  },
) {
  const prHub = item.kind === "pr" ? item.hubItem : item.linkedPrItem;
  const fallbackPr = item.kind === "issue" && item.hubItem ? openPrInfo(item.hubItem) : null;
  const prThread = effectiveStagePr(item, item.pipeline);
  if (!prHub && !fallbackPr && !prThread) {
    return buildStageFallbackCard({
      icon: "gitMerge",
      title: "No pull request yet",
      hint: "Once one is open, what it still needs before the merge shows here.",
    });
  }

  // How it ended, if it did. While the Hub lists it as open and the thread says that it ended,
  // either may be of before (it was reopened): the lights go by the list, and nothing merges.
  const threadsOwn = !prHub || Number(prNumberOf(prThread?.url)) === prHub.number;
  const threadSays = threadsOwn && prThread?.state !== "open" ? prThread?.state : null;
  const ended = (prHub ? prHub.endedAs : threadSays) ?? null;
  const over = Boolean(ended ?? threadSays);

  const isDraft = !ended && Boolean(prHub?.isDraft ?? fallbackPr?.isDraft ?? prThread?.isDraft);
  const conflicts = Boolean(prHub && isConflictingPr(prHub));
  const commits = stageCommitsState(item, prThread);
  const checks = checksLamp(prHub);

  const acts = [];
  if (conflicts) {
    acts.push(
      pill("Fix conflicts", () => onFixConflicts(prHub), {
        icon: "bolt",
        disabled: launching,
        key: "fix-conflicts",
      }),
    );
  }

  // The Review stage says what is next for a draft: until that is to mark it ready, the way
  // there leads, and Mark ready stands by, asking once more.
  const reviewStage = reviewStageOf(item);
  const hold = mergeHold(prHub, { answered: reviewStage?.next === "merge" });
  const standing = reviewStage?.review ?? null;
  const facts = { prHub, prThread, isDraft, conflicts, commits, checks, hold, standing, ended };
  const lights = mergeLamps(item, facts);
  const readyNext = reviewStage?.next === "ready";
  const passes = !isDraft && !conflicts && ["done", "neutral"].includes(checks.tone);
  const clear = passes && !hold;
  // An approval that GitHub waits for is a review too.
  const unheld = !hold || hold.id === "review";
  const reviewFirst = isDraft
    ? !readyNext
    : !over && passes && unheld && reviewStage?.next === "review";

  const work = merge?.record?.pullRequestWork ?? null;
  // Nothing in the way that only the work's own dock deals with: Merge merges from here.
  const direct = merge && !over && !conflicts && commits === "none";
  if (direct) {
    // As the thread's Merge: it leads once the pull request is ready, its checks pass and its
    // Review stage says the merge is next; else it stays at hand, asking once more all the
    // same. A draft is marked ready first, as GitHub merges none.
    const lead = clear && (reviewStage?.next ?? "merge") === "merge";
    const busy = Boolean(work && work.kind !== "failed");
    // Armed by what it merges: a thread id is its repository's own, so another repository's
    // thread of the same id never takes the second click.
    const button = confirmPill("Merge", () => merge.run(), {
      key: lead ? "dock-main" : `merge-stage:${merge.id}`,
      ...confirmOf.stageMerge(item.repoPath, merge.id, {
        head: merge.head ?? prThread?.lastPushed ?? prHub?.headOid,
      }),
      main: lead,
      tone: lead ? "cyan" : null,
      disabled: isDraft || busy || launching,
      icon: "gitMerge",
      // Its page goes with the merge, and what the engineer wrote on it.
      ask: () => (isUnposted() ? "Your review is not posted · merge" : null),
    });
    if (lead) button.classList.add("dock-main");
    if (isDraft) button.title = "A draft is marked ready before it is merged";
    acts.push(button);
  } else if (canOpenEmbedded) {
    // The work's own dock merges or pushes: this one says which is next there.
    let next = conflicts ? "Merge or push" : "Merge…";
    if (over || commits === "outdated") next = "Open the work…";
    else if (commits === "push") next = "Push…";

    const open = mainPill(next, "gitMerge", () => onOpenEmbeddedControls(), "cyan");
    // A draft is reviewed or marked ready first. Out of date or ended, the work's dock has
    // nothing to merge or push: it leads nothing.
    if (over || reviewFirst || (isDraft && prHub) || commits === "outdated") {
      open.classList.remove("is-main", "dock-main", "tone-cyan");
    }

    acts.push(open);
  } else if (!item.isActiveRepo && item.pipeline) {
    acts.push(switchPill(item, onSwitchRepo));
  }

  if (isDraft && prHub) {
    const ready = markReadyPill({
      standing,
      main: readyNext,
      checksRan: checksRanOn(prHub),
      armKey: markReadyArmKey(prHub),
      run: () => onMarkReady(prHub, ready),
    });
    acts.push(ready);
  }

  if (reviewFirst) {
    const title = isDraft
      ? `The draft is not ready to be marked so (${saysOf(standing).title}): go to its Review stage`
      : "Review it before the merge: go to its Review stage";
    acts.push(reviewPill("Review", onReview, true, title));
  }

  // What the merge, or other pull request work of the thread, is doing or why it failed, in
  // place: the thread's dock says the same. Over the lights: under them, the dock covers it in
  // the smallest window.
  const nodes = [];
  const doing = pullWorkText(work);
  const failed = merge?.failure || (work?.kind === "failed" ? `PR error: ${work.error}` : "");
  if (doing) nodes.push(el("div", "hub-banner tone-info", doing));
  if (failed) nodes.push(el("div", "hub-banner tone-error merge-failed", failed));
  nodes.push(lights);

  const url = webUrl(prHub?.url ?? fallbackPr?.url ?? prThread?.url);
  if (!url) return { nodes, acts };

  // Beside what the dock does, before it, as the main action is last. Under the lights with
  // nothing to do here, as the dock then leads on to the next lane, and where the dock has no
  // room for it: with a draft's Merge, Mark ready and Review.
  const link = gitHubLink(url);
  if (acts.length > 0 && acts.length < 3) {
    acts.unshift(link);
  } else {
    const row = el("div", "peeks");
    row.append(link);
    nodes.push(row);
  }

  return { nodes, acts };
}

function gitHubLink(url) {
  const link = el("a", "pill");
  link.href = url;
  link.rel = "noopener noreferrer";
  link.title = "Open the pull request on GitHub";
  link.dataset.focusKey = "view-on-github";
  link.append(uiIcon("externalLink"), el("span", "", "View on GitHub"));

  return link;
}

// What the Checks light says of pull request `prHub`, `{ value, tone }`.
function checksLamp(prHub) {
  // Just pushed to or marked ready: the checks the Hub holds are of before.
  if (prHub?.settling) return { value: "Waiting", tone: "live" };

  const checks = prHub?.checks ?? [];
  const failing = checks.filter(isFailingCheck).length;
  if (failing > 0) return { value: `${failing} failing`, tone: "failed" };

  const count = (bucket) => checks.filter((check) => checkBucket(check) === bucket).length;
  const [action, running, passed] = ["action", "running", "passed"].map(count);
  if (action > 0) return { value: `${action} to approve`, tone: "attention" };
  if (running > 0) return { value: `${running} running`, tone: "live" };

  // Neither passed nor failed: skipped, or ended with no result (`mergeHold`).
  const rest = checks.length - passed;
  if (passed > 0) {
    return { value: `${passed} pass${rest > 0 ? ` · ${rest} not run` : ""}`, tone: "done" };
  }

  if (rest > 0) return { value: `${rest} not run`, tone: "neutral" };

  return { value: "None", tone: "neutral" };
}

// The lights of a pull request that is open no more: how it ended, and what never reached it.
function endedLamps(endedAs, unpushed) {
  const value = { merged: "Merged", closed: "Closed", gone: "Not open" }[endedAs];
  const title = closedWords({ kind: "pullRequest", endedAs });
  const lights = [{ label: "Pull request", icon: "pr", value, tone: "neutral", title }];
  if (unpushed) {
    const title = "commits in the worktree were not pushed before the pull request ended";
    lights.push({
      label: "Commits",
      icon: "cloud",
      value: "Not pushed",
      tone: "attention",
      title,
    });
  }

  return lamps(lights);
}

// The lights of the Merge stage: one for each thing that must be right before the merge.
function mergeLamps(item, facts) {
  const { prHub, prThread, isDraft, conflicts, commits, checks, hold, standing, ended } = facts;
  const unpushed = commits === "push";
  if (ended) return endedLamps(ended, unpushed);

  const review = summarizeMergeCodeReview(item, { prHub, prThread, unpushed, standing });
  const lights = [
    isDraft
      ? {
          label: "Pull request",
          icon: "prDraft",
          value: "Draft",
          tone: "attention",
          title: "a draft, to be marked ready before the merge",
        }
      : {
          label: "Pull request",
          icon: "pr",
          value: "Ready",
          tone: "done",
          title: "ready for review",
        },
    { label: "Review", icon: "shieldCheck", ...review },
    { label: "Checks", icon: "activity", ...checks },
  ];

  const merge = { label: "Merge", icon: "gitMerge" };
  if (!prHub) {
    lights.push({ ...merge, value: "Checking", tone: "neutral" });
  } else if (conflicts) {
    const title = "conflicts with the base branch";
    lights.push({ ...merge, value: "Conflicts", tone: "failed", title });
  } else if (hold) {
    const tone = hold.waits ? "live" : "attention";
    lights.push({ ...merge, value: hold.value, tone, title: hold.says });
  } else {
    lights.push({ ...merge, value: "No conflicts", tone: "done" });
  }

  const own = { label: "Commits", icon: "cloud" };
  if (unpushed) {
    const title = "commits in the worktree are to be pushed before the merge";
    lights.push({ ...own, value: "Not pushed", tone: "attention", title });
  } else if (commits === "outdated") {
    const title =
      "the work's commits were made on a head the pull request moved on from: not to push";
    lights.push({ ...own, value: "Out of date", tone: "neutral", title });
  }

  return lamps(lights);
}
