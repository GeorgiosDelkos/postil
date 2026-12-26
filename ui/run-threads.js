// Which of the runs read make up a thread, and its latest turn. Apart from the document, so
// `node --test` runs it.

import { isLive } from "./run.js";

// The runs of the thread run `id` is in, among `views` (every run read so far): the run of
// notes it started from, then its follow-ups in the order they were sent (src/run.rs,
// `follow_up`). A follow-up whose earlier run is not read yet starts a thread of its own
// until it is.
export function threadOf(id, views) {
  const roots = rootsOf(views);
  const root = roots.get(id);
  if (root === undefined) return [];

  return views
    .filter((view) => !view.review && roots.get(view.id) === root)
    .sort((a, b) => runNumber(a) - runNumber(b));
}

// The latest run of the thread that goes on from run `id`, by its id, among `summaries`
// (work-tree-runs.js, `summarizeRuns`): known from the list of runs before the runs are read.
export function threadEnd(id, summaries) {
  const thread = new Set([id]);
  const byNumber = summaries.toSorted((a, b) => runNumber(a) - runNumber(b));
  for (const run of byNumber) if (!run.review && thread.has(run.followUpOf)) thread.add(run.id);

  return [...thread].at(-1);
}

// The run that the thread of run `id` started from, by its id, among `summaries`: a follow-up goes
// on from the run it follows, and a review's run is of the thread it reviews. The count only stops
// a log edited into a loop.
export function threadRoot(id, summaries) {
  const byId = new Map(summaries.map((run) => [run.id, run]));
  let at = id;
  for (let seen = 0; seen < summaries.length; seen += 1) {
    const run = byId.get(at);
    const before = run?.followUpOf ?? run?.review?.of;
    if (!before) break;

    at = before;
  }

  return at;
}

// Each thread's latest run among `views`, by the id of the run it started from. The Run tab
// reads it once per draw, rather than `threadOf` once per card.
export function latestOfThreads(views) {
  const roots = rootsOf(views);
  const latest = new Map();
  for (const view of views) {
    if (view.review) continue;

    const root = roots.get(view.id);
    const known = latest.get(root);
    if (!known || runNumber(view) > runNumber(known)) latest.set(root, view);
  }

  return latest;
}

// What the changes view, showing runs `from` to `to`, follows of their thread among `views`
// (docs/design.md, "The changes view"): `{ from, to, settled }` when `to` is the thread's latest
// turn, `settled` whether that turn is over (its snapshot taken), else null, as a range that
// ends before the thread's latest turn was asked for on purpose.
export function threadTip(from, to, views) {
  const tip = threadOf(from, views).at(-1);
  if (tip?.id !== to) return null;
  return { from, to, settled: !isLive(tip) };
}

// Where the changes view goes once runs `views` changed, while it follows `followed`
// (`threadTip`): the `{ from, to, settled }` to show now, a later turn of the thread or the same
// one now over, or null while what it shows stands.
export function followTip(followed, views) {
  const thread = threadOf(followed.from, views);
  const tip = thread.at(-1);
  if (!tip || !thread.some((view) => view.id === followed.to)) return null;

  const settled = !isLive(tip);
  if (tip.id === followed.to && (followed.settled || !settled)) return null;

  return { from: followed.from, to: tip.id, settled };
}

// The id of the run each of `views` started its thread from, by id. A follow-up names an
// older run, so each walk ends; the count only stops a log edited into a loop.
function rootsOf(views) {
  const byId = new Map(views.map((view) => [view.id, view]));
  const roots = new Map();
  for (const view of views) {
    let at = view;
    for (let seen = 0; at.followUp && byId.has(at.followUp.of) && seen < views.length; seen += 1) {
      at = byId.get(at.followUp.of);
    }
    roots.set(view.id, at.id);
  }

  return roots;
}

export const runNumber = (view) => Number(view.id.slice(1));
