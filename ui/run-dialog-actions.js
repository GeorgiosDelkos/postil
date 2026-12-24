// What can be done with a thread's work in the run dialog (run-dialog.js): see its changes, have
// it reviewed, and end it.

import { keepPick, reviewButton, reviewPicker } from "./dialog-parts.js";
import { el, plainButton, webUrl } from "./dom.js";
import { actOnSecondClick } from "./second-click.js";
import { confirmOf } from "./confirm-keys.js";
import { reviewCandidates } from "./settings.js";
import { onlyHereText, prNumberOf, pullWorkText } from "./runs-overview.js";
import { isLive } from "./run.js";
import { ended, readsOnly } from "./run-dialog-parts.js";

export function threadActions({
  store,
  detailEl,
  pick,
  reviewerChoices,
  busyThread,
  onlyHereOf,
  holdDraft,
  drawDetail,
  showChanges,
  changeMapState,
  showChangeMap,
}) {
  // One bar of what can be done with the thread's work, read-only actions at the start and
  // the ones that decide at the end, the main one last (docs/design.md, "Ending a thread"); under
  // it, the picker of reviewers when it is open, and a line that says where the work is and
  // what Apply and the pull request do with it.
  function actionBar(view, latest, record, review, rereading = false) {
    const bar = el("div", "run-actions");
    const start = el("span", "run-actions-group");
    const end = el("span", "run-actions-group run-actions-end");
    const parts = [bar];

    // A run with no snapshot (it only reads, or taking one failed) has no changes view.
    if (view.entries.some((entry) => entry.kind === "snapshot")) {
      const button = plainButton("button run-detail-changes", "Changes");
      button.title =
        latest.id === view.id
          ? `What ${view.id} changed`
          : `What ${view.id} to ${latest.id} changed`;
      button.addEventListener("click", () => {
        if (holdDraft("leaving it")) return;
        detailEl.close();
        showChanges(view.id, latest.id);
      });
      start.append(button);
      const map = changeMapButton(view, latest);
      if (map) start.append(map);
    }

    const reads = readsOnly(view, record);
    // A thread that only reads changed nothing to review (src/run.rs, `Runner::review`), and
    // one applied or discarded takes no more runs.
    if (!view.review && !reads && !view.analysis && !ended(record)) {
      const choices = reviewerChoices();
      const candidates = reviewCandidates(choices.reviewers, choices.enabled);
      keepPick(pick, view.id, candidates, choices);
      const options = { candidates, pick, redraw: () => drawDetail() };
      end.append(
        reviewButton({
          ...options,
          reviewed: Boolean(review),
          busy: busyThread(view.id) !== "" || isLive(view),
          // Drawn again once it is asked, failed or not: the button disabled itself on click.
          start: (slots) => store.startReview(view.id, slots).finally(() => drawDetail()),
        }),
      );
      if (pick.open) parts.push(reviewPicker(options));
    }

    const line = record ? threadLine(view, record, latest, end, rereading) : null;
    if (line) parts.push(line);
    bar.append(start, end);

    return bar.textContent || line ? parts : [];
  }

  // What the thread's work is and where (docs/design.md, "Ending a thread"), and the buttons
  // that end it, added to `end`: Open pull request, Discard and Apply, or once there is a pull
  // request Apply, Discard and its link. Apply writes the changes into the working tree,
  // uncommitted; Discard, on a second click, drops them. Either frees the thread's worktree. An
  // evicted thread, whose worktree was freed for disk space, ends the same way from its branch.
  function threadLine(root, record, latest, end, rereading = false) {
    const line = el("div", "run-thread-line");
    const branch = () => el("code", "run-thread-branch", record.branch);
    if (readsOnly(root, record)) {
      if (record.state !== "open" && record.state !== "evicted") {
        line.append("Ended.");

        return line;
      }

      const discard = discardButton(
        root,
        record,
        rereading || isLive(store.byId(latest.id) ?? latest),
      );
      end.append(discard);
      line.append("It only read: no file changed.");
      if (rereading) saysRereading(line, [discard]);

      return line;
    }

    // Where it started: no commit to apply, nor for a pull request, which the server refuses.
    const noCommit = Boolean(record.tip) && record.tip === record.fork;
    if (record.state === "applied") {
      // Ended as applied before Apply refused a thread with nothing to write.
      if (noCommit) line.append("Ended: it left no commit, so nothing was applied.");
      else line.append("Applied to your working tree, from", branch());

      return line;
    }

    if (record.state === "discarded") {
      line.append("Discarded.");

      return line;
    }

    // Any in-progress pull request work holds the thread, as a run does.
    const work = record.pullRequestWork;
    const busy =
      rereading ||
      isLive(store.byId(latest.id) ?? latest) ||
      Boolean(work && work.kind !== "failed");
    const pull = record.pullRequest;

    // With nothing to write, Apply is not what to do next: Discard ends the thread. It stays
    // at hand, as in the Runs view, for a commit the engineer made in the worktree, which the
    // record does not know of and the server applies; with none, the server refuses it.
    // Once there is a pull request, the work goes on there, as in the Hub: Apply stays at hand.
    const apply = plainButton(noCommit || pull ? "button" : "button primary", "Apply");
    apply.title = noCommit
      ? "The thread left no commit: Apply writes only a commit you made in its worktree"
      : "Write the thread's changes into your working tree, uncommitted";
    apply.disabled = busy;
    // Both wait for the answer, so neither asks again, nor the other, while one is asked.
    const discard = discardButton(root, record, busy, [apply]);
    apply.addEventListener("click", () => endWith(root, "apply", [apply, discard]));
    const pullRequest = pullRequestButton(root, record, busy);
    end.append(...(pull ? [apply, discard, pullRequest] : [pullRequest, discard, apply]));
    if (rereading) saysRereading(line, [pullRequest, discard, apply]);

    // The branch alone; what the buttons do is their hover text, and where it is, its own.
    const on = branch();
    on.title = "The thread's branch, in a worktree of its own";
    line.append(on);
    if (pull && pull.state !== "open") {
      line.append(
        el("div", "muted", pull.state === "merged" ? "Merged on GitHub" : "Closed on GitHub"),
      );
    }

    const notes = [];
    if (record.state === "evicted") {
      notes.push("Its worktree was freed to keep disk space; a follow-up makes it again.");
    } else if (record.skipped?.length) {
      notes.push(`Not given to the worktree: ${record.skipped.join("; ")}`);
    }

    const onlyHere = onlyHereText(onlyHereOf(record));
    if (onlyHere) {
      notes.push(onlyHere);
      store.saidOnlyHere(record.id);
    }

    if (work && work.kind !== "failed") {
      const label = pullWorkText(work);
      if (label) notes.push(label);
    }

    if (work?.kind === "failed") notes.push(work.error);
    for (const note of notes) line.append(el("div", "muted", note));

    return line;
  }

  // While the thread's record is read again, its `line` is the one read last, and its `buttons`
  // are off: they say why on hover, in words that keep the line's height. A read that fails
  // is told by a toast and asked again (run-store.js, `thread`), so they stay off until one
  // comes back.
  function saysRereading(line, buttons) {
    line.setAttribute("aria-busy", "true");
    for (const button of buttons) {
      if (button.tagName === "BUTTON") button.title = "Reading the thread again…";
    }
  }

  // Open pull request, which pushes the thread's branch and opens a draft with `gh`; that goes
  // on after the click (`pullRequestWork`), and the store reads the thread again until it is
  // done. Once there is one, a link to it with its number and state.
  function pullRequestButton(root, record, busy) {
    const pull = record.pullRequest;
    if (pull) {
      const number = prNumberOf(pull.url);
      const href = webUrl(pull.url);
      const tag = href ? "a" : "span";
      const leads = href && pull.state === "open" ? " primary" : "";
      const link = el(
        tag,
        `button${leads} run-thread-link`,
        number ? `PR #${number}` : "Pull request",
      );
      if (href) {
        link.href = href;
        link.rel = "noopener noreferrer";
      } else {
        link.setAttribute("aria-disabled", "true");
      }

      link.title = `${pull.url} (${pull.state})`;
      link.append(el("span", `run-thread-state pr-${pull.state}`, pull.state));

      return link;
    }

    const open = plainButton("button", "Open pull request");
    const noCommit = Boolean(record.tip) && record.tip === record.fork;
    open.title = !record.base
      ? "The thread started from a detached HEAD: it has no branch to merge into"
      : noCommit
        ? "The thread left no commit: there is nothing for a pull request"
        : `Push ${record.branch} and open a draft pull request into ${record.base}`;
    open.disabled = busy || !record.base || noCommit;
    open.addEventListener("click", () => {
      open.disabled = true;
      store.openPullRequest(root.id).then((started) => {
        if (!started) open.disabled = false;
      });
    });

    return open;
  }

  // Ends thread `root` with `ending`, `buttons` off until the server answers; back on if the
  // thread did not end.
  function endWith(root, ending, buttons) {
    for (const button of buttons) button.disabled = true;
    store.endThread(root.id, ending).then((ended) => {
      for (const button of buttons) button.disabled = ended;
    });
  }

  // Discard, on a second click: ends the thread and frees its worktree. `others` are off with
  // it while the ending is asked. Armed by the thread and what it drops (`confirmOf`): the
  // thread read again between the clicks draws it armed, and a double click only asks.
  function discardButton(root, record, busy, others = []) {
    const discard = plainButton("button", "Discard");
    discard.title = "Drop the thread's changes and free its worktree";
    discard.disabled = busy;
    actOnSecondClick(discard, {
      ...confirmOf.runDiscard(root.id, { tip: record.tip, readOnly: readsOnly(root, record) }),
      arm: () => {
        discard.textContent = "Click again to discard";
      },
      disarm: () => {
        discard.textContent = "Discard";
      },
      act: () => endWith(root, "discard", [discard, ...others]),
    });

    return discard;
  }

  // Change map, beside Changes: what runs `view` to `latest` touched on the map's Architecture
  // (docs/review-assist.md, "The four kinds"). None without an analysis; disabled, with why,
  // when it has no Architecture diagram.
  function changeMapButton(view, latest) {
    const state = changeMapState();
    if (state === "none") return null;

    const button = plainButton("button run-detail-change-map", "Change map");
    if (state === "no-architecture") {
      button.disabled = true;
      button.title = "The map has no Architecture diagram";

      return button;
    }

    button.title =
      latest.id === view.id
        ? `What ${view.id} touched on the map`
        : `What ${view.id} to ${latest.id} touched on the map`;
    button.addEventListener("click", () => {
      if (holdDraft("leaving it")) return;
      detailEl.close();
      showChangeMap(view.id, latest.id);
    });

    return button;
  }

  return { actionBar };
}
