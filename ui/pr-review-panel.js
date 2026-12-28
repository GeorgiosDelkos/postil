// The review of a pull request in the Work view, before and after it is posted: its diff, the
// agents' findings and the engineer's comments, and the dock that posts it, starts the fix, or
// marks a draft ready.

import { hero, iconButton, pill } from "./cockpit-parts.js";
import { confirmOf } from "./confirm-keys.js";
import { countText, el, focusUnlessTyping, plainButton } from "./dom.js";
import { markReadyPill } from "./mark-ready.js";
import {
  commentCards,
  commentsSection,
  findingCards,
  findingsSection,
  holdsEdit,
} from "./pr-review-cards.js";
import { diffSection, holdsComment, placeCards, showInDiff } from "./pr-review-diff.js";
import { reviewDrafts } from "./pr-review-drafts.js";
import { reviewPoster } from "./pr-review-post.js";
import {
  autoPrVerdict,
  endedEarly,
  partlyRead,
  postedReviewLine,
  prReviewDock,
  verdictMeta,
} from "./reviews-overview.js";

const AUDIT_TONES = { running: "work", failed: "fail", completed: "done" };

// `hubPrOf(number)` is the pull request as the Hub has it, or null.
export function prReviewPanel({
  openFileAtLine,
  onPrSubmitted,
  onPostAndFixPr,
  hubPrOf,
  onRedraw,
}) {
  const drafts = reviewDrafts({ onRedraw });
  const poster = reviewPoster({ drafts, onPrSubmitted, onPostAndFixPr, onRedraw });

  // The branches of the pull request, and whether a fix can be pushed to it.
  function branchesOf(pr) {
    const hubPr = hubPrOf(pr.number);
    const { detail } = drafts.viewOf(pr);
    const headRef = hubPr?.headRef || detail?.headRef || pr.headBranch || null;
    const baseRef = hubPr?.baseRef || detail?.baseRef || pr.baseBranch || null;

    return {
      refs: { headRef, baseRef },
      canFix: !hubPr?.isFork && Boolean(headRef) && pr.status === "completed",
    };
  }

  // What the view of review `pr` is drawn from, as one string.
  function signatureFor(pr, { activeTab }) {
    const { editing, edits } = drafts.draftOf(pr);
    const pull = drafts.pullOf(pr.number);
    const { open, loading, error } = drafts.viewOf(pr);

    return JSON.stringify([
      "pr-review",
      pr.id,
      activeTab,
      pr.status,
      activeTab === "audit" ? pr.stages : (pr.stages?.length ?? 0),
      pr.findings,
      pr.prReviewSubmitted,
      editing?.id ?? null,
      editing ? null : [...edits],
      // What the dock leads with turns on whether anything is kept or written to post.
      drafts.draftedOf(pr),
      [open, loading, error],
      [pull.loaded, pull.loading, pull.error, pull.editing?.index ?? null],
      pull.comments.map(({ path, line, side, body }) => [path, line, side, body]),
      poster.standingOf(pr),
      branchesOf(pr),
    ]);
  }

  // How many runs a retry has taken off each review, by its id, as last seen.
  const triesOf = new Map();

  // The ids of those of `prPipelines` that ran again since last asked.
  function rerun(prPipelines) {
    const again = [];
    for (const { id, earlierTries } of prPipelines) {
      const tries = earlierTries?.length ?? 0;
      if (tries > (triesOf.get(id) ?? tries)) again.push(id);
      triesOf.set(id, tries);
    }

    return again;
  }

  // `ready` is what the Review stage says of the pull request while it is an open draft, and
  // the way to mark it ready (hub-item-actions.js, `draftReviewStep`); null otherwise.
  // `canRetry` is whether the caller has a Retry for it, which goes where `retry` says, and
  // `live` whether a run of it is live, which the caller's Stop then leads with.
  function build(pr, { activeTab, onTabChange, auditSections, ready, canRetry, live }) {
    // Read at once, so that no count leaves out the comments saved in an earlier session.
    if (drafts.isMissing(pr)) queueMicrotask(() => void drafts.load(pr));

    const isAudit = activeTab === "audit";
    const tools = [
      iconButton("activity", "Reviewers", () => onTabChange(isAudit ? "review" : "audit"), {
        key: `pr-audit:${pr.id}`,
        pressed: isAudit,
      }),
    ];
    if (isAudit) {
      const retry = canRetry && !live ? "main" : null;

      return { head: auditHead(pr), tools, acts: [], more: [], retry, sections: auditSections };
    }

    tools.push(
      iconButton("diff", "The diff", () => drafts.toggleDiff(pr), {
        key: `pr-diff:${pr.id}`,
        pressed: drafts.viewOf(pr).open,
      }),
    );
    const draft = drafts.draftOf(pr);
    if (draft.isSummaryNext) {
      draft.isSummaryNext = false;
      queueMicrotask(() => {
        const summary = document.querySelector(`[data-focus-key="pr-summary:${pr.number}"]`);
        if (summary) focusUnlessTyping(summary);
      });
    }

    const standing = poster.standingOf(pr);
    const counts = countsOf(pr, standing);

    // What leads turns on whether anything is kept or written, so then all is drawn again.
    let drafted = JSON.stringify(drafts.draftedOf(pr));
    const onDrafted = () => {
      counts.show();
      const now = JSON.stringify(drafts.draftedOf(pr));
      if (now === drafted) return;

      drafted = now;
      queueMicrotask(onRedraw);
    };

    return {
      head: headOf(pr, standing, counts.total),
      tools,
      ...dockOf(pr, standing, { ready, canRetry, live }),
      say: {
        key: `pr-summary:${pr.id}`,
        focusKey: `pr-summary:${pr.number}`,
        placeholder: "Say something with the review",
        label: "Overall review summary",
        value: draft.summary,
        disabled: standing.doing !== null,
        write(text) {
          draft.summary = text;
          onDrafted();
        },
        send: null,
      },
      sections: sectionsOf(pr, standing, counts.controls, onDrafted),
    };
  }

  function auditHead({ status, stages }) {
    const busy = status === "running";
    let title = endedEarly(status) ?? "Stopped";
    if (busy) title = "Reviewing";
    else if (status === "completed") title = "Reviewed";

    return hero({
      tone: AUDIT_TONES[status] ?? "rest",
      icon: "shieldCheck",
      title,
      sub: [...new Set((stages ?? []).map((stage) => stage.agent))],
      busy,
    });
  }

  function headOf(pr, { pendingFix }, total) {
    const busy = pr.status === "running";
    let { label: title } = verdictMeta(autoPrVerdict(pr.status, drafts.countOf(pr)));
    if (pendingFix) title = "Review posted · Fix pending";
    else if (pr.prReviewSubmitted) title = "Review posted";

    // With comments to post the title says what they go as, and the line under it how it ended.
    const ended = endedEarly(pr.status);
    const isTitle = Boolean(ended) && !pr.prReviewSubmitted && drafts.countOf(pr) === 0;
    if (isTitle) title = ended;
    else if (busy && !pr.prReviewSubmitted) title = "Reviewing";

    // Posted, with nothing more to go: the line of what was posted counts it.
    const isAllPosted = Boolean(pr.prReviewSubmitted) && drafts.countOf(pr) === 0;

    return hero({
      tone: busy ? "work" : "you",
      icon: "shieldCheck",
      title,
      sub: [
        busy && "Agents are still reading",
        !isTitle && ended,
        !isAllPosted && total,
        postedReviewLine(pr.prReviewSubmitted),
      ],
      busy,
    });
  }

  // How much goes with review `pr`: `total` for its head, the `controls` of its findings, and
  // `show`, which writes them anew.
  function countsOf(pr, { doing }) {
    const findings = pr.findings ?? [];
    const total = el("span", "num");
    const kept = el("span", "work-verdict-pill tone-muted");
    const toggleAll = plainButton("button work-finding-btn");
    toggleAll.disabled = doing !== null;
    toggleAll.addEventListener("click", () => {
      const { excluded } = drafts.draftOf(pr);
      const isAll = drafts.keptFindings(pr).length === findings.length;
      for (const { id } of findings) {
        if (isAll) excluded.add(id);
        else excluded.delete(id);
      }

      onRedraw();
    });
    const show = () => {
      const count = drafts.keptFindings(pr).length;
      total.textContent = countText(drafts.countOf(pr), "comment");
      kept.textContent = `${count} of ${findings.length} included`;
      toggleAll.textContent = count === findings.length ? "Deselect all" : "Select all";
    };
    show();

    return { total, controls: findings.length > 1 ? [kept, toggleAll] : [kept], show };
  }

  function sectionsOf(pr, { doing, error }, controls, onKept) {
    const busy = doing !== null;
    const sections = [];
    if (error) sections.push(el("div", "hub-banner tone-error", error));
    const partly = partlyRead(pr.diffLeftOut);
    if (partly) {
      const banner = el("div", "hub-banner tone-warn", partly.text);
      banner.title = partly.all;
      sections.push(banner);
    }

    const diff = drafts.viewOf(pr).open ? diffSection(pr, drafts, onRedraw) : null;
    const showPlace = (path, line) => {
      if (!diff || !showInDiff(diff, path, line)) openFileAtLine(path, line);
    };
    // Each under its line in the diff, and before it those that are not on a line of it, or all
    // while it is closed: nothing is posted that is not seen.
    const found = findingCards(pr, drafts, { busy, onKept, showPlace, onRedraw });
    const written = commentCards(pr, drafts, { busy, onRedraw });
    const placed = diff ? placeCards(pr, drafts, [...found, ...written]) : new Set();
    sections.push(findingsSection(pr, found, { placed, controls, showPlace }));

    const onRetry = () => {
      poster.clearError(pr);
      drafts.retryComments(pr);
    };
    const elsewhere = written.filter((each) => !placed.has(each));
    const comments = commentsSection(pr, drafts, elsewhere, { error, onRetry });
    if (comments) sections.push(comments);
    if (diff) sections.push(diff);

    return sections;
  }

  // The dock of review `pr`: `acts` in it, `more` in its drawer, `retry` where its Retry goes,
  // null for none, `next` whether nothing here leads, so its Next goes last, and `focusMain`
  // whether what leads takes the focus.
  function dockOf(pr, { doing, unrecorded, pendingFix }, { ready, canRetry, live }) {
    const { refs, canFix } = branchesOf(pr);
    const { isAnyKept, isSummaryWritten } = drafts.draftedOf(pr);
    const posted = Boolean(pr.prReviewSubmitted);
    // Whether the main button starts the fix of what is kept: with the post, or alone after it.
    const fixes = canFix && isAnyKept && !pendingFix && !unrecorded;
    const isEmpty = !pendingFix && pr.status !== "completed" && !isAnyKept && !isSummaryWritten;
    const dock = prReviewDock({
      posted,
      unrecorded,
      pendingFix,
      canFix: fixes,
      drafted: isAnyKept || isSummaryWritten,
      ready,
      canRetry,
      empty: isEmpty,
      live,
    });

    let label = "Post";
    if (doing) label = doing === "fix" ? "Starting…" : "Posting…";
    else if (pendingFix) label = "Retry the fix";
    else if (unrecorded) label = "Posted";
    else if (fixes) label = posted ? "Fix" : "Post and fix";
    else if (posted) label = "Post again";
    else if (pr.status === "completed" && !isAnyKept) label = "Approve";

    const isLoading = drafts.pullOf(pr.number).loading;
    const isOff = doing !== null || unrecorded || isLoading;
    // What is still being written would not be in the review, or be there as it was before.
    const isHeld = () => {
      const pull = drafts.pullOf(pr.number);
      const held = [drafts.draftOf(pr), pull].find((each) => holdsEdit(each, { isPosting: true }));
      // One begun in another review of the pull request goes with that one.
      const isComment = !held && pull.composer?.pipeline === pr.id && holdsComment(pull);
      if (!held && !isComment) return false;

      const writing = held ? held.editing : pull.composer;
      if (held || drafts.viewOf(pr).open) {
        writing.show();
      } else {
        writing.isShown = false;
        drafts.toggleDiff(pr);
      }

      return true;
    };
    const run = () => {
      if (pendingFix) return poster.retryFix(pr);
      if (isHeld()) return null;
      if (fixes && posted) return poster.fix(pr, refs);

      return poster.post(pr, fixes ? refs : null);
    };
    const leads = dock.post === "main";
    const post = pill(label, () => void run(), {
      main: leads,
      tone: leads ? "review" : null,
      icon: "arrowUp",
      key: `pr-post:${pr.id}`,
      disabled: isOff || isEmpty,
    });
    post.title = `${label}: review of #${pr.number} on GitHub`;
    if (isLoading) post.title = "Loading saved PR comments…";
    else if (isEmpty) post.title = "Keep at least one comment or write a summary before posting.";
    if (leads) post.classList.add("dock-main");

    const postAlone = () => {
      if (!isHeld()) void poster.post(pr);
    };
    const postOnly = pill(posted ? "Post again" : "Post only", postAlone, {
      key: `pr-post-only:${pr.id}`,
      disabled: isOff,
    });
    postOnly.hidden = !fixes;

    // As the pull request's Checks side offers it (mark-ready.js, `markReadyPill`).
    const markReady =
      dock.ready &&
      markReadyPill({
        standing: ready.standing,
        main: dock.ready === "main",
        checksRan: Boolean(ready.checksRan),
        key: `pr-ready:${pr.id}`,
        armKey: confirmOf.reviewMarkReady(pr.id),
        disabled: doing !== null,
        run: () => ready.markReady(markReady),
      });
    const acts = dock.post === "more" ? [] : [postOnly, post];
    // It leads only once the draft is reviewed, and then stands last.
    if (markReady?.classList.contains("dock-main")) acts.push(markReady);
    else if (markReady) acts.unshift(markReady);

    return {
      acts,
      more: dock.post === "more" ? [post] : [],
      retry: dock.retry,
      next: dock.next,
      focusMain: (posted || unrecorded) && poster.takeJustPosted(pr),
    };
  }

  return {
    signatureFor,
    build,
    forgetGonePrs(prPipelines) {
      // One that is being posted is held until it is.
      const held = [...prPipelines, ...poster.underWay()];
      poster.forgetPosts(rerun(prPipelines));
      drafts.forgetGone(held, new Set(poster.underWay().map(({ id }) => id)));
      poster.forgetGone(held);
    },
    // Which of `prPipelines` is being posted or holds what the engineer wrote, or null
    // (pr-review-drafts.js, `holder`).
    draftHolder(prPipelines) {
      const [posting] = poster.underWay();

      return posting ? { pipelineId: posting.id } : drafts.holder(prPipelines);
    },
    openDiffFor(pipelineId, number) {
      drafts.viewOf({ id: pipelineId, number }).open = true;
    },
  };
}
