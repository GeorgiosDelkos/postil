// Pure rules for what the Work view and the notes panel say of reviews and notes.
// Kept free of DOM globals so `node --test ui/reviews-overview.test.js` runs them directly.

import { fenceOpen } from "./markdown-lines.js";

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

// The saved diff comments `sent`, sent from index `first` of a review's comments, that the
// server left out of its body for want of room (`leftOut`, the indexes it reports,
// src/github.rs `PrReviewOutcome`): posted nowhere, so kept as drafts.
export function draftsLeftOut(sent = [], first = 0, leftOut = []) {
  return sent.filter((_, index) => leftOut.includes(first + index));
}

// The commit whose diff the diff section shows (`detail` from `GET api/pr/diff`): the one its
// review read, else the pull request's head. A comment added there is saved with it.
export function shownCommit(detail) {
  return detail?.reviewedOid ?? detail?.headOid ?? null;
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

// Automatically derives the GitHub review verdict from the pipeline status and validated item
// count so engineers never have to pick a verdict manually. Only completed pipelines can produce
// `approve` or `requestChanges` (running, failed, or stopped reviews default to `comment`).
// GitHub self-PR rejections are downgraded to `comment` automatically (`src/github/reviews.rs`).
export function autoPrVerdict(prStatus, totalComments) {
  if (prStatus !== "completed") return "comment";
  return totalComments > 0 ? "requestChanges" : "approve";
}

// What a review posted from Postil was posted as, `past` being the pipeline's
// `prReviewSubmitted`: `verdict` is what GitHub took, `requested` what was asked for (absent
// from records kept before it was). GitHub takes neither an approval nor a request for
// changes on one's own pull request: Postil then posts it as a comment, which is said with
// the reason, by what was asked. A record without `requested` says no reason.
export function postedReviewLine(past) {
  if (!past) return null;

  const count = Number(past.commentsCount) || 0;
  const comments =
    count === 0 ? "no line comments" : count === 1 ? "1 line comment" : `${count} line comments`;
  if (past.verdict === "approve") return `Posted as an approval · ${comments}`;
  if (past.verdict === "requestChanges") return `Posted as a request for changes · ${comments}`;

  const refused =
    past.requested === "approve"
      ? "GitHub does not let you approve your own pull request"
      : past.requested === "requestChanges"
        ? "GitHub does not let you request changes on your own pull request"
        : null;

  return refused
    ? `Posted as a comment (${refused}) · ${comments}`
    : `Posted as a comment · ${comments}`;
}

// What a commenter is to the repository, by GitHub's word for it, and whether GitHub counts them
// among its own people: only their comments are ticked to be addressed before the engineer looks.
const COMMENTERS = {
  OWNER: ["owner of the repository", true],
  MEMBER: ["member of its organization", true],
  COLLABORATOR: ["collaborator", true],
  CONTRIBUTOR: ["contributed before", false],
  FIRST_TIME_CONTRIBUTOR: ["first contribution here", false],
  FIRST_TIMER: ["first contribution on GitHub", false],
  NONE: ["no link to the repository", false],
};

// Of comment `c` on a pull request: `{ says, ours }`, its author's link to the repository in
// words, and whether they are one of its own people.
export function commenterOf(c) {
  const [says, ours] = COMMENTERS[c?.association] ?? ["link to the repository unknown", false];

  return { says, ours };
}

// The `comments` of a pull request as they are read: `{ open, resolved }`, each reply right after
// the comment it answers, `resolved` those of the conversations GitHub has as resolved.
export function commentThreads(comments) {
  const firsts = new Set(comments.filter(({ replyTo }) => !replyTo).map(({ id }) => id));
  const all = comments
    .filter(({ replyTo }) => !firsts.has(replyTo))
    .flatMap((each) => [
      each,
      ...comments.filter(({ replyTo }) => replyTo === each.id && firsts.has(replyTo)),
    ]);

  return {
    open: all.filter(({ resolved }) => !resolved),
    resolved: all.filter(({ resolved }) => resolved),
  };
}

// What a comment may hold that no page draws: format characters (zero-width spaces, direction
// marks, tag characters) and variation selectors, but for the two that join and color emoji.
const UNSEEN = /(?!\u200d|\ufe0f)(?:\p{Cf}|\p{Variation_Selector})/gu;

// A comment's `text` as the agent is sent it, with what cannot be seen written out: a comment
// drawn as Markdown leaves out what it hides (`<!-- -->`, a link's definition).
export function asSent(text) {
  return text.replace(
    UNSEEN,
    (unseen) => `[U+${unseen.codePointAt(0).toString(16).toUpperCase().padStart(4, "0")}]`,
  );
}

// How many of the files left out of a review's diff are named on the page.
const LEFT_OUT_NAMED = 5;

// What the page says of a review whose prompts gave only a part of the pull request's diff
// (`leftOut`, the pipeline's `diffLeftOut`), and every name kept of what was left out; null when
// they gave all of it.
export function partlyRead(leftOut) {
  if (!leftOut?.files?.length) return null;

  const { files, more } = leftOut;
  const total = files.length + more;
  const named = files.slice(0, LEFT_OUT_NAMED).join(", ");
  const others = total - Math.min(files.length, LEFT_OUT_NAMED);
  const which = others > 0 ? `${named} and ${others} more` : named;

  return {
    text:
      `Partial review: the diff is too long to give the reviewers whole. ` +
      `${total === 1 ? "1 file was" : `${total} files were`} cut or left out, for them to open themselves: ${which}.`,
    all: [...files, ...(more > 0 ? [`and ${more} more`] : [])].join("\n"),
  };
}

// What the findings of a review with none say, by the status of its review.
export function noFindingsText(prStatus) {
  if (prStatus === "completed") return "The reviewers found nothing to raise.";
  if (prStatus === "failed") return "The review failed before it reported any findings.";
  if (prStatus === "stopped") return "The review was stopped before it reported any findings.";

  return "No findings yet.";
}

// How a review that did not run to its end ended, in words, or null for any other.
export function endedEarly(prStatus) {
  if (prStatus === "failed") return "Review failed";
  if (prStatus === "stopped") return "Review stopped";

  return null;
}

// Where the dock of a read-only review of a pull request puts Post and Mark ready: "main"
// leads, "aside" stands by it, "more" is in the drawer, null is not offered. `posted` is
// whether its review was posted, `unrecorded` whether it was posted but the server could not
// record it (Post then stays in view, disabled, saying so), `pendingFix` whether a fix after
// posting is still to start, `canFix` whether Post would start a fix of what is kept, and
// `drafted` whether anything is kept or written to post. `ready` is what the Review stage says
// of the draft (`draftReviewStep`), null for a pull request that is no open draft. Once the
// review is posted, posting it again is no step forward: it goes to the drawer. Mark ready
// leads where the stage says it is next and nothing written waits to be posted; while the
// work has a run to answer, commits to push or work to see, it is not offered, as in the
// Review stage's own dock (`reviewStageActs`). `canRetry` is whether the review, failed or
// stopped, can run again: its Retry leads where nothing else does. A Post that would be off
// never leads: with `empty`, nothing to post yet, or `unrecorded` where Retry can. `live` is
// whether a run of it still works, or is being stopped: its Stop leads, and Retry waits for its
// end. `next` is whether nothing leads, so the dock's Next, to what waits, goes last.
export function prReviewDock({
  posted = false,
  unrecorded = false,
  pendingFix = false,
  canFix = false,
  drafted = false,
  ready = null,
  canRetry = false,
  empty = false,
  live = false,
} = {}) {
  const offered = ready && !["respond", "work", "push"].includes(ready.next) ? ready : null;
  const repost = posted && !unrecorded && !pendingFix && !canFix;
  const readyLeads =
    Boolean(offered) &&
    offered.next === "ready" &&
    !pendingFix &&
    (posted || unrecorded || !drafted);
  const isOff = !pendingFix && (empty || (unrecorded && canRetry));
  const postLeads = !live && !readyLeads && !isOff;
  const post = repost ? "more" : postLeads ? "main" : "aside";
  const readyAt = offered ? (readyLeads && !live ? "main" : "aside") : null;
  const isLed = live || post === "main" || readyAt === "main";
  const retry = canRetry && !live ? (isLed ? "aside" : "main") : null;

  return { post, ready: readyAt, retry, next: !isLed && retry !== "main" };
}

export function verdictMeta(verdict) {
  if (verdict === "requestChanges") {
    return { label: "Request changes", tone: "attention" };
  }
  if (verdict === "approve") {
    return { label: "Approve", tone: "done" };
  }
  return { label: "Comment", tone: "muted" };
}

// `text` with the block of code it leaves open closed: what comes after it would be code too.
function withFencesClosed(text) {
  let open = null;
  let marks = "";
  for (const line of text.split("\n")) {
    if (open) {
      if (open.close.test(line)) open = null;
      continue;
    }

    open = fenceOpen(line);
    if (open) [marks] = line.match(/`+|~+/);
  }

  return open ? `${text}\n${marks}` : text;
}

// Formats only the engineer-validated PR findings and manual diff comments into scoped fix
// instructions for the writable Fix PR pipeline launched by "Post Review & Fix".
export function formatPrReviewFixInstructions(
  pr,
  { findings = [], manualComments = [], summary = "" } = {},
) {
  const lines = [
    `Address the following validated PR review findings on PR #${pr.number} and push the fixes:`,
    "",
  ];
  let idx = 1;
  // The lines after an item's first are indented under it.
  const add = (what, body) => {
    const mark = `${idx}. `;
    const text = `${what} —${fenceOpen(body.split("\n")[0]) ? "\n" : " "}${withFencesClosed(body)}`;
    lines.push(mark + text.replace(/\n(?!\n|$)/g, `\n${" ".repeat(mark.length)}`));
    idx += 1;
  };
  for (const item of findings) {
    const where = item.path ? (item.line ? `${item.path}:${item.line}` : item.path) : "General";
    add(`[${item.id}] ${where}`, item.body);
  }

  for (const comment of manualComments) {
    const side = comment.side === "LEFT" ? "Old line" : "New line";
    add(`[Manual comment] ${comment.path}:${comment.line} (${side})`, comment.body);
  }

  if (summary.trim()) {
    lines.push("", `Reviewer notes: ${summary.trim()}`);
  }

  lines.push(
    "",
    "Keep fixes minimal and scoped to these validated items. Run relevant tests before pushing.",
  );

  return lines.join("\n");
}

// What the Work notes panel was drawn from, as one string: it is drawn again only when this
// changes. `shown` is what the detail shows of the note's run (notes-panel.js, `runShown`), not
// how many entries the run has: an agent streams many a second, and a detail built again on each
// would drop a click whose press and release land on two nodes, and disarm the two-click Delete
// before its second click. Nothing of the run is counted while the note is edited.
export function noteDetailDigest({
  note,
  card,
  run,
  shown = null,
  isEditing,
  saving,
  threadBusy = false,
}) {
  return JSON.stringify([
    "note",
    note,
    card,
    run?.id ?? null,
    run?.status ?? null,
    isEditing ? null : shown,
    Boolean(isEditing),
    isEditing ? Boolean(saving) : false,
    Boolean(threadBusy),
  ]);
}
