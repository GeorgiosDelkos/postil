// The engineer's comments on what a thread of runs changed (docs/design.md, "Comments on a run's
// changes"): written in the changes view, kept by thread, and sent to its agent together, as one
// follow-up. Postil keeps them, between launches too (kept.js), until they are sent or the thread
// ends. Nothing here draws, so `node --test` runs it.

import { changeKept, keptValue, keptValues, newId } from "./kept.js";
import { lineOnly } from "./patch.js";
import { runNumber, threadEnd, threadRoot } from "./run-threads.js";
import { isPipelineActive } from "./runs-overview.js";
import { isUnfinished } from "./runs-view-parts.js";
import { pipelineTailId, runIdsOf } from "./work-tree-pipeline.js";

const STORE = "run-comments";

// How much of a commented line is quoted to the agent: a minified one is longer than the file.
const MAX_QUOTE = 300;

// The thread that takes comments on what runs `from` on changed, or null when none does: its runs
// only read, it was applied or discarded, or it has no record. `{ thread, started, after, agent,
// busy }`: its id, when its first run started, the run a follow-up goes on from, whose agent
// gets the comments, and why they cannot be sent now, or "". `index` is every run's summary
// (`GET api/runs`), and `recordOf` and `busyThread` are the run store's.
export function commentTarget(from, { index, pipelines, recordOf, busyThread }) {
  const byId = new Map(index.map((run) => [run.id, run]));
  const root = threadRoot(from, byId);
  const pipeline = pipelines.find((each) => runIdsOf(each).includes(root));
  const thread = pipeline?.id ?? root;
  const first = byId.get(thread);
  if (!first || first.analysis || first.remember) return null;

  // Not known yet, it is being read: the page is drawn again once it is.
  const record = recordOf(thread);
  if (record === null || (record && (record.mode === "read" || !isUnfinished(record)))) return null;

  const after = threadEnd(pipeline ? pipelineTailId(pipeline) : root, index);

  return {
    thread,
    started: first.startedAt ?? null,
    after,
    agent: byId.get(after)?.agent || "the agent",
    busy:
      busyThread(thread) || (isPipelineActive(pipeline) ? "The pipeline is still at work." : ""),
  };
}

// Whether run `to` left the files of its thread as they are now: no later run of it could change
// them, as one that only reads or proposes cannot. `index` and `pipelines` are as above.
export function isLatestEdit(to, { index, pipelines }) {
  const byId = new Map(index.map((run) => [run.id, run]));
  const root = threadRoot(to, byId);
  const pipeline = pipelines.find((each) => runIdsOf(each).includes(root));
  const roots = new Set(pipeline ? runIdsOf(pipeline) : [root]);
  const proposes = ({ review }) =>
    review && (review.reviewers < 2 || review.reviewer < review.reviewers);

  return !index.some(
    (run) =>
      runNumber(run) > runNumber({ id: to }) &&
      !run.readOnly &&
      !run.analysis &&
      !run.remember &&
      !proposes(run) &&
      roots.has(threadRoot(run.id, byId)),
  );
}

// The comments the page keeps for the repository `repo()` names by its folder. Each is `{ id,
// path, line, snippet, body }`, `line` being a line of the file as the runs left it and `snippet`
// its text. A thread is named by its id and when it started, as the id of a thread deleted may be
// given again.
export function runComments({ repo }) {
  const keyOf = ({ thread, started }) => JSON.stringify([repo(), thread, started]);

  const list = (target) => keptValue(STORE, keyOf(target)) ?? [];

  // Makes `change` to the list of comments kept for `target`.
  const keep = (target, change) =>
    changeKept(STORE, keyOf(target), (kept) => {
      const comments = change(kept ?? []);

      return comments.length > 0 ? comments : null;
    });

  return {
    list,

    // Adds `comment`, or with the `id` of one kept, puts it in its place. No id is given twice:
    // another window may have sent the one being edited, and written others since.
    save(target, comment) {
      const saved = { ...comment, id: comment.id ?? newId() };
      keep(target, (kept) =>
        kept.some(({ id }) => id === saved.id)
          ? kept.map((each) => (each.id === saved.id ? saved : each))
          : [...kept, saved],
      );
    },

    // Takes out the comments that still read as `gone` do: one edited meanwhile stays.
    remove(target, gone) {
      const texts = new Set(gone.map(({ id, body }) => JSON.stringify([id, body])));
      keep(target, (kept) => kept.filter(({ id, body }) => !texts.has(JSON.stringify([id, body]))));
    },

    // Forgets the comments on each thread that ended, by the records read so far (`records`, by
    // thread id): they can be sent to no one.
    forgetEnded(records, index) {
      const all = keptValues(STORE);
      const ended = index.filter(({ id }) => records[id] && !isUnfinished(records[id]));
      const gone = ended
        .map(({ id, startedAt }) => keyOf({ thread: id, started: startedAt ?? null }))
        .filter((key) => all.has(key));
      for (const key of gone) changeKept(STORE, key, () => null);
    },
  };
}

// The new-side line of `files` each of `comments` is on now, by its id: the nearest one that
// reads as the line it was written on, since a later turn may have moved it. One whose line is
// gone is left out.
export function placeComments(comments, files) {
  const placed = new Map();
  for (const { id, path, line, snippet } of comments) {
    const lines = files
      .filter((file) => file.path === path)
      .flatMap((file) => file.hunks.flatMap((hunk) => hunk.lines))
      .filter((each) => each.new !== null && lineOnly(each.text) === lineOnly(snippet))
      .map((each) => each.new)
      .toSorted((a, b) => Math.abs(a - line) - Math.abs(b - line));
    if (lines.length) placed.set(id, lines[0]);
  }

  return placed;
}

// The follow-up that sends `comments`, each with the line it is on (`placed`) and its text. One on
// no line of the changes, or on a blank line, which reads as any other does, is near its line.
export function commentsPrompt(comments, placed) {
  const intro =
    comments.length === 1
      ? "I read your changes. Address this comment on them:"
      : `I read your changes. Address these ${comments.length} comments on them:`;
  const parts = comments.map((comment) => {
    const { id, path, line, snippet, body } = comment;
    const place =
      placed.has(id) && snippet.trim()
        ? `\`${path}:${placed.get(id)}\``
        : `\`${path}\`, near line ${placed.get(id) ?? line} (it may have moved or changed since)`;

    return [place, quoted(snippet), body].filter(Boolean).join("\n\n");
  });

  return [intro, ...parts].join("\n\n---\n\n");
}

// `line` as a Markdown block of code, or "" for a blank one. Its fence is longer than any run of
// backticks in it.
function quoted(line) {
  const text = lineOnly(line);
  if (!text.trim()) return "";

  const shown = text.length > MAX_QUOTE ? `${text.slice(0, MAX_QUOTE)}…` : text;
  const longest = Math.max(0, ...(shown.match(/`+/g) ?? []).map((run) => run.length));
  const fence = "`".repeat(Math.max(3, longest + 1));

  return `${fence}\n${shown}\n${fence}`;
}
