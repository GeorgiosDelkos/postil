// The runs of the open project as the Hub's items read them (hub-model.js): which runs belong to
// one piece of work, the one at work now, the last one, and the review after it.

import { isLive } from "./run.js";
import { reviewOf } from "./run-review.js";

const MAX_CHAIN_NODES = 256;

export function runNumber(id) {
  const n = Number(/^R(\d+)$/.exec(id ?? "")?.[1]);
  return Number.isFinite(n) ? n : 0;
}

// Normalizes `RunView` (`followUp.of`) and `RunIndexEntry` (`followUpOf`).
export function followUpParentOf(run) {
  return run?.followUp?.of ?? run?.followUpOf ?? null;
}

// Normalizes `RunView` (`review.of`) and `RunIndexEntry` (`reviewOf`).
export function reviewTargetOf(run) {
  return run?.review?.of ?? run?.reviewOf ?? null;
}

// `runs` as the joins look them up: `all` of them, the `full` ones (`RunView`, which hold their
// entries), `byId`, and the follow-ups of each run (`childrenOf: Map<id, Run[]>`).
export function indexRuns(runs) {
  const all = runs ?? [];
  const byId = new Map();
  const childrenOf = new Map();
  for (const run of all) {
    if (!run?.id) continue;

    byId.set(run.id, run);
    const parent = followUpParentOf(run);
    if (!parent) continue;

    const siblings = childrenOf.get(parent);
    if (siblings) siblings.push(run);
    else childrenOf.set(parent, [run]);
  }

  return { all, full: all.filter((run) => Array.isArray(run?.entries)), byId, childrenOf };
}

// The ids `roots` and those of every follow-up under them, breadth first, so that sibling
// retries and branched follow-ups are all in.
function chainIds(roots, { childrenOf }) {
  const ids = new Set(roots.filter(Boolean));
  let steps = 0;

  // A set's loop also reaches what is added to it meanwhile.
  for (const id of ids) {
    if (steps >= MAX_CHAIN_NODES) break;

    steps += 1;
    for (const child of childrenOf.get(id) ?? []) ids.add(child.id);
  }

  return ids;
}

// The ids of every run of `pipeline`: its stages', those before them, and their follow-ups.
export function pipelineRunIds(pipeline, index) {
  const { id, implementRunId, activeRunId, stages, historyRunIds } = pipeline;
  const roots = [id, implementRunId, activeRunId];

  return chainIds(
    [...roots, ...(stages ?? []).map((stage) => stage.runId), ...(historyRunIds ?? [])],
    index,
  );
}

const newestOf = (runs) =>
  runs.reduce(
    (newest, run) => (newest && runNumber(run.id) <= runNumber(newest.id) ? newest : run),
    null,
  );

// The latest peer review of the thread whose first run is `rootId`: from the full runs
// (`reviewOf`), else from the summaries (`RunIndexEntry`), which hold no findings.
function threadReview(rootId, index) {
  const fullReview = reviewOf(rootId, index.full);
  if (fullReview) return fullReview;

  const stages = index.all
    .filter((run) => reviewTargetOf(run) === rootId)
    .sort((a, b) => runNumber(a.id) - runNumber(b.id));
  if (stages.length === 0) return null;

  const stopped = stages.some(
    (stage) =>
      (!isLive(stage) && stage.status !== "ended") ||
      (stage.endReason && stage.endReason !== "end_turn"),
  );

  return {
    stages,
    live: stages.some((stage) => isLive(stage)),
    stopped,
    findings: [],
    findingsCount: 0,
  };
}

// Of `runs`, the work of the thread `rootId`: the newest live run, else the live stage of its
// review (`liveRun`), the newest run (`latestRun`), and the review (`postFixReview`).
function workOf(rootId, runs, index) {
  const postFixReview = threadReview(rootId, index);
  const liveRun =
    newestOf(runs.filter((run) => isLive(run))) ??
    postFixReview?.stages?.find((stage) => isLive(stage)) ??
    null;

  return { liveRun, latestRun: newestOf(runs), postFixReview };
}

// The runs of `pipeline` (`workOf`) and `workAt`, the number of the last one that could change
// the work: none of a pipeline that only reads, of a stage that only reads, or of a review. A
// review before it is of older work. The server sets a review's `review.of` to the pipeline's id.
export function pipelineWork(pipeline, index) {
  if (!pipeline) return { liveRun: null, latestRun: null, postFixReview: null, workAt: 0 };

  const runs = [...pipelineRunIds(pipeline, index)].map((id) => index.byId.get(id)).filter(Boolean);
  const changes = pipeline.kind === "issue" || Boolean(pipeline.writablePr);
  const readers = new Set(
    (pipeline.stages ?? []).filter((stage) => stage.readOnly).map((stage) => stage.runId),
  );
  const writers = runs.filter(
    (run) => changes && !reviewTargetOf(run) && !run.readOnly && !readers.has(run.id),
  );

  return {
    ...workOf(pipeline.id, runs, index),
    workAt: Math.max(0, ...writers.map((run) => runNumber(run.id))),
  };
}

// The runs of the thread that began with run `root`, and its follow-ups (`workOf`).
export function threadWork(root, index) {
  const runs = [...chainIds([root.id], index)].map((id) => index.byId.get(id));
  return workOf(root.id, runs, index);
}

// The run of another repository's pipeline that waits for the engineer's answer, as the Hub
// says of it (`waiting`, src/hub/pipelines.rs): the page reads no run of that repository, and
// would show the pipeline as at work. Null when none waits.
export function waitingRunOf(pipeline) {
  const waiting = pipeline?.waiting;
  if (!waiting?.runId) return null;
  return {
    id: waiting.runId,
    status: "waiting",
    needsAttention: true,
    agent: waiting.agent ?? null,
    startedAt: waiting.startedAt ?? null,
    waitingFor: { kind: waiting.kind, title: waiting.title ?? "" },
  };
}
