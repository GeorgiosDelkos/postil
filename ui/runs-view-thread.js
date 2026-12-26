// What the Work view (runs-view.js) does with the work of a thread: apply it, open and follow its
// pull request, merge it, or drop it.

import { banner, isAhead, isUnfinished, leads } from "./runs-view-parts.js";
import { confirmPill, iconButton, pill } from "./cockpit-parts.js";
import { el, errorText, postilCheckbox, webUrl } from "./dom.js";
import { uiIcon } from "./ui-icons.js";
import { confirmOf } from "./confirm-keys.js";
import { markdownView } from "./markdown-view.js";
import { asSent, commenterOf, commentThreads } from "./reviews-overview.js";
import {
  autopilotStepNote,
  checkTone,
  prNumberOf,
  onlyHereText,
  ownCheckNote,
  pullWorkText,
} from "./runs-overview.js";
import { checksRanOn, formatAge, methodOf, prStanding, unpushedState } from "./hub.js";
import { markReadyPill } from "./mark-ready.js";
import {
  evaluatePostedPrReview,
  prNextStep,
  reviewComesFirst,
  reviewStanding,
  summarizePostFixReview,
} from "./review-standing.js";

// `ui` is the view's own state: what is open, picked or busy for each thread is kept there.
export function threadWork({
  ui,
  runs,
  pipelineGate,
  hubPrOf,
  redrawDetail,
  latestAfter,
  onError,
}) {
  // What the Hub last read of the pull request `pr` of a thread.
  const hubItemOf = (pr) => hubPrOf(Number(prNumberOf(pr.url)));

  // What GitHub says of merging the pull request of thread `record`, as the Hub last read it.
  function standingOf(record) {
    const pr = record?.pullRequest;
    return pr ? prStanding(hubItemOf(pr)) : null;
  }

  // Whether any check ran on the pull request of thread `record` (hub.js, `checksRanOn`): Mark
  // ready's wording turns on it, and `standingOf` does not tell it.
  function checksRanOf(record) {
    const pr = record?.pullRequest;
    return pr ? checksRanOn(hubItemOf(pr)) : false;
  }

  // Where the commits of thread `record` stand against its pull request as the Hub last read
  // it (hub.js, `unpushedState`): "none", "push" when a push can send them, or "outdated" when
  // they were made on a head the pull request has moved on from since: a push is refused.
  function commitsOf(record) {
    const pr = record?.pullRequest;
    return pr ? unpushedState(pr, record.tip, hubItemOf(pr)) : "none";
  }

  // What only the worktree of thread `record` holds, asked for while no run changes it.
  function onlyHereOf(record) {
    const live = () => runs.liveRuns().some((run) => runs.liveThread(run.id) === record.id);
    return record && !live() ? runs.onlyHere(record.id) : undefined;
  }

  // What of the open panels of thread `threadId` is drawn, for a view's digest.
  function extrasSig(threadId) {
    const extras = ui.prExtras.get(threadId);
    if (!extras) return null;

    const drawn = ({ open, loading, error, list }) => [open, loading, error, list?.length ?? null];

    return [...drawn(extras.checks), ...drawn(extras.comments), extras.actionBusy];
  }

  // What is kept of the pull request of thread `threadId`: the panels of its checks and of its
  // comments, the comments picked, and whether an action on it goes on.
  function prExtrasFor(threadId) {
    let st = ui.prExtras.get(threadId);
    if (!st) {
      const panel = () => ({ open: false, loading: false, error: null, list: null, asked: 0 });
      st = {
        checks: panel(),
        comments: panel(),
        isResolvedOpen: false,
        selectedComments: new Set(),
        actionBusy: false,
      };
      ui.prExtras.set(threadId, st);
    }
    return st;
  }

  // Closes `panel`, or opens it and reads its list from `url`; `onRead` gets the list read. Only
  // the last reading counts.
  async function togglePanel(panel, url, onRead = null) {
    panel.open = !panel.open;
    if (!panel.open) {
      redrawDetail();

      return;
    }

    panel.loading = true;
    panel.error = null;
    panel.asked += 1;
    const { asked } = panel;
    redrawDetail();
    let list;
    let failure = null;
    try {
      const response = await fetch(url);
      if (!response.ok) throw new Error(await response.text());

      list = await response.json();
    } catch (error) {
      failure = errorText(error);
    }

    if (asked !== panel.asked) return;

    if (failure === null) {
      panel.list = list;
      onRead?.(list ?? []);
    }

    panel.error = failure;
    panel.loading = false;
    redrawDetail();
  }

  function toggleThreadChecks(threadId, prUrl) {
    const { checks } = prExtrasFor(threadId);
    return togglePanel(checks, `api/pr/checks?target=${encodeURIComponent(prUrl)}`);
  }

  function toggleThreadComments(threadId, prNumber) {
    const st = prExtrasFor(threadId);
    const url = `api/pr/comments?number=${encodeURIComponent(prNumber)}`;
    return togglePanel(st.comments, url, (comments) => {
      const { open } = commentThreads(comments);
      const ours = open.filter((comment) => commenterOf(comment).ours);
      st.selectedComments = new Set(ours.map((comment) => comment.id));
    });
  }

  // Runs `act` for thread `threadId`, one at a time; what it throws goes to `fail`, by default
  // the page's error.
  async function busyWhile(threadId, act, fail = onError) {
    const st = prExtrasFor(threadId);
    if (st.actionBusy) return;

    st.actionBusy = true;
    redrawDetail();
    try {
      await act();
    } catch (error) {
      fail(errorText(error));
    } finally {
      st.actionBusy = false;
      redrawDetail();
    }
  }

  function runThreadPrAction(threadId, route, payload, sent, fail = onError) {
    return busyWhile(
      threadId,
      async () => {
        await runs.post(route, typeof payload === "function" ? await payload() : payload);
        sent?.();
        if (route === "api/thread/pr/merge" || route === "api/thread/pr/state") {
          runs.markListStale?.();
        }

        runs.refreshThread(threadId);
        await Promise.all([runs.sync(), pipelineGate.sync()]);
      },
      fail,
    );
  }

  // Merges the pull request of thread `threadId` (`methodOf`) and cleans the thread up:
  // its own Merge, and the Merge of the Hub item's Merge stage. A refusal goes to `fail`.
  function mergeThreadPr(threadId, fail = onError) {
    const pr = runs.thread(threadId)?.pullRequest;
    const method = methodOf(pr && hubPrOf(pr));
    const payload = { thread: threadId, method, cleanup: true };

    return runThreadPrAction(threadId, "api/thread/pr/merge", payload, null, fail);
  }

  function applyThreadWithConflictRecovery(threadId, { threeWay = false } = {}) {
    return busyWhile(threadId, async () => {
      try {
        await runs.post(
          "api/thread/apply",
          runs.endingBody(
            threadId,
            threeWay ? { thread: threadId, threeWay: true } : { thread: threadId },
          ),
        );
        ui.applyConflict.delete(threadId);
        runs.refreshThread(threadId);
        await runs.sync();
      } catch (error) {
        const said = errorText(error);
        // Only changes that do not fit the files (src/error.rs, `ApplyConflict`) have a
        // three-way merge to offer; a thread that left no commit, or changed in its worktree,
        // has not.
        if (!threeWay && error?.refused === "no-fit") {
          ui.applyConflict.set(threadId, said);
        } else {
          ui.applyConflict.delete(threadId);
          onError(said);
        }

        redrawDetail();
      }
    });
  }

  // Where the review of the pull request of thread `record` stands (review-standing.js,
  // `reviewStanding`, which the Hub's Review stage reads too): its own `review` by the
  // settings' reviewers, a review stage of `pipeline`, a read-only review of the pull request
  // among the pipelines, a fix of it, or what GitHub decided. `workIds` are the runs that could
  // change the work, the thread's turns and the pipeline's stages that write: a review before
  // the last of them is of older work.
  function threadStanding(record, review, pipeline, workIds) {
    const number = Number(prNumberOf(record?.pullRequest?.url)) || null;
    const ofPr = (each) => each.kind === "pullRequest" && each.number === number;
    const others = number ? pipelineGate.pipelines().filter(ofPr) : [];
    const newest = (list) =>
      list.reduce(
        (best, each) => (!best || (each.createdAt ?? 0) > (best.createdAt ?? 0) ? each : best),
        null,
      );
    const readers = others.filter((each) => !each.writablePr);
    const reader = newest(readers.filter((each) => each.prReviewSubmitted)) ?? newest(readers);
    const fix = pipeline?.writablePr ? pipeline : newest(others.filter((each) => each.writablePr));
    const submitted = reader?.prReviewSubmitted ?? pipeline?.prReviewSubmitted ?? null;
    const prItem = number ? hubPrOf(number) : null;
    const pr = record?.pullRequest ?? null;
    const runAt = (id) => Number(String(id ?? "").slice(1)) || 0;

    const posted = evaluatePostedPrReview({
      reviewSubmitted: submitted,
      fixPipeline: fix,
      thread: record,
      prItem,
      pr,
      ahead: commitsOf(record) === "push",
    });
    const standing = reviewStanding({
      postFix: summarizePostFixReview(review),
      lane: [pipeline],
      reader,
      submitted,
      posted,
      prItem,
      workAt: Math.max(0, ...(workIds ?? []).map(runAt)),
      fixNewer: Boolean(fix && reader && (fix.createdAt ?? 0) >= (reader.createdAt ?? 0)),
      isPushed: commitsOf(record) === "none",
    });

    // Whether a fix of what the review found was pushed, too: the merge then comes next.
    return { ...standing, fixed: posted.fixedAfterReview };
  }

  // What can be done with the work of thread `root`, from its `record`: `info` for the quiet line
  // of the card, `tools`, `acts` and `more` for the dock, and `sections` for what is open or
  // failed. One action is the main one: what brings the work a step on. `infoOnly` while the
  // pipeline still goes. `standing` is where the review of its pull request stands
  // (`threadStanding`): until one is done, the review leads a draft, not Mark ready, which
  // reviews nothing, and while what one found is open nothing leads.
  function threadParts(
    root,
    latestId,
    record,
    busy,
    {
      reviewControl = null,
      standing = null,
      isIssuePipeline = false,
      infoOnly = false,
      pipeline = null,
    } = {},
  ) {
    const parts = { info: [], tools: [], acts: [], more: [], sections: [] };
    const { tools, acts, more, sections } = parts;
    const pr = record.pullRequest;
    const prNumber = prNumberOf(pr?.url);
    const prBusy = Boolean(record.pullRequestWork && record.pullRequestWork.kind !== "failed");
    const extras = prExtrasFor(root.id);
    const disabled = busy || prBusy || extras.actionBusy;

    if (record.branch) {
      const name = el("code", "runs-branch-name", record.branch);
      name.title = record.branch;
      parts.info.push(name);
    }

    const safePrUrl = webUrl(pr?.url);
    if (safePrUrl) {
      const link = el("a", "md-link", prNumber ? `PR #${prNumber}` : "PR");
      link.href = safePrUrl;
      link.rel = "noopener noreferrer";
      link.title = `${pr.state}${pr.isDraft ? ", draft" : ""} · open on GitHub`;
      parts.info.push(link);
    }

    if (infoOnly) return parts;

    const isReadOnly = Boolean(root.readOnly || record.mode === "read");
    const actionable = isUnfinished(record);
    const merging = actionable && Array.isArray(record.mergeUnderWay);
    const cleanup = (label) =>
      confirmPill(label, () => void busyWhile(root.id, () => runs.endThread(root.id, "discard")), {
        key: `discard:${root.id}`,
        ...confirmOf.threadDiscard(root.id, { tip: record.tip, readOnly: isReadOnly }),
        disabled,
        icon: "trash",
      });
    const openPr = (isMain) =>
      pill("Open PR", () => void busyWhile(root.id, () => runs.openPullRequest(root.id)), {
        key: `pr:${root.id}`,
        main: isMain,
        tone: isMain ? "cyan" : null,
        disabled,
        icon: "pr",
      });
    const apply = (isMain) => {
      const button = pill("Apply", () => void applyThreadWithConflictRecovery(root.id), {
        key: `${isMain ? "apply" : "apply-local"}:${root.id}`,
        main: isMain,
        disabled,
        icon: "check",
      });
      button.title = "Write these changes into your own files";
      return button;
    };
    const onPr = (label, route, options, extra = {}) =>
      pill(label, () => void runThreadPrAction(root.id, route, { thread: root.id, ...extra }), {
        disabled,
        ...options,
      });

    if (merging) sections.push(mergeUnderWayBanner(root, latestId, record, disabled));

    if (actionable && isReadOnly) {
      more.push(cleanup("Clean up"));
    } else if (actionable && !pr && !busy && record.tip && record.tip === record.fork) {
      // Nothing was changed: what is left is to write to the agent, or to drop it. The rest stays
      // at hand, for a commit the engineer made in the worktree.
      if (reviewControl) more.push(reviewControl);
      const quiet = apply(false);
      quiet.title =
        "The thread left no commit: Apply writes only a commit you made in its worktree";
      more.push(quiet, openPr(false), cleanup("Discard"));
    } else if (actionable && !pr) {
      if (reviewControl) acts.push(reviewControl);
      // An issue's work goes to GitHub, a note's into the engineer's own files.
      acts.push(leads(isIssuePipeline ? openPr(true) : apply(true)));
      more.push(isIssuePipeline ? apply(false) : openPr(false), cleanup("Discard"));
    } else if (actionable && pr.state === "open") {
      const commits = commitsOf(record);
      const ahead = commits === "push";

      // Made on a head the pull request moved on from: nothing to push, only to read or drop.
      const outdated = commits === "outdated";
      const isDraft = pr.isDraft !== false;

      // While a merge is under way its banner holds the ways on: nothing leads over it, and
      // Push and Mark ready, which the server refuses half merged, are not put forward.
      // Out of date, nothing leads either: no push can send the commits, and a merge, which
      // would end the thread, is refused while they are not pushed.
      const reviewFirst = reviewComesFirst(prNumber ? hubPrOf(Number(prNumber)) : null, {
        standing,
        fixed: Boolean(standing?.fixed),
      });
      // Nothing is the main thing to do while the checks run or fail; Merge stays at hand. So it
      // does with no reviewer to start, as a review of a ready one is made elsewhere then.
      const isChecked = ["clear", null].includes(standingOf(record));
      const step = {
        ahead,
        isDraft,
        standing,
        reviewFirst: reviewFirst && isChecked && Boolean(reviewControl),
      };
      const next = merging || outdated ? null : prNextStep(step);
      const unreviewed = next === "review" || next === "fix";
      const held = !isChecked || (next === "merge" && reviewFirst);

      // New commits are reviewed before they are pushed; otherwise a review is the rarer wish.
      if (reviewControl && !unreviewed) (ahead ? acts : more).push(reviewControl);
      const buttons = {
        push: outdated
          ? null
          : onPr("Push", "api/thread/pr/push", {
              key: `push:${root.id}`,
              main: next === "push",
              tone: next === "push" ? "cyan" : null,
              icon: "cloud",
            }),
        ready:
          isDraft && !outdated
            ? markReadyPill({
                standing,
                main: next === "ready",
                checksRan: checksRanOf(record),
                key: `ready:${root.id}`,
                armKey: confirmOf.threadMarkReady(root.id),
                disabled,
                run: () =>
                  void runThreadPrAction(root.id, "api/thread/pr/ready", { thread: root.id }),
              })
            : null,
        merge: outdated
          ? null
          : confirmPill("Merge", () => void mergeThreadPr(root.id), {
              key: `merge:${root.id}`,
              ...confirmOf.threadMerge(root.id, { head: pr?.lastPushed }),
              main: next === "merge" && !held,
              tone: next === "merge" && !held ? "cyan" : null,
              disabled,
              icon: "gitMerge",
            }),
      };
      for (const [id, button] of Object.entries(buttons)) {
        if (button && id !== next && !(id === "ready" && unreviewed)) more.push(button);
      }

      if (unreviewed) {
        // Mark ready stands by the review, asking twice; with no reviewer to start, alone.
        // What a review found is dealt with in its own section: nothing leads over that.
        if (buttons.ready) acts.push(buttons.ready);
        if (reviewControl && next === "review") {
          reviewControl.classList.add("is-main");
          reviewControl.firstChild.prepend(uiIcon("shieldCheck"));
          acts.push(leads(reviewControl));
        } else if (reviewControl) {
          acts.push(reviewControl);
        }
      } else if (next) {
        acts.push(next === "merge" && held ? buttons.merge : leads(buttons[next]));
      }

      tools.push(
        iconButton("shieldCheck", "Checks", () => void toggleThreadChecks(root.id, pr.url), {
          key: `checks:${root.id}`,
          pressed: extras.checks.open,
        }),
      );
      if (prNumber) {
        const toggle = () => void toggleThreadComments(root.id, Number(prNumber));
        const options = { key: `comments:${root.id}`, pressed: extras.comments.open };
        tools.push(iconButton("ask", "Comments", toggle, options));
      }

      more.push(
        apply(false),
        onPr("Refresh", "api/thread/pr/state", { key: `refresh-pr:${root.id}`, icon: "refresh" }),
      );
      // Out of date, dropping the work is what is left to do with it, at hand.
      (outdated ? acts : more).push(cleanup("Discard"));
    } else if (actionable) {
      // Merged or closed, with local commits or edits that are nowhere else.
      const ahead = isAhead(record);
      parts.info.push(ahead ? "commits not pushed are kept" : "worktree is kept");
      if (ahead) acts.push(apply(false));
      acts.push(cleanup("Clean up"));
    }

    // Reactive conflict recovery: only surface 3-Way Apply when a standard Apply actually fails.
    const conflict = ui.applyConflict.get(root.id);
    if (conflict && actionable && !isReadOnly) {
      sections.push(applyConflictBanner(root.id, conflict, disabled));
    }

    sections.push(...workNotes(record, pipeline, !actionable));
    if (pr?.state === "open" && extras.checks.open) {
      sections.push(checksBox(root, latestId, extras, disabled));
    }

    if (pr?.state === "open" && extras.comments.open) {
      sections.push(commentsBox(root, latestId, extras, disabled));
    }

    return parts;
  }

  // What stands in the way of thread work, `title` and why, and the ways on.
  function conflictBanner(title, why, ways) {
    const node = el("div", "runs-conflict-banner");
    const copy = el("div", "runs-conflict-copy");
    copy.append(el("strong", "", title), el("span", "meta", why));
    const buttons = el("div", "runs-conflict-actions");
    buttons.append(...ways);
    node.append(copy, buttons);

    return node;
  }

  // A merge of the base branch that Postil started and a turn left unfinished: the thread
  // is not pushed, applied or discarded half merged, so the ways on are here.
  function mergeUnderWayBanner(root, latestId, record, disabled) {
    const left = record.mergeUnderWay;
    const why =
      left.length === 0
        ? "Every path is resolved, and nothing is committed yet."
        : `Conflicts are left in ${left.join(", ")}.`;
    const ways = [];
    if (record.pullRequest?.state === "open") {
      const body = async () => ({ thread: root.id, latestRun: await latestAfter(latestId) });
      ways.push(
        pill(
          "Resolve conflicts",
          () => void runThreadPrAction(root.id, "api/thread/resolve-conflicts", body),
          { main: true, disabled, icon: "bolt", key: `resolve:${root.id}` },
        ),
      );
    }

    const back = confirmPill(
      "Take the merge back",
      () => void runThreadPrAction(root.id, "api/thread/take-back-merge", { thread: root.id }),
      { key: `take-back:${root.id}`, ...confirmOf.takeBack(root.id), disabled, icon: "trash" },
    );
    back.title =
      "Abort the merge: the branch goes back to where it was, and what was resolved is kept under a ref";
    ways.push(back);

    return conflictBanner("A merge of the base branch is under way", why, ways);
  }

  // An Apply that did not fit the engineer's files, as `why` says.
  function applyConflictBanner(threadId, why, disabled) {
    const threeWay = pill(
      "Merge both",
      () => void applyThreadWithConflictRecovery(threadId, { threeWay: true }),
      { main: true, disabled },
    );
    threeWay.title = "Apply with a three-way merge; what conflicts is marked in the files";
    const dismiss = pill("Dismiss", () => {
      ui.applyConflict.delete(threadId);
      redrawDetail();
    });

    return conflictBanner("Your files changed in the same places", why, [threeWay, dismiss]);
  }

  // What there is to say of the work of thread `record`, whose thread has `ended` or not: what
  // failed, what Autopilot left, what only its worktree holds, and what goes on.
  function workNotes(record, pipeline, ended) {
    const notes = [];
    const work = record.pullRequestWork;

    // What Autopilot did not do for its own pipeline, and why; its failure is said once.
    const standsAt = {
      hasPr: Boolean(record.pullRequest),
      ahead: commitsOf(record) === "push",
      ended,
    };
    const stepNote = autopilotStepNote(pipeline, standsAt);
    const prError = work?.kind === "failed" ? work.error : null;
    if (prError !== null && prError !== stepNote?.why) {
      const failed = banner(`PR error: ${prError}`, "error");
      // What the failing command said, when the error says it in plain words.
      if (work.detail) failed.title = work.detail;
      notes.push(failed);
    }

    if (stepNote) {
      const note = banner(stepNote.text, stepNote.tone);
      note.classList.add("autopilot-step");
      // What the failing command said, when its error, the note's reason, says it in words.
      if (stepNote.why === prError && work.detail) note.title = work.detail;
      notes.push(note);
    }

    const onlyHere = onlyHereText(onlyHereOf(record));
    if (onlyHere) {
      const note = banner(onlyHere, "info");
      note.classList.add("only-here");
      notes.push(note);
      runs.saidOnlyHere(record.id);
    }

    const checked = ownCheckNote(pipeline, { ...standsAt, tip: record.tip });
    if (checked) {
      const note = banner(checked.text, checked.tone);
      note.classList.add("own-check");
      notes.push(note);
    }

    const doing = pullWorkText(work);
    if (doing) notes.push(banner(doing, "info"));

    return notes;
  }

  // The box of an open `panel`: `loading` while it is read, `failed` and why when it could not
  // be, `none` when there is nothing, or what `rows(list)` makes of its list.
  function panelBox(panel, { loading, failed, none, rows }) {
    const hint = (text) => el("p", "hub-insp-hint", text);
    const box = el("div", "row-card runs-findings-list");
    if (panel.loading) box.append(hint(loading));
    else if (panel.error) box.append(banner(`${failed}: ${panel.error}`));
    else if (!panel.list?.length) box.append(hint(none));
    else box.append(...rows(panel.list));

    return box;
  }

  const CHECK_MARK = { done: "✓", failed: "✗" };

  // The checks of the pull request of thread `root`, and a way to have what fails fixed.
  function checksBox(root, latestId, extras, disabled) {
    const rows = (checks) => {
      const shown = checks.map((check) => {
        const tone = checkTone(check);
        const row = el("div", "runs-check-row");
        row.append(
          el("span", `tool-state ${tone}`, CHECK_MARK[tone] ?? "·"),
          el("code", "runs-check-cmd", check.name || "check"),
          el("span", "meta", check.conclusion || check.status || "PENDING"),
        );

        return row;
      });
      if (!checks.some((check) => checkTone(check) === "failed")) return shown;

      const body = async () => ({ thread: root.id, latestRun: await latestAfter(latestId) });
      const fix = pill(
        "Fix with an agent",
        () => void runThreadPrAction(root.id, "api/thread/fix-ci", body),
        { main: true, tone: "magenta", disabled, icon: "bolt", key: `fix-ci:${root.id}` },
      );

      return [...shown, fix];
    };

    return panelBox(extras.checks, {
      loading: "Loading CI checks…",
      failed: "Could not load CI checks",
      none: "No CI checks reported on this PR.",
      rows,
    });
  }

  // Where review comment `comment` was made, in words.
  function commentPlace({ path, line, outdated, before }) {
    if (!path) return "General";

    const age = outdated ? " (outdated)" : before ? " (before the change)" : "";

    return `${path}${line ? `:${line}` : ""}${age}`;
  }

  // The review comments on the pull request of thread `root`, to tick for an agent to address.
  function commentsBox(root, latestId, extras, disabled) {
    const { selectedComments: picked } = extras;
    const chosen = () => extras.comments.list.filter((comment) => picked.has(comment.id));
    const address = pill(
      "Address with an agent",
      () => {
        const comments = chosen();
        if (comments.length === 0) return;

        const body = async () => ({ latestRun: await latestAfter(latestId), comments });
        const route = "api/thread/address-comments";
        void runThreadPrAction(root.id, route, body, () => extras.selectedComments.clear());
      },
      { main: true, tone: "magenta", icon: "bolt", key: `address:${root.id}` },
    );
    const syncAddress = () => {
      address.disabled = disabled || chosen().length === 0;
    };

    const commentRow = (comment) => {
      const commenter = commenterOf(comment);
      const author = comment.author || "reviewer";
      const row = el("div", `proposal-item${comment.replyTo ? " is-reply" : ""}`);
      const box = postilCheckbox({
        checked: picked.has(comment.id),
        ariaLabel: `Select comment by ${author}, ${commenter.says}`,
        onChange: (checked) => {
          if (checked) picked.add(comment.id);
          else picked.delete(comment.id);
          syncAddress();
        },
      });
      const text = el("div", "proposal-text");
      text.append(
        el("div", "proposal-title", `@${author} · ${commentPlace(comment)}`),
        el(
          "div",
          commenter.ours ? "meta" : "meta tone-attention",
          [commenter.says, formatAge(comment.createdAt)].filter(Boolean).join(" · "),
        ),
        // Read before it is ticked, so whole: Markdown would hide a part of it.
        commenter.ours
          ? markdownView(comment.body, "md-small")
          : el("div", "comment-source", asSent(comment.body)),
      );
      row.append(box, text);
      const url = webUrl(comment.url);
      if (url) {
        const link = el("a", "icon-button");
        link.href = url;
        link.rel = "noopener noreferrer";
        link.title = "Open the comment on GitHub";
        link.setAttribute("aria-label", `Open the comment by ${author} on GitHub`);
        link.append(uiIcon("externalLink"));
        row.append(link);
      }

      return row;
    };

    // The resolved ones are dealt with: folded, and not ticked.
    const resolvedBox = (resolved) => {
      const folded = el("details", "runs-resolved-comments");
      folded.open = extras.isResolvedOpen;
      folded.addEventListener("toggle", () => (extras.isResolvedOpen = folded.open));
      folded.append(
        el("summary", "hub-insp-hint", `${resolved.length} resolved`),
        ...resolved.map(commentRow),
      );

      return folded;
    };

    const rows = (comments) => {
      syncAddress();
      const { open, resolved } = commentThreads(comments);
      const shown = open.map(commentRow);
      if (open.length === 0) shown.push(el("p", "hub-insp-hint", "Every comment is resolved."));
      if (resolved.length > 0) shown.push(resolvedBox(resolved));
      shown.push(address);
      if (comments.every((comment) => commenterOf(comment).ours)) return shown;

      const hint =
        "Comments from outside the repository are shown as the agent gets them. Read one before you tick it.";

      return [el("p", "hub-insp-hint", hint), ...shown];
    };

    return panelBox(extras.comments, {
      loading: "Loading PR review comments…",
      failed: "Could not load PR comments",
      none: "No review comments on this PR.",
      rows,
    });
  }

  return {
    standingOf,
    checksRanOf,
    commitsOf,
    onlyHereOf,
    extrasSig,
    runThreadPrAction,
    mergeThreadPr,
    threadStanding,
    threadParts,
  };
}
