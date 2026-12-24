// The note detail: a dialog over the window that shows one note and what happened to it, from
// a card's click (docs/design.md, "Notes and their status"). It is drawn from the note and its
// run (status.js), and drawn again when either changes while it is open.

import { dialogHeader, dialogSection as section, diffView, reviewSection } from "./dialog-parts.js";
import {
  fillInlineMarkdown,
  fillMarkdown,
  labeledMarkdown,
  markdownView,
} from "./markdown-view.js";
import { attachDictation } from "./dictation.js";
import { el, isComposing, statusIcon } from "./dom.js";
import { actOnSecondClick, forgetArmed } from "./second-click.js";
import { confirmOf } from "./confirm-keys.js";
import { isMemoryId } from "./memory.js";
import { findingMemoryLink } from "./memory-tab.js";
import { fullPlace, onLines, onRepo } from "./note-place.js";
import { keptQuestion } from "./question-form.js";
import { foldRun, isAsk, isLive, isResolved, openQuestion, statusLine } from "./run.js";
import {
  agentSaid,
  changedFiles,
  fileDiffs,
  fileStats,
  noteDialogKey,
  noteHistory,
  noteStatus,
  replyText,
  runFailure,
  runStatus,
} from "./status.js";

// `dialogEl` is the `<dialog>`. `find(id)` gives `{ note, run }` for a note id, or null once the
// note is gone; `canSend(note)` whether it can be sent now. The callbacks act on the note:
// `showInCode(note)`, `send(note, { review })` (review: open the send step with it alone ticked),
// `remove(note, withWork)`, which deletes the work `workDeletedWith(note)` names too (run.js),
// `resolve(note)`, `reopen(note)`, `editNote(note, body)` (resolves to whether the new text was
// saved), `showRun()`, and `answerQuestion(runId, request, content)` for the run's
// open question (`content` null to skip). `agent()` names the agent Send sends to, the default one,
// or null when none is set. `reviewOf(runId)` gives a run's latest review (status.js),
// `reviewers()` the settings' reviewers, `startReview(runId)` starts them, and `busy(runId)` says
// why a review of run `runId` cannot start now, or "" when it can. An ask (run.js, `isAsk`) shows
// its answer instead: `makeNote(note)` makes a change note of it and resolves to null, or the
// reason it was refused, and `openRun(runId)` opens its run's dialog, where its follow-ups go.
// `remember(note)` opens the Remember dialog for the note, which `threadLive(note)` disables while
// a run of its thread is under way; `openMemory(id)` opens the memory remembered from it.
export function noteDialog(
  dialogEl,
  {
    find,
    canSend,
    agent,
    showInCode,
    send,
    remove,
    workDeletedWith,
    resolve,
    reopen,
    editNote,
    showRun,
    answerQuestion,
    reviewOf,
    reviewers,
    startReview,
    busy,
    makeNote,
    openRun,
    remember,
    threadLive,
    openMemory,
    createIssue,
  },
) {
  let shownId = null;

  // The open question's form, kept while it stays open: a redraw must not drop what the
  // engineer has chosen or typed.
  let asking = null;

  // The editor of the note's text while it is open, `{ id, form, hold(action) }`, kept across
  // redraws for the same reason.
  let editing = null;

  // What the dialog was drawn from (`noteDialogKey`): drawn again only when this changes.
  let drawn = null;

  // The note whose dialog body's scroll a redraw keeps.
  let scrolledId = null;

  // The footer drawn last, `{ key, node }`: a redraw keeps it while its key stays the same.
  let foot = null;

  // Make it a note's state for the note shown, `{ id, busy, said, failed }`: kept here, as an
  // answer streaming in draws the body again many times a second, which would enable the
  // button mid-request and drop what it said.
  let making = null;

  // In-flight Create Issue request keyed by note id, preserved across footer redraws.
  let creatingIssue = null;

  // The answer's text drawn last, `{ run, node }`: moved into each new body, so a streamed part
  // draws only what it adds (`fillMarkdown`), and a diagram is neither laid out again nor
  // turned back from its source.
  let answerView = null;

  dialogEl.addEventListener("close", () => {
    shownId = null;
    drawn = null;
    scrolledId = null;
    foot = null;
    asking = null;
    editing = null;
    making = null;
    answerView = null;

    // Opened again, its Delete note is drawn at rest.
    forgetArmed();
  });
  // Escape and the close button keep a changed text being edited, as quitting does.
  dialogEl.addEventListener("cancel", (event) => {
    if (holdDraft("closing")) event.preventDefault();
  });
  dialogEl.addEventListener("keydown", (event) => {
    // An input method's ⌘↵ picks its candidate: the text is not yet what was typed.
    if (isComposing(event)) return;
    if (event.key === "Enter" && event.metaKey) {
      event.preventDefault();
      // While the text is edited, Cmd-Enter saves it, from any control: sending would send
      // the old text.
      if (editing) editing.form.requestSubmit();
      else dialogEl.querySelector(".note-dialog-send:not(:disabled)")?.click();
    }
  });

  function open(id) {
    // A card still drawn of a note deleted since (a node's dialog lists its notes as they were)
    // opens nothing: shown, the dialog would hold the last note drawn in it, whose buttons act
    // on that note.
    if (!find(id)) return;

    shownId = id;
    drawn = null;
    draw();
    if (!dialogEl.open) dialogEl.showModal();
    dialogEl.querySelector(".note-dialog-show")?.focus();
  }

  // Draws the dialog again if what it shows changed; closes it when its note is gone.
  function draw() {
    if (shownId === null) return;

    const found = find(shownId);
    if (!found) {
      dialogEl.close();

      return;
    }

    const { note, run } = found;
    const review = run ? reviewOf(run.id) : null;
    const key = noteDialogKey(note, run, review, [
      canSend(note),
      agent(),
      reviewers(),
      run ? busy(run.id) : "",
      threadLive(note),
      workDeletedWith(note),
    ]);
    if (key === drawn) return;

    drawn = key;
    const same = shownId === scrolledId;
    scrolledId = shownId;

    // The question's form is the same node across redraws, and so is the control that had
    // the focus in it, which gets it back; a button outside it is found by its class.
    const active = document.activeElement;
    const typing = [asking?.form, editing?.form].some((form) => form?.contains(active))
      ? active
      : null;
    const focused = typing || !dialogEl.contains(active) ? null : active.className;
    const focusedText = active?.textContent;
    const scroll = dialogEl.querySelector(".note-dialog-body")?.scrollTop ?? 0;

    // The footer's buttons are kept while what they show and act on stays the same. A reply
    // that streams a line about the note changes the body on every part, many times a second,
    // and a footer drawn again with it would drop clicks and disarm the two-click Delete.
    const footKey = JSON.stringify([
      note,
      canSend(note),
      agent(),
      run?.id ?? null,
      isLive(run),
      threadLive(note),
      workDeletedWith(note),
      creatingIssue === note.id,
    ]);
    if (foot?.key === footKey && foot.node.parentNode === dialogEl) {
      dialogEl.firstElementChild.replaceWith(header(note, run));
      dialogEl.querySelector(".note-dialog-body").replaceWith(body(note, run));
    } else {
      foot = { key: footKey, node: footer(note, run) };
      dialogEl.replaceChildren(header(note, run), body(note, run), foot.node);
    }

    typing?.focus();
    if (focused) {
      // A class several buttons share (`button`) names none of them: the one with the same
      // text, else the only one, else the dialog itself, never a button that acts otherwise.
      const sharing = [...dialogEl.getElementsByClassName(focused)];
      const match =
        sharing.find((node) => node.textContent === focusedText) ??
        (sharing.length === 1 ? sharing[0] : dialogEl);
      match.focus();
    }

    // The same note drawn again keeps its place; another note starts at its top.
    if (same) dialogEl.querySelector(".note-dialog-body").scrollTop = scroll;
  }

  function header(note, run) {
    const status = noteStatus(note, run);
    const shows = note.target === "folder" ? "Show in files" : "Show in code";
    const show = el("button", "button note-dialog-show", shows);
    show.type = "button";
    show.addEventListener("click", () => {
      if (holdDraft("leaving it")) return;
      dialogEl.close();
      showInCode(note);
    });

    return dialogHeader({
      title: status.label,
      titleId: "note-dialog-title",
      titleClass: status.tone,
      where: where(note),
      lead: [statusIcon(status.kind)],
      // The files on the left are the whole repository already.
      actions: onRepo(note) ? [] : [show],
      onClose: () => {
        if (!holdDraft("closing")) dialogEl.close();
      },
    });
  }

  function body(note, run) {
    const main = el("div", "note-dialog-body");

    // The agent's question comes first: it is why a note needs the engineer (board 9).
    asking = keptQuestion(asking, run, answerQuestion);
    if (asking) main.append(asking.form);
    main.append(noteSection(note));

    const lost = note.anchor === "lost";
    if (onLines(note)) {
      const label = lost ? "Its lines when written; they are no longer in the file" : "Its lines";
      main.append(section(label, snippetView(note)));
    } else if (lost) {
      const gone = `This ${note.target} is no longer in the repository`;
      main.append(section(gone, el("div", "note-dialog-note", note.path)));
    }

    if (run && isAsk(note)) {
      main.append(answerPart(note, run));
    } else if (run) {
      main.append(section(`What ${run.agent} said about ${note.id}`, said(note, run)));

      // What the run did to the note's file, whole: the card only says the note's status.
      // A folder note lists the files instead (status.js, `changedFiles`).
      const diffs = fileDiffs(note, run);
      if (diffs.length) {
        const stats = fileStats(note, run);
        const view =
          note.target === "folder" ? changedFilesView(changedFiles(note, run)) : diffsView(diffs);
        const changed = section(`What changed in ${fullPlace(note)}`, view);
        changed.firstChild.append(
          el("span", "note-dialog-stats", `+${stats.added} -${stats.removed}`),
        );
        main.append(changed);
      }

      main.append(section(`History · ${run.id} · ${run.agent}`, history(note, run)));
      main.append(reviewPart(note, run));
    }

    return main;
  }

  // An ask's answer, whole: the agent's reply, under the notice that its edits were undone
  // when it made any (docs/review-assist-plan.md, "Corrections to the design", 3). With Make
  // it a note, and the run, where the follow-ups go.
  function answerPart(note, run) {
    const answer = el("div", "note-dialog-answer");
    const title = isLive(run) ? `${run.agent} is answering` : `${run.agent}'s answer`;
    const part = section(title, answer);
    const label = part.firstChild;
    const open = el("button", "button note-dialog-run", `Open ${run.id}`);
    open.type = "button";
    open.title = "Its steps, and a follow-up question";
    open.addEventListener("click", () => {
      if (holdDraft("leaving it")) return;
      dialogEl.close();
      openRun(run.id);
    });
    const make = el("button", "button note-dialog-make", "Make it a note");
    make.type = "button";
    make.title = "A note asking for a change, on what this asks about, with your text";
    const made = el("span", "note-dialog-why");
    const mine = making?.id === note.id ? making : null;
    make.disabled = Boolean(mine?.busy);
    if (mine?.said) {
      made.textContent = mine.said;
      made.classList.toggle("failed", mine.failed);
    }

    make.addEventListener("click", async () => {
      if (making?.id === note.id && making.busy) return;

      const state = { id: note.id, busy: true, said: "", failed: false };
      making = state;
      drawn = null;
      draw();
      const failure = await makeNote(note);
      state.busy = false;
      state.said = failure ?? "Made a note: it is in the tray, to send when you choose.";
      state.failed = failure !== null;
      // Another note shown since, or the dialog closed, has nothing to say it in.
      if (making !== state) return;

      drawn = null;
      draw();
    });
    const actions = el("span", "note-dialog-actions");
    actions.append(open, make);
    label.append(actions);
    if (run.memoryNotice) answer.append(el("div", "run-notice", run.memoryNotice));
    if (run.problem) answer.append(el("div", "run-notice", run.problem));
    const text = replyText(run);
    if (text) {
      if (answerView?.run !== run.id) answerView = { run: run.id, node: el("div", "run-message") };
      fillMarkdown(answerView.node, text);
      answer.append(answerView.node);
    } else {
      const words = {
        starting: `${run.agent} is starting.`,
        working: `${run.agent} is reading. The answer shows here as it writes it.`,
        needs: `${run.agent} is waiting for you in the run.`,
        stopped: "Nothing: the run was stopped before the agent answered.",
        failed: runFailure(run) ?? "The run failed.",
      }[runStatus(note, run).kind];
      answer.append(el("div", "note-dialog-said muted", words ?? "No answer."));
    }

    answer.append(made);

    return part;
  }

  // The note's text, with Edit; or, while it is edited, the editor.
  function noteSection(note) {
    const label = isAsk(note) ? "Your question" : "Your note";
    if (editing?.id === note.id) return section(label, editing.form);

    const bodyEl = el("div", "work-prose-card hub-prose note-dialog-note");
    fillMarkdown(bodyEl, note.body);
    const part = section(label, bodyEl);
    const button = el("button", "button note-dialog-edit", "Edit");
    button.type = "button";
    button.addEventListener("click", () => startEditing(note));

    // The team memory remembered from it (src/notes.rs).
    if (isMemoryId(note.memory)) {
      const chip = el("button", "button remembered-chip", "Remembered");
      chip.type = "button";
      chip.title = "Open the team memory saved from this note";
      chip.addEventListener("click", () => openMemory(note.memory));
      part.firstChild.append(chip);
    }

    part.firstChild.append(button);

    return part;
  }

  function startEditing(note) {
    const form = el("form", "note-edit");
    const input = el("textarea", "field note-edit-input");
    input.value = note.body;
    input.rows = 3;
    input.setAttribute("aria-label", `The text of ${note.id}`);
    const cancel = el("button", "button", "Cancel");
    cancel.type = "button";
    const save = el("button", "button primary");
    save.type = "submit";
    save.append("Save", el("kbd", "", "⌘↵"));
    const why = el("span", "note-dialog-why");
    const dictation = attachDictation(input);
    const actions = el("div", "note-edit-actions");
    actions.append(why, dictation.button, cancel, save);
    form.append(input, actions);
    const stop = () => {
      editing = null;
      drawn = null;
      draw();

      // Back to Edit: the focus kept by class could otherwise land on Send.
      dialogEl.querySelector(".note-dialog-edit")?.focus();
    };
    cancel.addEventListener("click", stop);
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      const text = input.value.trim();
      if (!text || save.disabled) return;

      // What is saved is what the box shows, a dictation's words so far included: it takes no
      // more typing, or dictation, until the reply.
      const typed = input.value;
      dictation.cancel();
      input.value = typed;
      save.disabled = true;
      input.readOnly = true;
      if (await editNote(note, text)) {
        if (editing?.form === form) stop();
      } else if (editing?.form === form) {
        save.disabled = false;
        input.readOnly = false;
      }
    });
    input.addEventListener("keydown", (event) => {
      // An input method's Escape cancels its candidate, nothing of the edit's.
      if (isComposing(event)) return;
      // Kept from the dialog: Cmd-Enter there sends the note, and Esc closes it. Esc leaves an
      // unchanged edit; a changed one is kept, and says to save or cancel it.
      if (event.key === "Enter" && event.metaKey) {
        event.preventDefault();
        event.stopPropagation();
        form.requestSubmit();
      } else if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        if (!hold("leaving it")) stop();
      }
    });
    // A changed text is a draft: `holdDraft` keeps it from being lost.
    const hold = (action) => {
      const text = input.value.trim();
      if (!text || text === note.body) return false;

      why.textContent = `Save or cancel this edit before ${action}.`;
      why.classList.add("failed");
      input.focus();

      return true;
    };
    editing = { id: note.id, form, hold };
    drawn = null;
    draw();
    input.focus();
  }

  // When the note's text is being edited and changed, says so in the editor, focuses it, and
  // returns true: what would end the page (`action`, "quitting") waits for the engineer.
  function holdDraft(action) {
    return editing?.hold(action) ?? false;
  }

  function said(note, run) {
    const line = agentSaid(run, note.id);
    if (line !== null) return fillInlineMarkdown(el("div", "note-dialog-said"), line);

    const words = {
      starting: `${run.agent} is starting.`,
      working: `${run.agent} is working on it. Its line comes when the run ends.`,
      needs: openQuestion(foldRun(run.entries).items)
        ? `${run.agent} is waiting for your answer above.`
        : `${run.agent} is waiting for you in the run.`,
      silent: `Nothing: the run ended without a line for ${note.id}.`,
      stopped: "Nothing: the run was stopped before the agent wrote its summary.",
      failed: run.problem ?? runFailure(run) ?? "The run failed.",
    }[runStatus(note, run).kind];
    const text = el("div", "note-dialog-said muted", words ?? "");
    // A permission request with no allow option waits in the run, not here.
    if (run.status === "waiting" && !openQuestion(foldRun(run.entries).items)) {
      const go = el("button", "button note-dialog-run", "Open the run");
      go.type = "button";
      go.addEventListener("click", () => {
        if (holdDraft("leaving it")) return;
        dialogEl.close();
        showRun();
      });
      text.append(" ", go);
    }

    return text;
  }

  // The review of the note's run: the Review button, and every finding about this note with
  // its verdict, in full (docs/design.md, "Reviews").
  function reviewPart(note, run) {
    const review = reviewOf(run.id);
    const names = reviewers();
    const mine = review ? review.findings.filter((finding) => finding.note === note.id) : [];
    const title = review
      ? `Review of ${run.id} · ${mine.length} about ${note.id}`
      : `Review of ${run.id}`;
    const part = reviewSection(title, {
      reviewed: Boolean(review),
      names,
      busy: busy(run.id) !== "",
      start: () => startReview(run.id),
      hintClass: "note-dialog-said muted",
    });
    if (!review) return part;

    if (mine.length === 0) {
      part.append(
        el(
          "div",
          "note-dialog-said muted",
          `No finding about ${note.id}; ${review.findings.length} about the run.`,
        ),
      );

      return part;
    }

    for (const finding of mine) {
      const item = el("div", "review-finding");
      const head = el("div", "review-finding-head");
      head.append(
        el("span", "note-id", finding.id),
        el(
          "span",
          `review-verdict ${finding.verdict.word.replace(" ", "-")}`,
          finding.verdict.word,
        ),
      );
      if (finding.path)
        head.append(
          el(
            "span",
            "note-dialog-where",
            finding.line ? `${finding.path}:${finding.line}` : finding.path,
          ),
        );
      item.append(head, markdownView(finding.text));
      if (finding.fix) item.append(labeledMarkdown("Proposed fix", finding.fix, "md-soft"));
      if (finding.verdict.text)
        item.append(
          fillInlineMarkdown(el("div", "note-dialog-said"), `Judged: ${finding.verdict.text}`),
        );
      // The id alone: the run dialog and the changes view read the summary.
      if (finding.memory) item.append(findingMemoryLink(finding.memory, null, openMemory));
      part.append(item);
    }

    return part;
  }

  function footer(note, run) {
    const foot = el("footer", "note-dialog-footer");
    const remove = deleteButton(note);
    const keep = rememberButton(note);
    // An ask is never sent: it was asked once, and goes on as follow-ups of its run. Resolving
    // ends its thread, which the server refuses while it runs.
    if (isAsk(note)) {
      const resolve = resolveButton(note);
      const answering = isLive(run) && !isResolved(note);
      resolve.disabled = answering;
      const why = answering ? "Wait for the answer, or stop the run." : keep.why;
      foot.append(
        remove,
        el("span", "spacer"),
        el("span", "note-dialog-why", why),
        keep.button,
        resolve,
      );

      return foot;
    }

    const sendable = canSend(note);

    // The default agent, which Send uses, whichever agent ran the note before.
    const to = agent();
    const button = el("button", "button primary note-dialog-send");
    button.type = "button";
    button.disabled = !sendable;
    const again = run && !isLive(run) ? "Send again" : "Send";
    button.append(to ? `${again} to ${to}` : again, el("kbd", "", "⌘↵"));
    button.title =
      "Sends this note alone to the default agent. Shift-click shows the prompt first.";
    button.addEventListener("click", (event) => {
      // Sent now, a changed text being edited would go as it was before.
      if (holdDraft("sending it")) return;
      dialogEl.close();
      send(note, { review: event.shiftKey });
    });

    // A disabled button says why beside it, not only in a tooltip.
    const why = sendable
      ? keep.why
      : isResolved(note)
        ? "Reopen it to send it again."
        : "Wait for the run under way, or stop it.";
    const issueBtn = createIssue ? createIssueButton(note) : null;
    foot.append(
      remove,
      el("span", "spacer"),
      el("span", "note-dialog-why", why),
      ...(issueBtn ? [issueBtn] : []),
      keep.button,
      resolveButton(note),
      button,
    );

    return foot;
  }

  function createIssueButton(note) {
    const busyNow = creatingIssue === note.id;
    const button = el("button", "button note-dialog-issue", busyNow ? "Creating…" : "Create Issue");
    button.type = "button";
    button.disabled = busyNow;
    button.title = "Have an agent write a GitHub issue from this note";
    button.addEventListener("click", async () => {
      if (creatingIssue === note.id) return;
      if (holdDraft("making an issue of it")) return;

      creatingIssue = note.id;
      button.disabled = true;
      button.textContent = "Creating…";
      try {
        const created = await createIssue(note);
        if (created && dialogEl.open && shownId === note.id) dialogEl.close();
      } finally {
        if (creatingIssue === note.id) creatingIssue = null;
        if (button.isConnected) {
          button.disabled = false;
          button.textContent = "Create Issue";
        }
        if (dialogEl.open && shownId === note.id) draw();
      }
    });

    return button;
  }

  // Remember drafts a team memory from the note, in its thread; not while a run of the thread
  // is under way, whose agent the draft would go to (docs/review-assist-plan.md, step 9.4).
  // `why` says so beside the buttons.
  function rememberButton(note) {
    const button = el("button", "button note-dialog-remember", "Remember");
    button.type = "button";
    const live = threadLive(note);
    button.disabled = live;
    button.title = live
      ? "Wait for the run"
      : "Draft a team memory from this note, to edit and save";
    button.addEventListener("click", () => {
      if (holdDraft("leaving it")) return;
      dialogEl.close();
      remember(note);
    });

    return { button, why: live ? "Wait for the run." : "" };
  }

  // Resolve ends the note's loop, kept with the run it was sent in; Reopen undoes it.
  function resolveButton(note) {
    const done = isResolved(note);
    const button = el("button", "button note-dialog-resolve", done ? "Reopen" : "Resolve");
    button.type = "button";
    button.title = done ? "Back to where it was before you resolved it." : "Mark the note done.";
    button.addEventListener("click", () => (done ? reopen(note) : resolve(note)));

    return button;
  }

  // A note is the engineer's writing, so deleting takes two clicks, as on the card.
  function deleteButton(note) {
    const button = el("button", "button note-dialog-delete");
    button.type = "button";

    const work = workDeletedWith(note);
    const name = work ? `Delete note and ${work}` : "Delete note";
    button.textContent = name;
    actOnSecondClick(button, {
      ...confirmOf.noteDelete("dialog", note.id, work),
      arm: () => {
        button.textContent = work
          ? `Click again to delete the note and ${work}`
          : "Click again to delete";
      },
      disarm: () => {
        button.textContent = name;
      },
      act: () => {
        dialogEl.close();
        remove(note, Boolean(work));
      },
    });

    return button;
  }

  function canResolve() {
    if (!dialogEl.open || !shownId) return false;

    const found = find(shownId);
    const note = found?.note ?? found;
    const run = found?.run ?? null;
    if (!note || isResolved(note)) return false;
    if (isAsk(note) && isLive(run)) return false;

    return true;
  }

  function resolveOpen() {
    if (!canResolve()) return false;
    if (holdDraft("resolving it")) return false;

    const found = find(shownId);
    const note = found?.note ?? found;
    resolve(note);

    return true;
  }

  return { open, draw, holdDraft, canResolve, resolveOpen, isOpen: () => dialogEl.open };
}

// The files changed under a folder, one line each with its own lines added and removed.
function changedFilesView(files) {
  const list = el("ol", "note-dialog-history");
  for (const file of files) {
    const item = el("li", "tool");
    item.append(
      el("span", "target", file.path),
      el("span", "state", `+${file.added} -${file.removed}`),
    );
    list.append(item);
  }
  return list;
}

// Diffs, one block each.
function diffsView(diffs) {
  const view = el("div", "note-dialog-diffs");
  for (const diff of diffs) view.append(diffView(diff));
  return view;
}

// The note's lines as they were when it was written, numbered from where they are now.
function snippetView(note) {
  const view = el("pre", "note-dialog-snippet");
  note.snippet.split("\n").forEach((text, index) => {
    const row = el("span", "row");
    row.append(
      el("span", "number", String(note.lines.start + index)),
      el("span", "text", text || " "),
    );
    view.append(row);
  });
  return view;
}

function where(note) {
  return `${note.id} · ${fullPlace(note)}`;
}

function history(note, run) {
  const list = el("ol", "note-dialog-history");
  const others = run.notes.filter((id) => id !== note.id);
  const sentWith = others.length ? ` with ${others.join(", ")}` : " alone";
  list.append(el("li", "", `Sent to ${run.agent}${sentWith}`));
  for (const step of noteHistory(note, run)) {
    const item = el("li", step.kind === "tool" ? "tool" : "step");
    if (step.kind === "tool") {
      item.append(el("span", "verb", step.verb), el("span", "target", step.target));
      if (step.state) item.append(el("span", "state", step.state));
    } else {
      item.append(
        el("span", "verb", step.status === "completed" ? "done" : "plan"),
        el("span", "target", step.text),
      );
    }
    list.append(item);
  }

  if (!isLive(run)) list.append(el("li", "end", `Run ended: ${statusLine(run).text}`));

  return list;
}
