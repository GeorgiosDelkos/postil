// The pipelines of the Hub's items (hub-model.js): which one an item stands for, which it tells of
// beside it, and which still show though GitHub's list lacks their item.

import { unpushedState } from "./hub.js";
import { isPipelineActive } from "./runs-overview.js";

const byNewest = (a, b) => (b.createdAt ?? 0) - (a.createdAt ?? 0);

// The review of a pull request to tell of beside a newer pipeline that may write: the newest one
// submitted (so an older failed review never hides a posted one), else the newest that only
// reads.
export function pickReadOnlyReview(list) {
  const readOnly = (list ?? []).filter((pipe) => !pipe.writablePr);
  const submitted = readOnly
    .filter((pipe) => pipe.prReviewSubmitted)
    .toSorted(
      (a, b) =>
        (b.prReviewSubmitted.submittedAt ?? 0) - (a.prReviewSubmitted.submittedAt ?? 0) ||
        byNewest(a, b),
    );

  return submitted[0] ?? readOnly.toSorted(byNewest)[0] ?? null;
}

// The work of another pipeline of the same pull request that GitHub does not have: of `list`,
// the pull request's pipelines, the newest that may write, is not `shown` (the one the item
// stands for, whose own thread the item already reads) and is not at work, whose thread holds
// commits GitHub lacks (`unpushedState`, of `item`, the Hub's copy of the pull request).
// `{ pipelineId, threadId, agent, outdated }`, or null. A review started after a fix takes the
// fix's place on the item, and the fix's commits would otherwise wait where nothing says so.
// `outdated` when they were made on a head the pull request moved on from: their push would be
// refused, so a fix that may still be pushed is told of before a newer one that is out of date.
export function unpushedFixOf(list, threads, shown = null, item = null) {
  const waiting = (list ?? [])
    .filter((pipe) => pipe.writablePr && pipe.id !== shown?.id && !isPipelineActive(pipe))
    .map((pipe) => {
      const thread = threads?.[pipe.id] ?? null;
      const pr = thread?.pullRequest ?? null;
      const open = thread && thread.state !== "discarded" && pr?.state === "open";

      return { pipe, state: open ? unpushedState(pr, thread.tip, item) : "none" };
    })
    .filter(({ state }) => state !== "none")
    .map(({ pipe, state }) => ({ pipe, outdated: state === "outdated" }))
    .toSorted((a, b) => Number(a.outdated) - Number(b.outdated) || byNewest(a.pipe, b.pipe));
  if (waiting.length === 0) return null;

  const { pipe, outdated } = waiting[0];
  const agent = (pipe.stages ?? []).findLast((stage) => !stage.readOnly && stage.agent)?.agent;

  return { pipelineId: pipe.id, threadId: pipe.id, agent: agent ?? "", outdated };
}

const waitsForEngineer = (pipe) =>
  pipe.status === "awaitingGate" || pipe.status === "needsDecision";

function pipelineRank(pipe) {
  if (isPipelineActive(pipe)) return 2;

  return waitsForEngineer(pipe) ? 1 : 0;
}

// The pipeline of `list` its item stands for: one at work, else one that waits for the
// engineer, else the newest.
export function pickBestPipeline(list) {
  const ranked = (list ?? []).toSorted(
    (a, b) => pipelineRank(b) - pipelineRank(a) || byNewest(a, b),
  );
  return ranked[0] ?? null;
}

// The states of a thread that has ended.
const ENDED = ["applied", "discarded"];

// Whether `thread`, whose pull request merged or closed, still holds commits that were never
// pushed: they are nowhere else, and Postil retires no such thread by itself (src/run/ending.rs,
// `retire_if_safe`).
export function keepsUnpushed(thread) {
  const pushed = thread?.pullRequest?.lastPushed;

  return Boolean(pushed && thread.tip && thread.tip !== pushed && !ENDED.includes(thread.state));
}

// Whether local pipeline `pipe`, whose thread is `thread`, shows though GitHub's list lacks its
// item: one at work or that needs the engineer, or whose page is open (`pinnedIds`), never one
// finished long ago. One that failed is done with once its thread was discarded or applied: it
// cannot be tried again, and holds no work.
export function showsWithoutItem(pipe, thread, pinnedIds) {
  if (pinnedIds.has(pipe.id)) return true;

  const prState = thread?.pullRequest?.state ?? null;
  if (prState === "merged" || prState === "closed") return keepsUnpushed(thread);
  if (isPipelineActive(pipe) || waitsForEngineer(pipe)) return true;
  if (pipe.status === "failed" && !ENDED.includes(thread?.state)) return true;
  if (prState === "open") return true;
  if (pipe.status !== "completed") return false;

  const reviewToSubmit =
    pipe.kind === "pullRequest" &&
    !pipe.writablePr &&
    !pipe.prReviewSubmitted &&
    thread?.state !== "discarded";

  return reviewToSubmit || thread?.state === "open" || thread?.state === "evicted";
}

// Whether `pipeline`, whose thread is `thread`, is at hand here to push and merge the pull
// request its thread opened: a pipeline of this Postil, its thread open or evicted.
export function opensHere(pipeline, thread) {
  if (!pipeline?.id || pipeline.runsElsewhere || thread?.id !== pipeline.id) return false;
  return Boolean(thread.pullRequest) && ["open", "evicted"].includes(thread.state);
}
