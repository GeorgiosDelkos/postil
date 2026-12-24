// What the Work view (runs-view.js) does with the work of a thread: apply it, open and follow its
// pull request, merge it, or drop it.

import { isAhead } from "./runs-view-parts.js";
import { confirmPill, iconButton, pill } from "./cockpit-parts.js";
import { el, postilCheckbox, webUrl } from "./dom.js";
import { uiIcon } from "./ui-icons.js";
import { confirmOf } from "./confirm-keys.js";
import { markdownView } from "./markdown-view.js";
import { asSent, commenterOf } from "./reviews-overview.js";
import {
  autopilotStepNote,
  checkTone,
  prNumberOf,
  onlyHereText,
  ownCheckNote,
  pullWorkText,
} from "./runs-overview.js";
import { checksRanOn, prStanding, unpushedState } from "./hub.js";
import { markReadyPill } from "./hub-stages.js";
import {
  evaluatePostedPrReview,
  prNextStep,
  reviewStanding,
  summarizePostFixReview,
} from "./timeline-model.js";

// `ui` is the view's own state: what is open, picked or busy for each thread is kept there.
export function threadWork({ ui, runs, pipelineGate, hubPrOf, redrawDetail, onError }) {
  // What GitHub says of merging the pull request of thread `record`, as the Hub last read it.
  function standingOf(record) {
    const pr = record?.pullRequest;
    return pr ? prStanding(hubPrOf(Number(prNumberOf(pr.url)))) : null;
  }

  // Whether any check ran on the pull request of thread `record` (hub.js, `checksRanOn`): Mark
  // ready's wording turns on it, and `standingOf` does not tell it.
  function checksRanOf(record) {
    const pr = record?.pullRequest;
    return pr ? checksRanOn(hubPrOf(Number(prNumberOf(pr.url)))) : false;
  }

  // Where the commits of thread `record` stand against its pull request as the Hub last read
  // it (hub.js, `unpushedState`): "none", "push", or "outdated".
  function commitsOf(record) {
    const pr = record?.pullRequest;
    if (!pr) return "none";
    return unpushedState(pr, record.tip, hubPrOf(Number(prNumberOf(pr.url))));
  }

  // Whether thread `record` has commits not pushed that were made on a head its pull request
  // has moved on from since: a push of them is refused.
  const outdatedOf = (record) => commitsOf(record) === "outdated";

  // Whether thread `record` has commits not pushed that a push can send.
  const pushableOf = (record) => commitsOf(record) === "push";

  // What only the worktree of thread `record` holds, asked for while no run changes it.
  function onlyHereOf(record) {
    const live = () => runs.liveRuns().some((run) => runs.liveThread(run.id) === record.id);
    return record && !live() ? runs.onlyHere(record.id) : undefined;
  }

  function extrasSig(threadId) {
    const extras = ui.prExtras.get(threadId);
    return extras
      ? [
          extras.checksOpen,
          extras.checksLoading,
          extras.checksError,
          extras.checks?.length ?? null,
          extras.commentsOpen,
          extras.commentsLoading,
          extras.commentsError,
          extras.comments?.length ?? null,
          extras.actionBusy,
        ]
      : null;
  }

  function prExtrasFor(threadId) {
    let st = ui.prExtras.get(threadId);
    if (!st) {
      st = {
        checksOpen: false,
        checksLoading: false,
        checks: null,
        checksError: null,
        commentsOpen: false,
        commentsLoading: false,
        comments: null,
        commentsError: null,
        selectedComments: new Set(),
        actionBusy: false,
      };
      ui.prExtras.set(threadId, st);
    }
    return st;
  }

  async function toggleThreadChecks(threadId, prUrl) {
    const st = prExtrasFor(threadId);
    if (st.checksOpen) {
      st.checksOpen = false;
      redrawDetail();

      return;
    }

    st.checksOpen = true;
    st.checksLoading = true;
    st.checksError = null;
    const seq = (st.checksSeq = (st.checksSeq ?? 0) + 1);
    redrawDetail();
    let checks;
    let checksError = null;
    try {
      const res = await fetch(`api/pr/checks?target=${encodeURIComponent(prUrl)}`);
      if (!res.ok) throw new Error(await res.text());
      checks = await res.json();
    } catch (error) {
      checksError = String(error?.message ?? error);
    }

    if (seq !== st.checksSeq) return;
    if (checksError === null) st.checks = checks;
    st.checksError = checksError;
    st.checksLoading = false;
    redrawDetail();
  }

  async function toggleThreadComments(threadId, prNumber) {
    const st = prExtrasFor(threadId);
    if (st.commentsOpen) {
      st.commentsOpen = false;
      redrawDetail();

      return;
    }

    st.commentsOpen = true;
    st.commentsLoading = true;
    st.commentsError = null;
    const seq = (st.commentsSeq = (st.commentsSeq ?? 0) + 1);
    redrawDetail();
    let comments;
    let commentsError = null;
    try {
      const res = await fetch(`api/pr/comments?number=${encodeURIComponent(prNumber)}`);
      if (!res.ok) throw new Error(await res.text());
      comments = await res.json();
    } catch (error) {
      commentsError = String(error?.message ?? error);
    }

    if (seq !== st.commentsSeq) return;

    if (commentsError === null) {
      st.comments = comments;
      const ours = (comments ?? []).filter((c) => commenterOf(c).ours);
      st.selectedComments = new Set(ours.map((c) => c.id));
    }

    st.commentsError = commentsError;
    st.commentsLoading = false;
    redrawDetail();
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
      fail(String(error?.message ?? error));
    } finally {
      st.actionBusy = false;
      redrawDetail();
    }
  }

  function runThreadPrAction(threadId, route, payload, sent, fail = onError) {
    return busyWhile(
      threadId,
      async () => {
        await runs.post(route, payload);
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

  // Merges the pull request of thread `threadId` with a merge commit and cleans the thread up:
  // its own Merge, and the Merge of the Hub item's Merge stage. A refusal goes to `fail`.
  function mergeThreadPr(threadId, fail = onError) {
    const payload = { thread: threadId, method: "merge", cleanup: true };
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
        const msg = String(error?.message ?? error);
        // Only changes that do not fit the files (src/error.rs, `ApplyConflict`) have a
        // three-way merge to offer; a thread that left no commit, or changed in its worktree,
        // has not.
        if (!threeWay && error?.refused === "no-fit") {
          ui.applyConflict.set(threadId, msg);
          redrawDetail();
        } else {
          ui.applyConflict.delete(threadId);
          onError(msg);
          redrawDetail();
        }
      }
    });
  }

  // Where the review of the pull request of thread `record` stands (timeline-model.js,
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

    return reviewStanding({
      postFix: summarizePostFixReview(review),
      lane: [pipeline],
      reader,
      submitted,
      posted: evaluatePostedPrReview({
        reviewSubmitted: submitted,
        fixPipeline: fix,
        thread: record,
        prItem,
        pr,
        ahead: pushableOf(record),
      }),
      prItem,
      workAt: Math.max(0, ...(workIds ?? []).map(runAt)),
      fixNewer: Boolean(fix && reader && (fix.createdAt ?? 0) >= (reader.createdAt ?? 0)),
    });
  }

  // What can be done with the work of thread `root`, from its `record`: `info` for the quiet line
  // of the card, `tools`, `acts` and `more` for the dock, and `sections` for what is open or
  // failed. One action is the main one: what brings the work a step on. `infoOnly` while the
  // pipeline still goes. `standing` is where the review of its pull request stands
  // (`threadStanding`): until one is done, the review leads a draft, not Mark ready, which
  // reviews nothing, and while what one found is open nothing leads.
  function threadParts(
    root,
    latest,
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
    const actionable = record.state === "open" || record.state === "evicted";
    const main = (button) => {
      button.classList.add("dock-main");
      return button;
    };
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

    // A merge of the base branch that Postil started and a turn left unfinished: the thread
    // is not pushed, applied or discarded half merged, so the ways on are here. Drawn as the
    // banner of an Apply that conflicted is: what stands in the way, then what to do.
    if (actionable && Array.isArray(record.mergeUnderWay)) {
      const left = record.mergeUnderWay;
      const banner = el("div", "runs-conflict-banner");
      const copy = el("div", "runs-conflict-copy");
      copy.append(
        el("strong", "", "A merge of the base branch is under way"),
        el(
          "span",
          "meta",
          left.length === 0
            ? "Every path is resolved, and nothing is committed yet."
            : `Conflicts are left in ${left.join(", ")}.`,
        ),
      );
      const ways = el("div", "runs-conflict-actions");
      if (pr?.state === "open") {
        ways.append(
          pill(
            "Resolve conflicts",
            () =>
              void runThreadPrAction(root.id, "api/thread/resolve-conflicts", {
                thread: root.id,
                latestRun: latest.id,
              }),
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
      ways.append(back);
      banner.append(copy, ways);
      sections.push(banner);
    }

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
      acts.push(main(isIssuePipeline ? openPr(true) : apply(true)));
      more.push(isIssuePipeline ? apply(false) : openPr(false), cleanup("Discard"));
    } else if (actionable && pr.state === "open") {
      const ahead = pushableOf(record);

      // Made on a head the pull request moved on from: nothing to push, only to read or drop.
      const outdated = outdatedOf(record);
      const isDraft = pr.isDraft !== false;

      // While a merge is under way its banner holds the ways on: nothing leads over it, and
      // Push and Mark ready, which the server refuses half merged, are not put forward.
      const merging = Array.isArray(record.mergeUnderWay);
      // Out of date, nothing leads either: no push can send the commits, and a merge, which
      // would end the thread, is refused while they are not pushed.
      const next = merging || outdated ? null : prNextStep({ ahead, isDraft, standing });
      const unreviewed = next === "review" || next === "fix";

      // Nothing is the main thing to do while the checks run or fail; Merge stays at hand.
      const held = !["clear", null].includes(standingOf(record));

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
        acts.push(buttons.ready);
        if (reviewControl && next === "review") {
          reviewControl.classList.add("is-main");
          reviewControl.firstChild.prepend(uiIcon("shieldCheck"));
          acts.push(main(reviewControl));
        } else if (reviewControl) {
          acts.push(reviewControl);
        }
      } else if (next) {
        acts.push(next === "merge" && held ? buttons.merge : main(buttons[next]));
      }

      tools.push(
        iconButton("shieldCheck", "Checks", () => void toggleThreadChecks(root.id, pr.url), {
          key: `checks:${root.id}`,
          pressed: extras.checksOpen,
        }),
      );
      if (prNumber) {
        const toggle = () => void toggleThreadComments(root.id, Number(prNumber));
        const options = { key: `comments:${root.id}`, pressed: extras.commentsOpen };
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
    const conflictError = ui.applyConflict.get(root.id);
    if (conflictError && actionable && !isReadOnly) {
      const recovery = el("div", "runs-conflict-banner");
      const copy = el("div", "runs-conflict-copy");
      copy.append(
        el("strong", "", "Your files changed in the same places"),
        el("span", "meta", conflictError),
      );
      const recoveryBtns = el("div", "runs-conflict-actions");
      const threeWayBtn = pill(
        "Merge both",
        () => void applyThreadWithConflictRecovery(root.id, { threeWay: true }),
        { main: true, disabled },
      );
      threeWayBtn.title = "Apply with a three-way merge; what conflicts is marked in the files";
      const dismissBtn = pill("Dismiss", () => {
        ui.applyConflict.delete(root.id);
        redrawDetail();
      });
      recoveryBtns.append(threeWayBtn, dismissBtn);
      recovery.append(copy, recoveryBtns);
      sections.push(recovery);
    }

    // What Autopilot did not do for its own pipeline, and why; its failure is said once.
    const standsAt = { hasPr: Boolean(pr), ahead: pushableOf(record), ended: !actionable };
    const stepNote = autopilotStepNote(pipeline, standsAt);
    const prError = record.pullRequestWork?.kind === "failed" ? record.pullRequestWork.error : null;
    if (prError !== null && prError !== stepNote?.why) {
      const banner = el("div", "hub-banner tone-error", `PR error: ${prError}`);
      // What the failing command said, when the error says it in plain words.
      if (record.pullRequestWork.detail) banner.title = record.pullRequestWork.detail;
      sections.push(banner);
    }

    if (stepNote) {
      const note = el("div", `hub-banner tone-${stepNote.tone} autopilot-step`, stepNote.text);
      // What the failing command said, when its error, the note's reason, says it in words.
      if (stepNote.why === prError && record.pullRequestWork.detail) {
        note.title = record.pullRequestWork.detail;
      }
      sections.push(note);
    }

    const onlyHere = onlyHereText(onlyHereOf(record));
    if (onlyHere) {
      sections.push(el("div", "hub-banner tone-info only-here", onlyHere));
      runs.saidOnlyHere(record.id);
    }

    const checked = ownCheckNote(pipeline, { ...standsAt, tip: record.tip });
    if (checked)
      sections.push(el("div", `hub-banner tone-${checked.tone} own-check`, checked.text));

    const doing = pullWorkText(record.pullRequestWork);
    if (doing) sections.push(el("div", "hub-banner tone-info", doing));

    if (pr?.state === "open" && extras.checksOpen) {
      const ciBox = el("div", "row-card runs-findings-list");
      if (extras.checksLoading) {
        ciBox.append(el("p", "hub-insp-hint", "Loading CI checks…"));
      } else if (extras.checksError) {
        ciBox.append(el("div", "hub-banner", `Could not load CI checks: ${extras.checksError}`));
      } else if (!extras.checks?.length) {
        ciBox.append(el("p", "hub-insp-hint", "No CI checks reported on this PR."));
      } else {
        let hasFailing = false;
        for (const chk of extras.checks) {
          if (checkTone(chk) === "failed") hasFailing = true;
          const row = el("div", "runs-check-row");
          row.append(
            el(
              "span",
              `tool-state ${checkTone(chk)}`,
              checkTone(chk) === "done" ? "✓" : checkTone(chk) === "failed" ? "✗" : "·",
            ),
            el("code", "runs-check-cmd", chk.name || "check"),
            el("span", "meta", chk.conclusion || chk.status || "PENDING"),
          );
          ciBox.append(row);
        }
        if (hasFailing) {
          const fixBtn = pill(
            "Fix with an agent",
            () =>
              void runThreadPrAction(root.id, "api/thread/fix-ci", {
                thread: root.id,
                latestRun: latest.id,
              }),
            { main: true, tone: "magenta", disabled, icon: "bolt", key: `fix-ci:${root.id}` },
          );
          ciBox.append(fixBtn);
        }
      }
      sections.push(ciBox);
    }

    if (pr?.state === "open" && extras.commentsOpen) {
      const cBox = el("div", "row-card runs-findings-list");
      if (extras.commentsLoading) {
        cBox.append(el("p", "hub-insp-hint", "Loading PR review comments…"));
      } else if (extras.commentsError) {
        cBox.append(el("div", "hub-banner", `Could not load PR comments: ${extras.commentsError}`));
      } else if (!extras.comments?.length) {
        cBox.append(el("p", "hub-insp-hint", "No review comments on this PR."));
      } else {
        const chosenComments = () =>
          extras.comments.filter((c) => extras.selectedComments.has(c.id));
        const anyChosen = () => chosenComments().length > 0;
        const address = () => {
          const chosen = chosenComments();
          if (chosen.length === 0) return;
          void runThreadPrAction(
            root.id,
            "api/thread/address-comments",
            { latestRun: latest.id, comments: chosen },
            () => extras.selectedComments.clear(),
          );
        };
        const addrBtn = pill("Address with an agent", address, {
          main: true,
          tone: "magenta",
          disabled: disabled || !anyChosen(),
          icon: "bolt",
          key: `address:${root.id}`,
        });
        if (extras.comments.some((c) => !commenterOf(c).ours)) {
          const hint =
            "Comments from outside the repository are shown as the agent gets them. Read one before you tick it.";
          cBox.append(el("p", "hub-insp-hint", hint));
        }

        for (const c of extras.comments) {
          const commenter = commenterOf(c);
          const row = el("div", "proposal-item");
          const cb = postilCheckbox({
            checked: extras.selectedComments.has(c.id),
            ariaLabel: `Select comment by ${c.author || "reviewer"}, ${commenter.says}`,
            onChange: (checked) => {
              if (checked) extras.selectedComments.add(c.id);
              else extras.selectedComments.delete(c.id);
              addrBtn.disabled = disabled || !anyChosen();
            },
          });
          const where = c.path
            ? `${c.path}${c.line ? `:${c.line}` : ""}${c.outdated ? " (outdated)" : c.before ? " (before the change)" : ""}`
            : "General";
          const infoEl = el("div", "proposal-text");
          infoEl.append(
            el("div", "proposal-title", `@${c.author || "reviewer"} · ${where}`),
            el("div", commenter.ours ? "meta" : "meta tone-attention", commenter.says),
            // Read before it is ticked, so whole: Markdown would hide a part of it.
            commenter.ours
              ? markdownView(c.body, "md-small")
              : el("div", "comment-source", asSent(c.body)),
          );
          row.append(cb, infoEl);
          cBox.append(row);
        }

        cBox.append(addrBtn);
      }
      sections.push(cBox);
    }

    return parts;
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
