// The work tree of the left rail and the Work view: every piece of work (the pipelines of issues
// and pull requests, the threads of notes and questions, the open notes) with what is under it.
// Kept free of the DOM, so it is tested with `node --test`.

import { waitsToSend } from "./run.js";
import { treeNode } from "./work-tree-node.js";
import { onlyReviews, pipelineNode, pipelineTailId } from "./work-tree-pipeline.js";
import { runNumber, runsBy, summarizeRuns, waitsForYou } from "./work-tree-runs.js";
import { threadNode } from "./work-tree-thread.js";

// How many finished items Done lists when the sidebar is shown outside the Work view.
const DONE_SHOWN = 6;

// Builds the work tree. `pipelines` are the pipelines, `runIndex` the runs as `GET /api/runs`
// lists them, `knownViews` the views read and `liveRuns` those of the runs under way, and `notes`
// the notes. `failure(id)` is why a run cannot be read, and `threadOf(id)` a thread as the server
// gives it, or null. Done lists the newest `DONE_SHOWN`, or `everything`.
//
// Each root of `allRoots` is in one of `needsYou`, `working`, `openPrs` and `done`, newest first;
// `openNotes` is the node of the notes not sent yet, or null.
export function buildWorkTree({
  pipelines = [],
  runIndex = [],
  knownViews = [],
  liveRuns = [],
  notes = [],
  failure = () => null,
  threadOf = null,
  everything = false,
}) {
  const byId = summarizeRuns({ runIndex, knownViews, liveRuns, failure });
  const runs = {
    byId,
    followUps: runsBy(byId.values(), (run) => run.followUpOf),
    reviews: runsBy(byId.values(), (run) => run.review?.of),
    knownViews,
    threadOf,
  };

  const pipelineNodes = pipelines.map((pipeline) => pipelineNode(pipeline, runs));
  markEarlierReviews(pipelineNodes);

  // A pipeline's runs are under it, and never a thread of their own.
  const ofPipelines = new Set(pipelines.flatMap(runIdsOf));
  const threadNodes = [...byId.values()]
    .filter((run) => startsThread(run) && !ofPipelines.has(run.id))
    .sort((a, b) => runNumber(b.id) - runNumber(a.id))
    .map((run) => threadNode(run, runs));

  const allRoots = [...pipelineNodes, ...threadNodes];
  const groups = { needsYou: [], working: [], openPrs: [], done: [] };
  for (const node of allRoots) groups[groupOf(node)].push(node);

  const numberOf = ({ meta }) => runNumber(meta.pipelineId ?? meta.threadId);
  for (const group of Object.values(groups)) group.sort((a, b) => numberOf(b) - numberOf(a));

  return {
    openNotes: openNotesNode(notes.filter(waitsToSend).length),
    ...groups,
    openPrsCount: groups.openPrs.length,
    done: everything ? groups.done : groups.done.slice(0, DONE_SHOWN),
    doneCount: groups.done.length,
    allRoots,
  };
}

function groupOf({ meta }) {
  if (meta.needsYou) return "needsYou";
  if (meta.working) return "working";

  return meta.isOpenPr ? "openPrs" : "done";
}

// Whether `run` starts a thread of the engineer's: no reviewer, follow-up, analysis, memory or
// planning run does.
function startsThread(run) {
  return !run.review && !run.followUpOf && !run.analysis && !run.remember && !run.plan;
}

function runIdsOf({ id, stages, historyRunIds }) {
  return [id, ...(stages ?? []).map((stage) => stage.runId), ...(historyRunIds ?? [])];
}

// A pull request reviewed again has a review pipeline for each time: only the newest stands as
// the open pull request, the earlier ones are behind it, among what is done.
function markEarlierReviews(nodes) {
  const newest = new Map();
  const reviews = nodes.filter(({ meta }) => onlyReviews(meta.pipeline));
  for (const { meta } of reviews) {
    const { number, createdAt } = meta.pipeline;
    const known = newest.get(number);
    if (!known || (createdAt ?? 0) > (known.createdAt ?? 0)) newest.set(number, meta.pipeline);
  }

  for (const node of reviews) {
    const { number } = node.meta.pipeline;
    if (newest.get(number) === node.meta.pipeline || !node.meta.isOpenPr) continue;

    node.meta.isOpenPr = false;
    node.sub = `PR #${number} · Earlier review`;
  }
}

function openNotesNode(count) {
  if (count === 0) return null;

  return treeNode({
    key: "open-notes",
    kind: "open-notes",
    depth: 0,
    label: "Open Notes",
    sub: `${count} ready to send`,
    badge: String(count),
    tone: "idle",
    icon: "open",
    mark: "¶",
    meta: {},
  });
}

// What the Hub's activity dot says (`⌘1`): how much work is live, how much waits for the
// engineer, and how many notes are not sent. `liveThread(id)` is the thread live run `id` is of.
export function workBadgeState({
  pipelines = [],
  liveRuns = [],
  notes = [],
  liveThread = () => null,
}) {
  const live = liveRuns.filter((run) => !run.plan && !run.analysis && !run.remember);
  const liveIds = new Set(live.map((run) => run.id));

  // A pipeline between two stages is live without a run.
  const betweenRuns = pipelines.filter(
    ({ id, status, stages }) =>
      status === "running" &&
      !liveIds.has(id) &&
      !(stages ?? []).some((stage) => liveIds.has(stage.runId)),
  );
  const worksOn = (run, pipeline) => {
    const ids = [...runIdsOf(pipeline), pipelineTailId(pipeline)];

    return (
      [run.id, run.thread, liveThread(run.id)].includes(pipeline.id) ||
      (Boolean(run.followUp?.of) && ids.includes(run.followUp.of))
    );
  };
  const waits = (pipeline) => {
    switch (pipeline.status) {
      case "awaitingGate":
        return true;
      case "needsDecision":
        return !live.some((run) => worksOn(run, pipeline));
      case "completed":
        return onlyReviews(pipeline) && !pipeline.prReviewSubmitted;
      default:
        return false;
    }
  };

  return {
    liveCount: live.length + betweenRuns.length,
    attentionCount: pipelines.filter(waits).length + live.filter(waitsForYou).length,
    openNotesCount: notes.filter(waitsToSend).length,
  };
}
