// What the page holds of the reviews of pull requests until they are posted: the diff each one
// read, which findings go with it and their edited texts, its summary, and the comments written
// on the diff. The comments are saved on the server, by the number of the pull request.

import { errorText } from "./dom.js";
import { parsePatch } from "./patch.js";
import { draftsLeftAfterPost, pruneStale } from "./reviews-overview.js";
import { showError, showToast } from "./toast.js";

const commentsOf = (number) => `api/pr/draft-comments?number=${encodeURIComponent(number)}`;

async function why(response) {
  return (await response.text()) || `HTTP ${response.status}`;
}

async function readDiff(pr) {
  const query = `number=${encodeURIComponent(pr.number)}&pipeline=${encodeURIComponent(pr.id)}`;
  const response = await fetch(`api/pr/diff?${query}`);
  if (!response.ok) throw new Error(await why(response));

  return response.json();
}

async function readSavedComments(number) {
  const response = await fetch(commentsOf(number));
  if (!response.ok) {
    throw new Error(`The saved diff comments could not be read: ${await why(response)}`);
  }

  const saved = await response.json();

  return Array.isArray(saved) ? saved : [];
}

// The text of `finding` as the reviewers wrote it.
export function textOf(finding) {
  return finding.fix ? `${finding.text}\n\nSuggested fix: ${finding.fix}` : finding.text;
}

// What the box that edits finding `id` of review `pipeline` is known by, for the focus to stay.
export const findingEditKey = (pipeline, id) => `finding-edit:${pipeline}:${id}`;

// `pr` is the pipeline of a review throughout: its `id`, the `number` of its pull request, its
// `findings`. `onRedraw` draws the review again, and `say(text, tone)` tells the engineer.
export function reviewDrafts({ onRedraw, say = showToast }) {
  // By the id of the pipeline. A finding goes with the review unless it is `excluded`, as one is
  // from the start when its review was posted before it ran again (`settled`).
  const drafts = new Map();
  // By the number of the pull request: its comments, and a view of the diff per pipeline.
  const pulls = new Map();
  const parsed = new WeakMap();

  function draftOf(pr) {
    if (!drafts.has(pr.id)) {
      // `edits` are the changed texts by finding, `editing` the one open: `{ id, text, was }`.
      // `seen` are the findings by id as last listed, for the place of one that is gone, `posted`
      // the changed texts that went out, by finding, and `isSummaryNext` whether the words typed
      // went to the summary, which is to take the focus.
      drafts.set(pr.id, {
        seen: new Map(),
        posted: new Map(),
        isSummaryNext: false,
        excluded: new Set(),
        settled: new Set(),
        edits: new Map(),
        editing: null,
        summary: "",
      });
    }

    const draft = drafts.get(pr.id);
    for (const finding of pr.findings ?? []) {
      const { id, settled } = finding;
      draft.seen.set(id, finding);
      if (!settled || draft.settled.has(id)) continue;

      draft.settled.add(id);
      draft.excluded.add(id);
    }

    return draft;
  }

  function pullOf(number) {
    if (!pulls.has(number)) {
      pulls.set(number, {
        views: new Map(),
        comments: [],
        loaded: false,
        loading: false,
        error: null,
        // The saved comment that is edited, `{ index, text }`.
        editing: null,
        // The comment being written, `{ pipeline, path, line, side, text }`.
        composer: null,
        saving: Promise.resolve(),
      });
    }

    return pulls.get(number);
  }

  // The diff of review `pr`: open from the start, so findings are judged against the code.
  // `drawn` is its section as pr-review-diff.js keeps it.
  function viewOf({ id, number }) {
    const { views } = pullOf(number);
    if (!views.has(id)) {
      views.set(id, {
        open: true,
        loading: false,
        error: null,
        detail: null,
        expandedFiles: new Set(),
        drawn: null,
      });
    }

    return views.get(id);
  }

  function filesOf(detail) {
    if (!parsed.has(detail)) parsed.set(detail, parsePatch(detail.diff ?? ""));

    return parsed.get(detail);
  }

  // ---- Reading and saving --------------------------------------------------------------------

  // What of review `pr` is still to be read, and did not fail to be.
  function missing(pr) {
    const view = viewOf(pr);
    const pull = pullOf(pr.number);

    return {
      diff: view.open && !view.detail && !view.loading && !view.error,
      comments: !pull.loaded && !pull.loading && !pull.error,
    };
  }

  function isMissing(pr) {
    const { diff, comments } = missing(pr);

    return diff || comments;
  }

  async function load(pr) {
    const view = viewOf(pr);
    const pull = pullOf(pr.number);
    const { diff, comments } = missing(pr);
    if (!diff && !comments) return;

    if (diff) view.loading = true;
    if (comments) pull.loading = true;
    onRedraw();

    // Both are shown at once, when the later one is there.
    const [diffRead, commentsRead] = await Promise.allSettled([
      diff ? readDiff(pr) : null,
      comments ? readSavedComments(pr.number) : null,
    ]);
    if (diff) {
      view.loading = false;
      if (diffRead.status === "fulfilled") view.detail = diffRead.value;
      else view.error = errorText(diffRead.reason);
    }

    if (comments) {
      pull.loading = false;
      if (commentsRead.status === "fulfilled") takeSaved(pull, commentsRead.value);
      else if (!pull.loaded) pull.error = errorText(commentsRead.reason);
    }

    onRedraw();
  }

  // Takes the comments read from the server, unless others were read meanwhile.
  function takeSaved(pull, saved) {
    if (pull.loaded) return;

    pull.comments = saved;
    pull.loaded = true;
  }

  // Reads the saved comments of pull request `number`, unless they were read.
  async function readComments(number) {
    const pull = pullOf(number);
    if (!pull.loaded) takeSaved(pull, await readSavedComments(number));
  }

  function saveComments(number, comments) {
    keepComments(number, comments);
    onRedraw();
  }

  // As `saveComments`, for a caller that draws the review itself.
  function keepComments(number, comments) {
    const pull = pullOf(number);
    pull.comments = comments;
    // One at a time, each with the comments as they are by then.
    pull.saving = pull.saving.then(() => sendComments(number, pull));
  }

  async function sendComments(number, { comments }) {
    try {
      const response =
        comments.length > 0
          ? await fetch("api/pr/draft-comments", {
              method: "POST",
              body: JSON.stringify({ number, comments }),
            })
          : await fetch(commentsOf(number), { method: "DELETE" });
      if (!response.ok) throw new Error(await why(response));
    } catch (error) {
      showError(`The draft comments on PR #${number} were not saved: ${errorText(error)}`);
    }
  }

  function toggleDiff(pr) {
    const view = viewOf(pr);
    const pull = pullOf(pr.number);
    view.open = !view.open;
    if (view.open) {
      view.error = null;
      if (!pull.loaded) pull.error = null;
    } else {
      view.drawn = null;
    }

    if (view.open && isMissing(pr)) void load(pr);
    else onRedraw();
  }

  function retryComments(pr) {
    pullOf(pr.number).error = null;
    if (isMissing(pr)) void load(pr);
    else onRedraw();
  }

  // ---- What would be posted ------------------------------------------------------------------

  const keptFindings = (pr) =>
    (pr.findings ?? []).filter((finding) => !draftOf(pr).excluded.has(finding.id));

  const countOf = (pr) => keptFindings(pr).length + pullOf(pr.number).comments.length;

  const hasSummary = (draft) => draft.summary.trim() !== "";

  // What would be posted of review `pr`, as it is now: its findings `{ id, path, line, body }`,
  // the comments on its diff, and its summary.
  function snapshotOf(pr) {
    const { edits, summary } = draftOf(pr);
    const findings = keptFindings(pr).map((finding) => {
      const text = edits.get(finding.id) ?? textOf(finding);
      const memory = finding.memory ? `\n\n_(Team memory: \`${finding.memory}\`)_` : "";

      return {
        id: finding.id,
        path: finding.path?.trim() || null,
        line: finding.line || null,
        body: text + memory,
      };
    });

    return {
      findings,
      manualComments: [...pullOf(pr.number).comments],
      summary: summary.trim(),
    };
  }

  // Drops what was posted of review `pr`: its summary and the comments `sent`. Those written
  // while it was posted stay. The texts of `findings` stay on their cards, known as posted.
  function clearPosted(pr, sent, findings) {
    const draft = draftOf(pr);
    draft.summary = "";
    for (const { id } of findings) {
      if (draft.edits.has(id)) draft.posted.set(id, draft.edits.get(id));
    }

    const pull = pulls.get(pr.number);
    if (!pull || sent.length === 0) return;

    const left = draftsLeftAfterPost(pull.comments, sent);
    // The one being edited stays so, at its new place, unless it was posted.
    const { editing } = pull;
    const at = editing ? left.indexOf(pull.comments[editing.index]) : -1;
    pull.editing = at < 0 ? null : { ...editing, index: at };
    saveComments(pr.number, left);
  }

  // ---- What the engineer has not sent --------------------------------------------------------

  // Drops what is held of the reviews that are not among `prPipelines` any more, but for a
  // summary or a comment that is written and not posted, and a diff that is being read. What is
  // edited of a review among `posting`, by id, waits until it is posted.
  function forgetGone(prPipelines, posting = new Set()) {
    const ids = new Set(prPipelines.map((pr) => pr.id));
    const numbers = new Set(prPipelines.map((pr) => pr.number));
    const isLoading = (view) => view.loading;
    for (const pr of prPipelines) {
      if (!posting.has(pr.id)) keepEditsOfGone(pr);
      keepComposer(pr, ids);
    }

    pruneStale(drafts, ids, hasSummary);
    pruneStale(
      pulls,
      numbers,
      (pull) => [...pull.views.values()].some(isLoading) || Boolean(pull.composer?.text.trim()),
    );
    for (const { views } of pulls.values()) pruneStale(views, ids, isLoading);
  }

  // A comment begun in a review that is not among `ids`, where nothing shows it any more, goes to
  // review `pr` of the same pull request.
  function keepComposer(pr, ids) {
    const composer = pulls.get(pr.number)?.composer;
    if (composer && !ids.has(composer.pipeline)) composer.pipeline = pr.id;
  }

  // Takes each text the engineer wrote of a finding that review `pr` no longer lists, as the judge
  // rejected it, as a comment of theirs on its line, or into the summary for one on no line. One
  // left out of the review stays an edit, and one posted is dropped. Whether it took any.
  function keepEditsOfGone(pr) {
    const draft = drafts.get(pr.id);
    if (!draft) return false;

    const listed = new Set((pr.findings ?? []).map(({ id }) => id));
    const { editing } = draft;
    const isOpen = Boolean(editing) && !listed.has(editing.id);
    if (isOpen) {
      if (editing.text.trim() && editing.text !== editing.was) {
        draft.edits.set(editing.id, editing.text);
      }

      draft.editing = null;
    }

    // Not before the saved comments are read, which these are added to.
    const pull = pullOf(pr.number);
    if (!pull.loaded) return false;

    let isAnyTaken = false;
    for (const [id, text] of draft.edits) {
      const finding = draft.seen.get(id);
      if (listed.has(id) || !finding || draft.excluded.has(id)) continue;

      draft.edits.delete(id);
      if (draft.posted.get(id) === text) continue;

      isAnyTaken = true;
      const { path, line } = finding;
      const isTyped = isOpen && editing.id === id;
      if (path && line) {
        const comment = { path, line, side: "RIGHT", body: text.trim(), commit: pr.headOid };
        keepComments(pr.number, [...pull.comments, comment]);
        // What was being typed goes on in the comment, the caret where it was.
        if (isTyped) {
          const index = pull.comments.length - 1;
          const focusKey = findingEditKey(pr.id, id);
          pull.editing = { index, text, was: text, isShown: true, focusKey };
        }
      } else {
        if (isTyped) draft.isSummaryNext = true;
        draft.summary = [draft.summary.trim(), text.trim()].filter(Boolean).join("\n\n");
      }

      const where = path && line ? "as your own comment" : "in the summary";
      say(`The judge rejected ${id}. Your text of it is kept ${where}.`, "you");
    }

    return isAnyTaken;
  }

  // Which of `prPipelines` has something written that is not posted or saved, or null:
  // `{ pipelineId }`, and `diffOf`, the number of its pull request, when it is on the diff.
  function holder(prPipelines) {
    const listed = new Set(prPipelines.map((pr) => pr.id));
    for (const [id, draft] of drafts) {
      if (listed.has(id) && (hasSummary(draft) || draft.editing)) return { pipelineId: id };
    }

    for (const [number, { composer, editing }] of pulls) {
      if (composer?.text.trim() && listed.has(composer.pipeline)) {
        return { pipelineId: composer.pipeline, diffOf: number };
      }

      const pr = editing && prPipelines.find((pipeline) => pipeline.number === number);
      if (pr) return { pipelineId: pr.id };
    }

    return null;
  }

  return {
    draftOf,
    pullOf,
    viewOf,
    filesOf,
    isMissing,
    load,
    readComments,
    saveComments,
    toggleDiff,
    retryComments,
    keptFindings,
    countOf,
    // Whether there is anything of review `pr` to post.
    draftedOf: (pr) => ({
      isAnyKept: countOf(pr) > 0,
      isSummaryWritten: hasSummary(draftOf(pr)),
    }),
    snapshotOf,
    clearPosted,
    keepEditsOfGone,
    forgetGone,
    holder,
  };
}
