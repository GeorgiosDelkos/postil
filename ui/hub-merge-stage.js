// The Merge stage of an item: what is still to do before the merge, and the merge.

import { confirmPill, lamps, pill, mainPill } from "./cockpit-parts.js";
import { el, webUrl } from "./dom.js";
import { uiIcon } from "./ui-icons.js";
import { confirmOf } from "./confirm-keys.js";
import { checkBucket, checksRanOn, isConflictingPr, openPrInfo } from "./hub.js";
import { isFailingCheck, pullWorkText } from "./runs-overview.js";
import { evaluatePostedPrReview } from "./timeline-model.js";
import { effectiveStagePr, stageCommitsState, NO_REVIEW, reviewStageOf } from "./hub-stages.js";
import { saysOf, markReadyPill, markReadyArmKey } from "./mark-ready.js";
import { buildStageFallbackCard } from "./hub-stage-cards.js";
import { reviewPill } from "./hub-review-stage.js";

// Summarizes the Code Review row of the Merge Readiness Checklist consistently with
// `evaluatePostedPrReview`: only marks a locally posted review green when it was clean or
// followed by a completed, pushed Fix PR.
export function summarizeMergeCodeReview(
  item,
  { prHub = null, prThread = null, unpushed = false } = {},
) {
  const reviewDecision = prHub?.reviewDecision ?? null;
  const submittedReview =
    item?.submittedPrReview ??
    item?.prReviewPipeline?.prReviewSubmitted ??
    item?.pipeline?.prReviewSubmitted ??
    null;
  const fixPipeline = item?.pipeline?.writablePr
    ? item.pipeline
    : item?.prReviewPipeline?.writablePr
      ? item.prReviewPipeline
      : null;
  const activeThread = item?.prThread?.pullRequest ? item.prThread : (item?.thread ?? null);
  const {
    fixedAfterReview,
    fixSuppressesChangesRequested,
    reviewClearedWithoutFix,
    postedUnfixedFindingsCount,
    changesRequestedLocally,
  } = evaluatePostedPrReview({
    reviewSubmitted: submittedReview,
    fixPipeline,
    thread: activeThread,
    prItem: prHub,
    pr: prThread,
    ahead: unpushed,
  });

  if (reviewDecision === "APPROVED") {
    return { value: "Approved", tone: "done", icon: "check" };
  }

  if (reviewDecision === "CHANGES_REQUESTED" && !fixSuppressesChangesRequested) {
    return { value: "Changes requested", tone: "attention", icon: "alertCircle" };
  }

  if (fixedAfterReview) {
    return { value: "Review posted & fixes pushed", tone: "done", icon: "check" };
  }

  if (reviewClearedWithoutFix) {
    return { value: "Review posted", tone: "done", icon: "check" };
  }

  if (changesRequestedLocally) {
    return { value: "Changes requested", tone: "attention", icon: "alertCircle" };
  }

  if (postedUnfixedFindingsCount > 0) {
    return {
      value: `Review posted · ${postedUnfixedFindingsCount} ${postedUnfixedFindingsCount === 1 ? "finding" : "findings"}`,
      tone: "attention",
      icon: "alertCircle",
    };
  }

  if (submittedReview) {
    return { value: "Review posted", tone: "attention", icon: "alertCircle" };
  }

  return { value: "Awaiting review", tone: "neutral", icon: "issue" };
}

// What must be right before a merge, a light each. `merge` is the work that merges the pull
// request here, `{ id, record, failure, run }`: its thread, the thread's record (its pull
// request work under way or failed), why the last merge asked from here was refused, and the
// merge itself, the thread's own (runs-view.js, `mergeThread`), or, in a repository that is
// not open, the same merge sent to its runner (issue #311). With it, Merge merges at its second
// click, as the thread's does; without, Merge… opens the work.
export function buildMergeChecklistStage(
  item,
  {
    launching = false,
    canOpenEmbedded = false,
    merge = null,
    onMarkReady,
    // Goes to the Review stage: the main thing to do for a draft whose review is not done.
    onReview = null,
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

  const isDraft = Boolean(prHub?.isDraft ?? fallbackPr?.isDraft ?? prThread?.isDraft);
  const checks = prHub?.checks ?? [];
  const failingChecks = checks.filter(isFailingCheck).length;
  const pendingChecks = checks.filter((c) => checkBucket(c) === "running").length;
  const conflicts = Boolean(prHub && isConflictingPr(prHub));
  const commits = stageCommitsState(item, prThread);
  const unpushed = commits === "push";
  const codeReviewRow = summarizeMergeCodeReview(item, { prHub, prThread, unpushed });

  const some = (n, word) => `${n} ${word}`;

  // Just pushed to or marked ready: the checks the Hub holds are of before.
  const settling = Boolean(prHub?.settling);
  const checksLamp = settling
    ? ["Waiting", "live"]
    : failingChecks > 0
      ? [some(failingChecks, "failing"), "failed"]
      : pendingChecks > 0
        ? [some(pendingChecks, "running"), "live"]
        : checks.length > 0
          ? [`${checks.length} pass`, "done"]
          : ["None", "neutral"];
  const items = [
    {
      label: "Pull request",
      icon: isDraft ? "prDraft" : "pr",
      value: isDraft ? "Draft" : "Ready",
      tone: isDraft ? "attention" : "done",
      title: isDraft ? "a draft, to be marked ready before the merge" : "ready for review",
    },
    { label: "Review", ...codeReviewRow, icon: "shieldCheck" },
    { label: "Checks", icon: "activity", value: checksLamp[0], tone: checksLamp[1] },
    {
      label: "Merge",
      icon: "gitMerge",
      value: !prHub ? "Checking" : conflicts ? "Conflicts" : "No conflicts",
      tone: !prHub ? "neutral" : conflicts ? "failed" : "done",
      title: conflicts ? "conflicts with the base branch" : undefined,
    },
  ];
  if (unpushed) {
    items.push({
      label: "Commits",
      icon: "cloud",
      value: "Not pushed",
      tone: "attention",
      title: "commits in the worktree are to be pushed before the merge",
    });
  } else if (commits === "outdated") {
    items.push({
      label: "Commits",
      icon: "cloud",
      value: "Out of date",
      tone: "neutral",
      title: "the work's commits were made on a head the pull request moved on from: not to push",
    });
  }

  const acts = [];
  if (conflicts && prHub && onFixConflicts) {
    const fix = pill("Fix conflicts", () => onFixConflicts(prHub), {
      icon: "bolt",
      disabled: launching,
      key: "fix-conflicts",
    });
    acts.push(fix);
  }

  // The Review stage says what is next for a draft: until that is to mark it ready, the way
  // there leads, and Mark ready stands by, asking once more.
  const reviewStage = reviewStageOf(item);
  const standing = reviewStage?.review ?? NO_REVIEW;
  const readyNext = reviewStage?.next === "ready";
  const reviewFirst = isDraft && !readyNext && Boolean(onReview);
  const ready =
    isDraft && prHub && onMarkReady
      ? markReadyPill({
          standing,
          main: readyNext,
          checksRan: checksRanOn(prHub),
          armKey: markReadyArmKey(prHub),
          run: () => onMarkReady(prHub, ready),
        })
      : null;
  const clear = !isDraft && !conflicts && !settling && failingChecks === 0 && pendingChecks === 0;

  // Nothing in the way that only the work's own dock deals with: Merge merges from here.
  const direct = Boolean(
    (canOpenEmbedded || !item.isActiveRepo) &&
    merge?.run &&
    !unpushed &&
    !conflicts &&
    commits !== "outdated",
  );
  const work = merge?.record?.pullRequestWork ?? null;
  const failed = merge?.failure || (work?.kind === "failed" ? `PR error: ${work.error}` : "");
  if (direct) {
    // As the thread's Merge: it leads once the pull request is ready, its checks pass and its
    // Review stage says the merge is next; else it stays at hand, asking once more all the
    // same. A draft is marked ready first, as GitHub merges none.
    const reviewed = (reviewStage?.next ?? "merge") === "merge";
    const lead = clear && reviewed && !reviewFirst;
    const busy = Boolean(work && work.kind !== "failed");
    // Armed by what it merges: a thread id is its repository's own, so another repository's
    // thread of the same id never takes the second click.
    const button = confirmPill("Merge", () => merge.run(), {
      key: lead ? "dock-main" : `merge-stage:${merge.id}`,
      ...confirmOf.stageMerge(item.repoPath, merge.id, {
        head: prThread?.lastPushed ?? prHub?.headOid,
      }),
      main: lead,
      tone: lead ? "cyan" : null,
      disabled: isDraft || busy || launching,
      icon: "gitMerge",
    });
    if (lead) button.classList.add("dock-main");
    if (isDraft) button.title = "A draft is marked ready before it is merged";
    acts.push(button);
  } else if (canOpenEmbedded && onOpenEmbeddedControls) {
    // The work's own dock merges or pushes: this one says which is next there.
    const next =
      commits === "outdated"
        ? "Open the work…"
        : unpushed
          ? "Push…"
          : conflicts
            ? "Merge or push"
            : "Merge…";
    const open = mainPill(next, "gitMerge", () => onOpenEmbeddedControls(), "cyan");
    // Out of date, the work's dock has nothing to merge or push: it leads nothing.
    if (ready || reviewFirst || commits === "outdated") {
      open.classList.remove("is-main", "dock-main", "tone-cyan");
    }

    acts.push(open);
  } else if (!item.isActiveRepo && item.pipeline && onSwitchRepo) {
    acts.push(pill(`Switch to ${item.repoName}`, () => onSwitchRepo(), { icon: "arrowRight" }));
  }

  if (ready) acts.push(ready);
  if (reviewFirst) {
    const title = `The draft is not ready to be marked so (${saysOf(standing).title}): go to its Review stage`;
    acts.push(reviewPill("Review", onReview, true, title));
  }

  const nodes = [lamps(items)];

  // What the merge, or other pull request work of the thread, is doing or why it failed, in
  // place: the thread's dock says the same.
  const doing = pullWorkText(work);
  if (doing) nodes.push(el("div", "hub-banner tone-info", doing));
  if (failed) nodes.push(el("div", "hub-banner tone-error merge-failed", failed));
  const number = prHub?.number ?? fallbackPr?.number ?? null;
  const url = webUrl(prHub?.url ?? fallbackPr?.url ?? prThread?.url);

  // In the repository open here, with no work to merge from, GitHub is the way to merge.
  const mergesHere = Boolean(canOpenEmbedded && onOpenEmbeddedControls);
  if (url && clear && (!prThread || (item.isActiveRepo && !mergesHere))) {
    // No thread of Postil's opened it, or none is at hand, so its controls cannot merge it.
    const merge = el("a", "pill is-main dock-main tone-cyan");
    merge.href = url;
    merge.rel = "noopener noreferrer";
    merge.dataset.focusKey = "dock-main";
    merge.title = "Open the pull request on GitHub to merge it";
    merge.append(uiIcon("gitMerge"), el("span", "", "Merge on GitHub"));
    acts.push(merge);
  } else if (url) {
    const link = el("a", "pill");
    link.href = url;
    link.rel = "noopener noreferrer";
    link.title = "Open the pull request on GitHub";
    link.append(uiIcon("externalLink"), el("span", "", number ? `PR #${number}` : "Pull request"));
    const row = el("div", "peeks");
    row.append(link);
    nodes.push(row);
  }

  return { nodes, acts };
}
