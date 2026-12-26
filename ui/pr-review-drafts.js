// What the page holds of the reviews of pull requests until they are posted: the diff each one
// read, which findings go with it and their edited texts, its summary, and the comments written
// on the diff. The comments are saved on the server, by the number of the pull request.

import { errorText } from "./dom.js";
import { parsePatch } from "./patch.js";
import { draftsLeftAfterPost, pruneStale } from "./reviews-overview.js";
import { showError } from "./toast.js";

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

// `pr` is the pipeline of a review throughout: its `id`, the `number` of its pull request, its
// `findings`. `onRedraw` draws the review again.
export function reviewDrafts({ onRedraw }) {
  // By the id of the pipeline. A finding goes with the review unless it is `excluded`, as one is
  // from the start when its review was posted before it ran again (`settled`).
  const drafts = new Map();
  // By the number of the pull request: its comments, and a view of the diff per pipeline.
  const pulls = new Map();
  const parsed = new WeakMap();

  function draftOf(pr) {
    if (!drafts.has(pr.id)) {
      // `edits` are the changed texts by finding, `editing` the one open: `{ id, text, was }`.
      drafts.set(pr.id, {
        excluded: new Set(),
        settled: new Set(),
        edits: new Map(),
        editing: null,
        summary: "",
      });
    }

    const draft = drafts.get(pr.id);
    for (const { id, settled } of pr.findings ?? []) {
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
    const pull = pullOf(number);
    pull.comments = comments;
    onRedraw();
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
  // while it was posted stay.
  function clearPosted(pr, sent) {
    draftOf(pr).summary = "";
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
  // summary or a comment that is written and not posted, and a diff that is being read.
  function forgetGone(prPipelines) {
    const ids = new Set(prPipelines.map((pr) => pr.id));
    const numbers = new Set(prPipelines.map((pr) => pr.number));
    const isLoading = (view) => view.loading;
    for (const pr of prPipelines) keepOrphans(pr, ids);
    pruneStale(drafts, ids, hasSummary);
    pruneStale(
      pulls,
      numbers,
      (pull) => [...pull.views.values()].some(isLoading) || Boolean(pull.composer?.text.trim()),
    );
    for (const { views } of pulls.values()) pruneStale(views, ids, isLoading);
  }

  // What is being written in review `pr` where nothing shows it any more. The text of a finding
  // that is not listed, as the judge rejected it, is kept for when it is again; a comment begun in
  // a review that is not among `ids` goes to this one of the same pull request.
  function keepOrphans(pr, ids) {
    const draft = drafts.get(pr.id);
    const editing = draft?.editing;
    if (editing && !(pr.findings ?? []).some(({ id }) => id === editing.id)) {
      if (editing.text.trim()) draft.edits.set(editing.id, editing.text);
      draft.editing = null;
    }

    const composer = pulls.get(pr.number)?.composer;
    if (composer && !ids.has(composer.pipeline)) composer.pipeline = pr.id;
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
    forgetGone,
    holder,
  };
}
