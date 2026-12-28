// The pipelines of the Hub's items (hub-model.js): which one an item stands for, which it tells of
// beside it, and which still show though GitHub's list lacks their item.

import { unpushedState } from "./hub.js";
import { THREAD_ENDED, keepsUnpushed } from "./pipeline-rules.js";
import { autopilotAsksWhy, isPipelineActive } from "./runs-overview.js";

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

// The review of a pull request whose findings its page shows: of `list`, its pipelines, the newest
// that only reads. One that failed, was stopped or still runs, and found nothing so far, says
// nothing of the pull request, and leaves that to the one before it.
export function pickFoundReview(list) {
  const saysSomething = (pipe) => pipe.status === "completed" || pipe.findings?.length > 0;
  const reviews = (list ?? []).filter((pipe) => !pipe.writablePr && saysSomething(pipe));

  return reviews.toSorted(byNewest)[0] ?? null;
}

// `item`, the Hub's copy of the pull request whose pipelines `list` holds, with the head Postil
// itself last pushed (a thread's `lastPushed`, at `lastPushedAt`) where the Hub has not read a
// later one: until its next sync the Hub holds the head from before the push.
function withPushedHead(list, threads, item) {
  const [newest] = (list ?? [])
    .map((pipe) => threads?.[pipe.id]?.pullRequest)
    .filter((pr) => pr?.lastPushed && pr.lastPushedAt)
    .toSorted((a, b) => b.lastPushedAt - a.lastPushedAt);
  const read = item?.settling ? 0 : (item?.headAsOf ?? 0);
  if (!newest || read >= newest.lastPushedAt) return item;

  const { lastPushed: headOid, lastPushedAt: headAsOf } = newest;

  return { ...item, headOid, headAsOf, settling: false };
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
  const known = withPushedHead(list, threads, item);
  const waiting = (list ?? [])
    .filter((pipe) => pipe.writablePr && pipe.id !== shown?.id && !isPipelineActive(pipe))
    .map((pipe) => {
      const thread = threads?.[pipe.id] ?? null;
      const pr = thread?.pullRequest ?? null;
      const open = thread && thread.state !== "discarded" && pr?.state === "open";

      return { pipe, state: open ? unpushedState(pr, thread.tip, known) : "none" };
    })
    .filter(({ state }) => state !== "none")
    .map(({ pipe, state }) => ({ pipe, outdated: state === "outdated" }))
    .toSorted((a, b) => Number(a.outdated) - Number(b.outdated) || byNewest(a.pipe, b.pipe));
  if (waiting.length === 0) return null;

  const { pipe, outdated } = waiting[0];
  const asks = autopilotAsksWhy(pipe);

  return { pipelineId: pipe.id, threadId: pipe.id, agent: writerOf(pipe), outdated, asks };
}

// The agent that last wrote in `pipe`, or "".
const writerOf = (pipe) =>
  (pipe.stages ?? []).findLast((stage) => !stage.readOnly && stage.agent)?.agent ?? "";

// As `unpushedFixOf`, the work of `pipe`, the issue's pipeline that opened pull request `item`,
// when it is out of date, or null: the pull request's page tells of nothing else of it. `opened`
// tells it from a fix.
export function outdatedOpenerOf(pipe, thread, item) {
  const pr = thread?.pullRequest;
  if (isPipelineActive(pipe) || pr?.state !== "open") return null;
  if (unpushedState(pr, thread.tip, item) !== "outdated") return null;

  const of = { pipelineId: pipe.id, threadId: pipe.id, agent: writerOf(pipe) };

  return { ...of, outdated: true, asks: null, opened: true };
}

// The pipelines of the open project, at `root`, that the Hub's list `hub` tells of and `known`,
// the project's own, lacks or has at another status or stage, as one text: another window
// started or moved them on, which tells this one nothing. Empty when there is none.
export function pipelinesToRead(hub, root, known) {
  const standing = (pipe) => `${pipe.status} ${pipe.currentStage ?? 0}`;
  const had = new Map((known ?? []).map((pipe) => [pipe.id, standing(pipe)]));

  return (hub?.items ?? [])
    .filter((item) => item.repoPath === root && item.pipeline?.id)
    .filter(({ pipeline }) => had.get(pipeline.id) !== standing(pipeline))
    .map(({ pipeline }) => `${pipeline.id} ${standing(pipeline)}`)
    .join(", ");
}

const waitsForEngineer = (pipe) =>
  pipe.status === "awaitingGate" || pipe.status === "needsDecision";

function pipelineRank(pipe) {
  if (isPipelineActive(pipe)) return 2;

  return waitsForEngineer(pipe) ? 1 : 0;
}

// The pipeline of `list` its item stands for: one at work, else one that waits for the
// engineer, else one whose pull request ended before its commits were pushed (its thread in
// `threads`): nothing else leads to them. Else the newest.
export function pickBestPipeline(list, threads = {}) {
  const keeps = (pipe) => Number(keepsUnpushed(threads[pipe.id]));
  const ranked = (list ?? []).toSorted(
    (a, b) => pipelineRank(b) - pipelineRank(a) || keeps(b) - keeps(a) || byNewest(a, b),
  );
  return ranked[0] ?? null;
}

// Whether local pipeline `pipe`, whose thread is `thread`, shows though GitHub's list lacks its
// item: one at work or that needs the engineer, or whose page is open (`pinnedIds`), never one
// finished long ago. One that failed or was stopped is done with once its thread was discarded or
// applied: it cannot be tried again, and holds no work.
export function showsWithoutItem(pipe, thread, pinnedIds) {
  if (pinnedIds.has(pipe.id)) return true;

  if (isPipelineActive(pipe)) return true;

  const prState = thread?.pullRequest?.state ?? null;
  if (prState === "merged" || prState === "closed") return keepsUnpushed(thread);
  if (waitsForEngineer(pipe)) return true;
  if (["failed", "stopped"].includes(pipe.status) && !THREAD_ENDED.includes(thread?.state)) {
    return true;
  }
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

// The run to open with `pipe`, or null for the pipeline as a whole. Only one under way is shown as
// its run: a plan at its gate, a decision to make, a stop or finished work is shown whole, with
// what is asked of the engineer about it, which its last run (`activeRunId` still) does not say.
export function runToShowOf(pipe) {
  return pipe.status === "running" ? (pipe.activeRunId ?? null) : null;
}
