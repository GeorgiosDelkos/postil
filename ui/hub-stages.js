// Which stage of an item shows what: its own page or the Work or Plan view, which side of a stage
// with two, and where the work of another repository stands.

import { laneLabel, prQuickFixAction, unpushedState } from "./hub.js";
import {
  canRetryPipeline,
  isPipelineActive,
  pipelineStatusLabel,
  prNumberOf,
} from "./runs-overview.js";
import { buildItemTimeline, isFixDropped } from "./timeline-model.js";
import {
  isEmbeddablePipeline,
  isItemLaneDiscarded,
  issueStageOfPipeline,
  prMergeKey,
} from "./pipeline-rules.js";
import { summarizePostFixReview } from "./review-standing.js";

// Resolves the effective PR record across active-repo `Thread.pullRequest` (which carries
// `lastPushed` + `thread.tip`, not `hasUnpushedCommits`) and `HubPipelineSummary.pullRequest`.
export function effectiveStagePr(item, pipe = null) {
  return (
    item?.prThread?.pullRequest ??
    item?.thread?.pullRequest ??
    pipe?.pullRequest ??
    item?.hubItem?.pipeline?.pullRequest ??
    null
  );
}

// What the Triage stage's last-run row says of finished pipeline `pipe` of Hub item `item`, with
// `selected` the timeline item when the item's repository is the open one (its threads are read
// then): `{ summaryText, pr, linkedOpenPr, threadState, readyWritablePr, readyForAction }`. A
// read-only PR review's thread ends once its run does, so its "discarded" says nothing of the
// engineer: the review waits to be submitted, or was, in any repository, and one that failed or
// was stopped says only that. A review of a pull request since closed or merged waits for
// nothing.
export function lastRunSummary(item, pipe, selected = null) {
  const pr = effectiveStagePr(selected, pipe);
  const threadState =
    selected?.thread?.state ?? pipe.threadState ?? item.pipeline?.threadState ?? null;
  const prSubmitted = Boolean(pipe.prReviewSubmitted ?? item.pipeline?.prReviewSubmitted);
  const prNum = prNumberOf(pr?.url);
  const linkedOpenPr = item.kind === "issue" && !pr ? (item.linkedPr ?? null) : null;
  const readOnlyPrReview = item.kind === "pullRequest" && !pipe.writablePr;
  const done = pipe.status === "completed";
  // One whose worktree was freed opens a pull request from its branch.
  const isKept = threadState === "open" || threadState === "evicted";
  const ended = pipe.status === "failed" || pipe.status === "stopped";
  const readyWritablePr =
    done &&
    item.kind === "pullRequest" &&
    pipe.writablePr &&
    threadState === "open" &&
    pr?.state === "open" &&
    hasUnpushedStageCommits(selected, pr);

  let says = pipelineStatusLabel(pipe.status);
  if (pipe.status === "needsDecision") {
    says = "Needs your decision";
  } else if (readyWritablePr) {
    says = "Completed — Ready to Review & Push";
  } else if (pr) {
    const draft = pr.state === "open" && pr.isDraft ? " · draft" : "";
    says = `${prNum ? `PR #${prNum}` : "PR"} (${pr.state}${draft})`;
  } else if (linkedOpenPr) {
    says = `PR #${linkedOpenPr.number} (${linkedOpenPr.isDraft ? "open · draft" : "open"})`;
  } else if (
    !readOnlyPrReview &&
    ((ended && !canRetryPipeline(pipe, threadState)) ||
      (done && ["discarded", "applied"].includes(threadState)))
  ) {
    // Discarded at its Plan Gate, or its thread ended since (once it finished too, with no
    // pull request): the lanes below start it again.
    says += threadState === "applied" ? " · Applied" : " · Discarded";
  } else if (done && item.kind === "issue" && isKept) {
    says = "Completed — Ready to Open PR";
  } else if (done && readOnlyPrReview) {
    says = prSubmitted ? "Review Submitted" : "Completed — Ready to Submit Review";
  }

  const readyToOpen = item.kind === "issue" && !pr && !linkedOpenPr && isKept;
  const readyToSubmit = readOnlyPrReview && !prSubmitted && (!pr || pr.state === "open");
  const readyForAction =
    pipe.status === "needsDecision" || readyWritablePr || (done && (readyToOpen || readyToSubmit));
  const summaryText = `${laneLabel(pipe.lane)} Lane · ${says}`;

  return { summaryText, pr, linkedOpenPr, threadState, readyWritablePr, readyForAction };
}

// Where the stage's own commits stand against the open PR branch (`unpushedState`): "none",
// "push", or "outdated" when they were made on a head the pull request moved on from.
export function stageCommitsState(item, pr = null) {
  const effective = pr ?? effectiveStagePr(item, item?.pipeline);
  if (!effective) return "none";
  if (effective.hasUnpushedCommits) return "push";
  if (effective.outOfDate) return "outdated";

  const activeThread = item?.prThread?.pullRequest ? item.prThread : item?.thread;
  if (activeThread?.state === "discarded") return "none";

  const hub = item?.kind === "pr" ? item.hubItem : item?.linkedPrItem;

  return unpushedState(effective, activeThread?.tip ?? null, hub);
}

// Whether local worktree commits exist that have not yet been pushed to the open PR branch, and
// may be: not those made on a head the pull request moved on from.
export function hasUnpushedStageCommits(item, pr = null) {
  return stageCommitsState(item, pr) === "push";
}

// Whether `item` has a pull request, as the Hub read it from GitHub or as the thread that opened
// it holds it.
export function itemHasPr(item) {
  if (!item) return false;
  if (item.kind === "pr") return true;
  return Boolean(item.linkedPrItem || effectiveStagePr(item, item.pipeline));
}

// The ids of `items` whose pull request is new since `had`, a Map of id to whether it had one,
// which is brought up to date. An item seen for the first time is not new: nothing was shown
// of it without the pull request. Nor is one without a pull request while `isPending(item)`,
// its thread being read: it is left as it was, so that a thread read again is no arrival.
export function prArrivals(had, items, isPending = () => false) {
  const arrived = [];
  const seen = new Set();
  for (const item of items) {
    if (!item?.id || item.kind !== "issue") continue;

    seen.add(item.id);
    const has = itemHasPr(item);
    if (!has && isPending(item)) continue;
    if (has && had.get(item.id) === false) arrived.push(item.id);
    had.set(item.id, has);
  }

  for (const id of had.keys()) {
    if (!seen.has(id)) had.delete(id);
  }

  return arrived;
}

// The ids of `items` whose unpushed commits wait no more since `had`, as GitHub took them or they
// were discarded: a Map of id to the thread (of another repository, the pipeline) whose commits
// waited, which is brought up to date. Only that one tells of it: not another in its place, nor
// its record while that is read again.
export function commitsSettled(had, items) {
  const settled = [];
  for (const item of items) {
    if (!["issue", "pr"].includes(item?.kind)) continue;

    const thread = item.prThread?.pullRequest ? item.prThread : item.thread;
    const from = thread?.id ?? (item.isActiveRepo ? null : item.pipeline?.id);
    if (!from) continue;

    const state = stageCommitsState(item);
    if (state !== "none") {
      had.set(item.id, from);
    } else if (had.get(item.id) === from) {
      had.delete(item.id);
      settled.push(item.id);
    }
  }

  return settled;
}

export const NO_REVIEW = { state: "none", source: null, findings: 0, why: null };

// The Review stage of `item`'s timeline, or null: what it waits for (`next`) and where the
// review of its pull request stands (`review`) are read there by every dock that offers to
// review it, mark it ready or merge it, so that they lead with the same thing as its headline.
export function reviewStageOf(item) {
  if (!item) return null;
  const timeline = item.timeline ?? buildItemTimeline(item);
  return timeline?.stages?.find((stage) => stage.id === "review_ci") ?? null;
}

// Where the review of the pull request of `item` stands (review-standing.js, `reviewStanding`).
export function reviewStandingOf(item) {
  return reviewStageOf(item)?.review ?? NO_REVIEW;
}

const runsTarget = (key, prViewTab = null) => ({ kind: "runs", key, prViewTab });
const planTarget = (item) => ({ kind: "plan", key: item.plan.id, prViewTab: null });

// The Work or the Plan view that `stage` of `item` shows in place of a page of the Hub's own,
// `{ kind: "runs" | "plan", key, prViewTab }`, or null. The sub modes are the side picked of a
// stage with two; `localPipelineIds` names the open project's pipelines.
export function resolveEmbeddedTarget(
  item,
  stage,
  {
    planSubMode = "gate",
    reviewSubMode = "embedded",
    mergeSubMode = "checklist",
    localPipelineIds = null,
  } = {},
) {
  if (!item || !stage) return null;
  if (item.kind === "plan" && item.plan?.id) return planTarget(item);
  if (item.kind === "open-notes") return runsTarget("open-notes");

  if (item.kind === "thread" && item.threadId) {
    const ofReview = stage.id === "peer_review" && item.postFixReview;

    return runsTarget(`thread:${item.threadId}${ofReview ? ":review" : ""}`);
  }

  if (item.kind === "issue" && stage.id === "plan") {
    return planStageTarget(item, stage, planSubMode, localPipelineIds);
  }

  if (!item.isActiveRepo) return null;

  if (stage.id === "review_ci" && reviewSubMode !== "ci") {
    const key = availableEmbeddedKeyForStage(item, stage, { localPipelineIds });
    const pipe = reviewPipeOf(item, localPipelineIds);
    // A review that only read opens on what it found; the work that built it, on itself.
    const ofBuild = item.kind === "issue" && pipe === item.pipeline;
    const tab = pipe && !pipe.writablePr && !ofBuild ? "review" : null;

    return key ? runsTarget(key, tab) : null;
  }

  if (stage.id === "merge" && mergeSubMode === "embedded") {
    const key = availableEmbeddedKeyForStage(item, stage, { localPipelineIds });

    return key ? runsTarget(key) : null;
  }

  const showsPipe =
    item.kind === "issue"
      ? stage.id === "implement" || (stage.id === "open_pr" && !item.linkedPrItem)
      : item.kind === "pr" && stage.id === "fix";

  return showsPipe && isEmbeddablePipeline(item.pipeline, localPipelineIds)
    ? runsTarget(`pipeline:${item.pipeline.id}`)
    : null;
}

// What an issue's Plan stage embeds. A plan attached to it shows whichever repository is open,
// as the plans' routes serve them all. With a Plan Gate too, `planSubMode` says which of the two
// shows. A gate of another repository is not embedded: its card leads there (#245).
function planStageTarget(item, stage, planSubMode, localPipelineIds) {
  const attached = item.plan?.id ? planTarget(item) : null;
  // Another repository's lane that ended while it planned: its card says so (#359).
  if (endedElsewhere(item, stage) && planSubMode !== "plan") return null;

  const gate = planGateOf(item, localPipelineIds);
  if (!gate || (attached && planSubMode === "plan")) return attached;

  return gate.here ? runsTarget(`pipeline:${gate.pipe.id}`) : null;
}

const isPlanStage = (stage) => stage?.kind === "plan" || stage?.kind === "planJudge";

// The lane pipeline whose plan issue `item`'s Plan stage shows, as `{ pipe, here }`, or null.
// `here`: it runs in the project open in this window and can be embedded; any of its plan
// stages counts. Else, one of another repository counts only while its plan waits at the gate
// or is being drafted, the page leading there (`buildPlanBridgeStage`).
export function planGateOf(item, localPipelineIds = null) {
  const pipe = item?.pipeline;
  if (!pipe?.id) return null;

  if (item.isActiveRepo) {
    if (!isEmbeddablePipeline(pipe, localPipelineIds)) return null;

    const planned = pipe.status === "awaitingGate" || pipe.stages?.some(isPlanStage);

    return planned ? { pipe, here: true } : null;
  }

  const drafting = pipe.status === "running" && isPlanStage(pipe.stages?.[pipe.currentStage ?? 0]);

  return pipe.status === "awaitingGate" || drafting ? { pipe, here: false } : null;
}

// Whether an Issue's `plan` stage has BOTH a Hard-Lane Plan Gate and an attached Draft Plan.
// So has one of another repository whose lane stopped or failed while it planned
// (`endedElsewhere`): its card first, then the attached plan.
export function hasDualPlanModes(item, stage, { localPipelineIds = null } = {}) {
  if (!item || item.kind !== "issue" || stage?.id !== "plan" || !item.plan?.id) return false;
  return Boolean(planGateOf(item, localPipelineIds)) || endedElsewhere(item, stage);
}

// What a pull request's page says of a fix of it that is not pushed (`unpushedFixOf` in
// hub-model-pipelines.js): `{ pipelineId, text, shown }`, or null when none waits. `shown` is
// whether the page shows the fix's thread in place of its own pipeline: as the engineer `chose`
// of this fix (`{ pipelineId, shown }`; a choice of an earlier fix says nothing of a later one),
// and until then when pushing it is what the Review stage, the one open, waits for: commits of
// the page's own pipeline, the newer, go first. A fix made on a
// head the pull request moved on from (`outdated`) is said to be out of date, and never leads.
export function fixNoticeOf(item, stage, chose = null) {
  const fix = item?.unpushedFix ?? null;
  if (!fix || !item.isActiveRepo) return null;

  const pushes = stage?.id === "review_ci" && stage.next === "push" && Boolean(stage.unpushedFix);
  const leads = pushes && !hasUnpushedStageCommits(item);
  const shown = chose?.pipelineId === fix.pipelineId ? chose.shown : leads;
  const by = fix.agent || "an agent";
  const [the, an] = fix.opened ? ["The work", "The work"] : ["The earlier fix", "An earlier fix"];
  const text = fix.outdated
    ? shown
      ? `${the} by ${by}, out of date: the pull request moved on after it`
      : `${an} by ${by} is out of date: the pull request moved on after it`
    : shown
      ? `The fix by ${by}, not pushed yet`
      : `A fix by ${by} is not pushed yet`;

  return { pipelineId: fix.pipelineId, text, shown, outdated: Boolean(fix.outdated) };
}

// What the Review stage of a pull request says of the fix its Work side holds, while that side is
// not `shown`: its commits were made on a head the pull request moved on from, so no push can
// send them. As `fixNoticeOf`, with `own`, or null. An issue's page says nothing of it: its lane
// leads to the pull request.
export function ownFixNoticeOf(item, stage, shown) {
  const fix = item?.kind === "pr" ? item.pipeline : null;
  if (shown || !fix?.writablePr || stage?.id !== "review_ci") return null;
  if (isPipelineActive(fix) || item.liveRun) return null;
  if (effectiveStagePr(item, fix)?.state !== "open") return null;
  if (stageCommitsState(item) !== "outdated") return null;

  const text = "The last fix is out of date: the pull request moved on after it";

  return { pipelineId: fix.id, text, shown: false, outdated: true, own: true };
}

// An issue's text without what is no edit of it: a task ticked off, or a line's end.
const taskOf = (text) =>
  text
    .split("\n")
    .map((line) => line.trimEnd().replace(/^([ \t>]*(?:[-*+]|\d+[.)])[ \t]+)\[[xX]\]/, "$1[ ]"))
    .join("\n")
    .trim();

const isEdited = (was, now) => was !== now && taskOf(was ?? "") !== taskOf(now ?? "");

// What the page of issue `item` says over each of its stages but Triage, whose page holds the
// issue's words: that it was edited, or closed, on GitHub after the work here on it began
// (`issueWords` of its pipeline keeps what it said then, where that is not the pipeline's own
// title and body, as with a plan's). `{ text, closed }`, or null, as when that work was dropped, or
// its pull request merged, which closes the issue.
export function issueNoticeOf(item, stage) {
  const pipe = item?.kind === "issue" && item.isActiveRepo ? item.pipeline : null;
  if (!pipe || !item.hubItem || stage?.id === "triage" || isItemLaneDiscarded(item)) return null;

  const pr = effectiveStagePr(item, pipe);
  if (pr?.state === "merged") return null;

  if (item.hubItem.closedOnGitHub) {
    // Its pull request left the list with it: how that ended is still being read.
    if (pr?.state === "open" && !item.linkedPrItem) return null;

    return { text: "The issue was closed on GitHub after this work began", closed: true };
  }

  const { issueWords } = pipe;
  // One made up of the pipeline, and a pipeline that kept no words, tell of no edit.
  if (item.hubItem.synthetic || !issueWords) return null;

  const isRenamed = isEdited(issueWords.title ?? pipe.title, item.hubItem.title);
  const isRewritten = isEdited(issueWords.body ?? pipe.body, item.hubItem.body);
  if (!isRenamed && !isRewritten) return null;

  const what =
    isRenamed && isRewritten
      ? "title and description were"
      : isRenamed
        ? "title was"
        : "description was";

  return { text: `The issue's ${what} edited after this work began`, closed: false };
}

// Whether the embedded side of an issue's Review stage is the work that built it: so it is
// unless a pipeline of the pull request's own, its review or its fix, is there to show, and
// while the work's own run waits for an answer. That side is then the way back to the work, and
// the stage's own page is the review.
export function reviewEmbedsBuild(item, { localPipelineIds = null } = {}) {
  if (item?.kind !== "issue") return false;

  return (
    !isEmbeddablePipeline(item.prReviewPipeline, localPipelineIds) ||
    (Boolean(item.ownRunAsks) && reviewPipeOf(item, localPipelineIds) === item.pipeline)
  );
}

// Whether the embedded side of the Review stage is work, that built the pull request or fixed
// it, not a review of it: the stage's own page is then the review.
export function reviewEmbedsWork(item, { localPipelineIds = null } = {}) {
  if (item?.kind === "pr") return Boolean(reviewPipeOf(item, localPipelineIds)?.writablePr);

  return reviewEmbedsBuild(item, { localPipelineIds });
}

// Whether GitHub has all that the fix of pull request `item`, done here, made, and nothing of it
// is left to deal with: no run after it that did not end well, and no review of it, made here,
// that did not or that found something.
function isFixOver(item, localPipelineIds) {
  const { latestRun, postFixReview } = item;
  const fix = reviewPipeOf(item, localPipelineIds);
  if (!reviewEmbedsWork(item, { localPipelineIds }) || fix.status !== "completed") return false;
  if (latestRun && latestRun.status !== "ended") return false;
  if ((latestRun?.endReason ?? "end_turn") !== "end_turn") return false;

  const review = summarizePostFixReview(postFixReview);
  if (review.live || review.failed || review.stopped || review.findings > 0) return false;

  return Boolean(effectiveStagePr(item, fix)) && stageCommitsState(item) === "none";
}

// Which side of the Review stage opens: "embedded", a pipeline of the pull request, or "ci",
// the stage's own page: the pull request, how ready it is and its checks, whose Fix is what one
// in conflict or with a red check waits for. An issue whose embedded side would be the work
// that built it opens on its own page, so that a pull request once open is what shows, not the
// build again; so does a pull request whose fix is over (`isFixOver`). A pipeline of the pull
// request that failed keeps its run in view, with its error and Retry, and so does a run that
// asks something or still changes the work: its own page would have nothing to answer it with.
export function reviewSubModeFor(item, stage, { localPipelineIds = null } = {}) {
  if (stage?.id !== "review_ci") return "embedded";

  const pr = item.kind === "pr" ? item.hubItem : item.linkedPrItem;
  if (stage.byChecks && prQuickFixAction(pr)) return "ci";
  if (stage.next === "respond" || stage.next === "work") return "embedded";

  if (reviewEmbedsBuild(item, { localPipelineIds })) return "ci";

  return item.kind === "pr" && isFixOver(item, localPipelineIds) ? "ci" : "embedded";
}

// The pipeline of issue `item` that built the pull request it has, when it can be embedded.
function buildPipeOf(item, localPipelineIds) {
  const pipe = item.pipeline;
  if (!isEmbeddablePipeline(pipe, localPipelineIds)) return null;

  return item.linkedPrItem || effectiveStagePr(item, pipe) ? pipe : null;
}

// The pipeline the Review stage of `item`, an issue or a pull request, embeds, or null: of an
// issue whose own run waits for an answer the one that built it, which has the question. A fix
// that was discarded gives way to the review beside it, which may still be posted.
function reviewPipeOf(item, localPipelineIds) {
  const asking = item.ownRunAsks ? buildPipeOf(item, localPipelineIds) : null;
  if (asking) return asking;

  const review = item.prReviewPipeline;
  if (isFixDropped(item) && isEmbeddablePipeline(review, localPipelineIds)) return review;

  const own = item.kind === "pr" ? item.pipeline : review;
  if (isEmbeddablePipeline(own, localPipelineIds)) return own;

  return item.kind === "pr" ? null : buildPipeOf(item, localPipelineIds);
}

// The work of the open project that the Review or the Merge stage of `item` can show instead of
// its own page, as a runs key, or null.
export function availableEmbeddedKeyForStage(item, stage, { localPipelineIds = null } = {}) {
  if (!item?.isActiveRepo || !["issue", "pr"].includes(item.kind)) return null;

  let pipe = null;
  if (stage?.id === "review_ci") {
    pipe = reviewPipeOf(item, localPipelineIds);
  } else if (stage?.id === "merge") {
    if (item.kind === "pr") return prMergeKey(item, localPipelineIds);

    const fix = item.prReviewPipeline;
    pipe =
      fix?.writablePr && isEmbeddablePipeline(fix, localPipelineIds)
        ? fix
        : buildPipeOf(item, localPipelineIds);
  } else {
    return null;
  }

  if (pipe) return `pipeline:${pipe.id}`;

  return item.thread?.id ? `thread:${item.thread.id}` : null;
}

// The run of `item`'s pipeline, of another repository, that its Stop stops there (issue
// #340): the one that waits for the engineer, else the one at work while the pipeline runs in
// this process. Null when nothing of it runs here: another Postil process's runner no route
// of this one reaches.
export function runToStopOf(item) {
  const pipe = item?.pipeline;
  if (item?.isActiveRepo || !pipe?.id || pipe.runsElsewhere) return null;
  if (pipe.waiting?.runId) return pipe.waiting.runId;

  return pipe.status === "running" ? (pipe.activeRunId ?? null) : null;
}

// How pipeline `pipe` of `repoName`, another repository, stands there: `title` for its card,
// `state` for its hint, null while it runs, and `why` one switches there.
export function standsElsewhere(pipe, repoName) {
  const { title, ...stands } = STANDS[pipe.status] ?? {
    title: "It runs",
    state: null,
    why: "to follow it",
  };

  return { title: `${title} in ${repoName}`, ...stands };
}

const STANDS = {
  completed: { title: "Built", state: "is done there", why: "to see its work" },
  needsDecision: {
    title: "Needs your decision",
    state: "stopped there for your decision",
    why: "to decide",
  },
  failed: { title: "Failed", state: "failed there", why: "to see its work" },
  stopped: { title: "Stopped", state: "stopped there", why: "to see its work" },
};

// The stage of `item`, of another repository, where its pipeline stopped or failed there, or
// null: for an issue, Plan when it ended while it planned, else Implement
// (`issueStageOfPipeline`); for a pull request, the Fix stage of its fix (`writablePr`).
export function endedStageElsewhere(item) {
  const pipe = item?.pipeline;
  if (item?.isActiveRepo || !pipe?.id) return null;
  if (pipe.status !== "failed" && pipe.status !== "stopped") return null;
  if (item.kind === "issue") return issueStageOfPipeline(pipe);

  return item.kind === "pr" && pipe.writablePr ? "fix" : null;
}

// Whether `stage` of `item`, of another repository, is where its pipeline stopped or failed:
// nothing runs there, and its card says so (`buildEndedElsewhereCard`). A Hard lane that ended
// while it built keeps its Plan stage, which it passed, as it was. One that ended while it
// planned says so on its Plan stage over an attached plan too, which the stage's Plan side
// still shows (`hasDualPlanModes`), while Retry can run it again: once its thread has ended (a
// plan discarded at its gate), the attached plan is the stage again, to start over from.
export function endedElsewhere(item, stage) {
  if (!stage?.id || stage.id !== endedStageElsewhere(item)) return false;
  const pipe = item.pipeline;
  return stage.id !== "plan" || !item.plan || canRetryPipeline(pipe, pipe.threadState ?? null);
}

// The stages of an issue's lane after the one where it ended (`endedStageElsewhere`).
const STAGES_AFTER = { plan: ["implement", "open_pr"], implement: ["open_pr"] };

// The stage where the pipeline of `item`, an issue of another repository, stopped or failed,
// when `stage` comes after it: nothing reached `stage` (issue #359). Else null.
export function endedBeforeElsewhere(item, stage) {
  const at = item?.kind === "issue" ? endedStageElsewhere(item) : null;
  return at && STAGES_AFTER[at].includes(stage?.id) ? at : null;
}

// What the stage where pipeline `pipe` ended says of why (`error` of its stage, as
// src/hub/pipelines.rs sums it up): the stage it is on, else the last that says; or null.
export function endedStageError(pipe) {
  const stages = pipe?.stages ?? [];
  return (
    stages[pipe?.currentStage]?.error ?? stages.findLast((stage) => stage.error)?.error ?? null
  );
}
