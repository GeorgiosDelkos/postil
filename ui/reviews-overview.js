// Pure state, filtering, summary, and pane-layout rules for the dedicated Reviews main view.
// Kept free of DOM globals so `node --test ui/reviews-overview.test.js` runs them directly.

import { fullPlace, shortPlace } from "./note-place.js";
import { groupNotes, latestOfThreads, reviewOf } from "./status.js";

export const REVIEWS_PANE_DEFAULTS = { list: 360 };
export const REVIEWS_PANE_LIMITS = { list: [260, 540] };
export const REVIEWS_DETAIL_MIN = 420;
const REVIEWS_DIVIDER_WIDTH = 8;

const clamp = (value, [min, max]) => Math.min(Math.max(value, min), max);

export function fitReviewsPanes(layout, totalWidth) {
  const raw = Number.isFinite(layout?.list) ? layout.list : REVIEWS_PANE_DEFAULTS.list;
  let list = clamp(raw, REVIEWS_PANE_LIMITS.list);
  const maxList = Math.max(
    REVIEWS_PANE_LIMITS.list[0],
    totalWidth - REVIEWS_DIVIDER_WIDTH - REVIEWS_DETAIL_MIN,
  );
  list = Math.min(list, maxList);
  return { list: Math.round(list) };
}

export function dragReviewsPane(layout, localX, totalWidth) {
  const fitted = fitReviewsPanes({ list: localX - REVIEWS_DIVIDER_WIDTH / 2 }, totalWidth);
  return { ...layout, list: fitted.list };
}

export function stepReviewsPane(layout, delta, totalWidth) {
  const current = fitReviewsPanes(layout, totalWidth).list;
  return fitReviewsPanes({ list: current + delta }, totalWidth);
}

export function resetReviewsPane() {
  return { ...REVIEWS_PANE_DEFAULTS };
}

// Collects every root run thread that has a peer review, newest first.
export function collectReviewRuns({ knownViews = [] }) {
  const latests = latestOfThreads(knownViews);
  const roots = knownViews
    .filter((v) => !v.review && !v.followUp && !v.analysis && !v.remember)
    .sort((a, b) => Number(b.id.slice(1)) - Number(a.id.slice(1)));

  const items = [];
  for (const root of roots) {
    const review = reviewOf(root.id, knownViews);
    if (!review) continue;
    const latest = latests.get(root.id) ?? root;
    items.push({
      id: root.id,
      root,
      latest,
      review,
      findingsCount: review.findings?.length ?? 0,
    });
  }
  return items;
}

// What the diff section says when the pull request moved on since its review (`detail` from
// `GET api/pr/diff`, src/site.rs `pr_diff_detail`): the diff shown is the one the review read,
// at `reviewedOid`, and the comments go on it. Null when it did not move, or is not known to.
export function movedSinceReview(detail) {
  const reviewed = detail?.reviewedOid;
  const now = detail?.headOid;
  if (!reviewed || !now || reviewed === now) return null;
  return (
    `The pull request has new commits since this review: this is the diff the review read, ` +
    `at ${reviewed.slice(0, 7)}, and comments are posted on it.`
  );
}

// Where each saved diff comment goes in a review posted against commit `reviewed` (the
// review's head): inline, as `{ path, line, side, body }`, or, written on another commit's
// diff, in the review's body as a line naming its file and line (`earlier`), since that line
// may hold other code at `reviewed`. One saved with no commit (before drafts kept it), or a
// review with none, goes inline.
export function placeDraftComments(drafts = [], reviewed = null) {
  const inline = [];
  const earlier = [];
  for (const comment of drafts) {
    if (comment.commit && reviewed && comment.commit !== reviewed) {
      const at = `${comment.path}:${comment.line}`;
      earlier.push(`- \`${at}\` (on ${comment.commit.slice(0, 7)}): ${comment.body}`);
    } else {
      const { path, line, body } = comment;
      inline.push({ path, line, side: comment.side || "RIGHT", body });
    }
  }
  return { inline, earlier };
}

// The commit whose diff the diff section shows (`detail` from `GET api/pr/diff`): the one its
// review read, else the pull request's head. A comment added there is saved with it.
export function shownCommit(detail) {
  return detail?.reviewedOid ?? detail?.headOid ?? null;
}

/**
 * Whether a failed review post (its HTTP `status` and `message`) says the review was posted
 * but not recorded: it is on GitHub, and posting again would post it twice.
 */
export function postedButNotRecorded(status, message) {
  return status === 500 && String(message ?? "").includes("do not send it again");
}

/**
 * The diff comments still to send after a post that sent `sent`: those added while it was
 * posted. The same objects, so two comments alike are told apart.
 */
export function draftsLeftAfterPost(current = [], sent = []) {
  return current.filter((comment) => !sent.includes(comment));
}

/**
 * Drops from `map` each entry whose key is not in `live` (a pipeline or pull request gone)
 * unless `keep` says it holds what the engineer wrote: a page open all day must not keep
 * every diff it loaded.
 */
export function pruneStale(map, live, keep = () => false) {
  for (const [key, value] of map) {
    if (!live.has(key) && !keep(value)) map.delete(key);
  }
}

export function collectPrPipelines(pipelines = []) {
  return pipelines.filter((p) => p.kind === "pullRequest");
}

export function collectReviewSummary({ notes = [], statusOf, reviewRuns = [], prPipelines = [] }) {
  const groups = groupNotes(notes, statusOf);
  const runFindings = reviewRuns.reduce((sum, item) => sum + item.findingsCount, 0);
  const prFindings = prPipelines.reduce((sum, p) => sum + (p.findings?.length ?? 0), 0);
  const pendingPrCount = prPipelines.filter((p) => !p.prReviewSubmitted).length;
  return {
    totalNotes: notes.length,
    openCount: groups.open.length,
    inRunCount: groups.inRun.length,
    doneCount: groups.done.length,
    resolvedCount: groups.resolved.length,
    reviewRunsCount: reviewRuns.length,
    findingsCount: runFindings + prFindings,
    prCount: prPipelines.length,
    pendingPrCount,
  };
}

export function filterReviews({
  notes = [],
  statusOf,
  reviewRuns = [],
  prPipelines = [],
  category = "all",
  noteFilter = "all",
  query = "",
}) {
  const needle = query.trim().toLowerCase();

  const matchesNote = (note) => {
    if (category === "agent" || category === "prs") return false;
    const status = statusOf(note);
    if (noteFilter === "open" && status.kind !== "open") return false;
    if (noteFilter === "inRun" && !["starting", "working", "needs"].includes(status.kind)) {
      return false;
    }
    if (noteFilter === "resolved" && status.kind !== "resolved") return false;
    if (
      noteFilter === "done" &&
      ["open", "starting", "working", "needs", "resolved"].includes(status.kind)
    ) {
      return false;
    }
    if (!needle) return true;
    const haystack = [
      note.id,
      note.path,
      shortPlace(note),
      fullPlace(note),
      note.body,
      status.label,
      note.intent ?? "change",
    ]
      .filter(Boolean)
      .join(" ")
      .toLowerCase();
    return haystack.includes(needle);
  };

  const matchesReviewRun = (item) => {
    if (category === "notes" || category === "prs") return false;
    if (!needle) return true;
    const haystack = [
      item.id,
      item.root.agent,
      ...(item.root.notes ?? []),
      ...(item.review.findings ?? []).map((f) => `${f.id} ${f.path ?? ""} ${f.text}`),
    ]
      .filter(Boolean)
      .join(" ")
      .toLowerCase();
    return haystack.includes(needle);
  };

  const matchesPr = (pipeline) => {
    if (category === "notes" || category === "agent") return false;
    if (!needle) return true;
    const haystack = [
      pipeline.id,
      `#${pipeline.number}`,
      pipeline.title,
      pipeline.lane,
      pipeline.status,
      ...(pipeline.findings ?? []).map((f) => `${f.id} ${f.path ?? ""} ${f.text}`),
    ]
      .filter(Boolean)
      .join(" ")
      .toLowerCase();
    return haystack.includes(needle);
  };

  const filteredNotes = notes.filter(matchesNote);
  return {
    noteGroups: groupNotes(filteredNotes, statusOf),
    notes: filteredNotes,
    reviewRuns: reviewRuns.filter(matchesReviewRun),
    prPipelines: prPipelines.filter(matchesPr),
  };
}
