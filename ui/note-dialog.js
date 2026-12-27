// The note detail: a dialog over the window that shows one note and what happened to it, from
// a card's click (docs/design.md, "Notes and their status"). It is drawn from the note and its
// run (status.js), and drawn again when either changes while it is open.

import { dialogHeader, dialogSection } from "./dialog-parts.js";
import { el, isComposing, plainButton, seenCode, statusIcon } from "./dom.js";
import { fillMarkdown } from "./markdown-view.js";
import { isMemoryId } from "./memory.js";
import { noteAnswer } from "./note-dialog-answer.js";
import { noteFooter } from "./note-dialog-footer.js";
import { runSections } from "./note-dialog-run.js";
import { noteEditor } from "./note-editor.js";
import { fullPlace, onLines, onRepo } from "./note-place.js";
import { keptQuestion } from "./question-form.js";
import { isAsk, isLive, isResolved } from "./run.js";
import { forgetArmed } from "./second-click.js";
import { noteDialogKey, noteStatus } from "./status.js";

// `dialogEl` is the `<dialog>`. `find(id)` gives `{ note, run }` for a note id, or null once the
// note is gone; `canSend(note)` whether it can be sent now. The callbacks act on the note:
// `showInCode(note)`, `send(note, { review })` (review: open the send step with it alone ticked),
// `remove(note, withWork)`, which deletes the work `workDeletedWith(note)` names too (run.js),
// `resolve(note)`, `reopen(note)`, `editNote(note, body)` (resolves to whether the new text was
// saved), `showRun()`, and `answerQuestion(runId, request, content)` for the run's
// open question (`content` null to skip). `agent()` names the agent Send sends to, the default one,
// or null when none is set. `reviewOf(runId)` gives a run's latest review (run-review.js),
// `reviewers()` the settings' reviewers, `startReview(runId)` starts them, and `busy(runId)` says
// why a review of run `runId` cannot start now, or "" when it can. An ask (run.js, `isAsk`) shows
// its answer instead: `makeNote(note)` makes a change note of it and resolves to null, or the
// reason it was refused, and `openRun(runId)` opens its run's dialog, where its follow-ups go.
// `remember(note)` opens the Remember dialog for the note, which `threadLive(note)` disables while
// a run of its thread is under way; `openMemory(id)` opens the memory remembered from it.
// `createIssue(note)` has an agent write an issue from it, and resolves to whether it did.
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

  // What the dialog was drawn from (`noteDialogKey`): drawn again only when this changes.
  let drawn = null;

  // The open question's form, kept while it stays open: a redraw must not drop what the
  // engineer has chosen or typed.
  let asking = null;

  // The editor of the note's text while it is open (note-editor.js), kept across redraws for
  // the same reason.
  let editing = null;

  const answer = noteAnswer({ makeNote, openRun, leave, redraw });
  const footer = noteFooter({
    canSend,
    agent,
    send,
    remove,
    workDeletedWith,
    resolve,
    reopen,
    remember,
    threadLive,
    createIssue,
    leave,
    holdDraft,
    isShown: (id) => dialogEl.open && shownId === id,
    close: () => dialogEl.close(),
    redraw,
  });

  dialogEl.addEventListener("close", () => {
    shownId = null;
    drawn = null;
    asking = null;
    editing = null;
    answer.reset();
    footer.reset();

    // Opened again, its Delete note is drawn at rest.
    forgetArmed();
  });
  // Escape and the close button keep a changed text being edited, as quitting does.
  dialogEl.addEventListener("cancel", (event) => {
    if (holdDraft("closing")) event.preventDefault();
  });
  dialogEl.addEventListener("keydown", (event) => {
    // An input method's ⌘↵ picks its candidate: the text is not yet what was typed.
    if (isComposing(event) || event.key !== "Enter" || !event.metaKey) return;

    event.preventDefault();
    // While the text is edited, Cmd-Enter saves it, from any control: sending would send
    // the old text.
    if (editing) editing.form.requestSubmit();
    else dialogEl.querySelector(".note-dialog-send:not(:disabled)")?.click();
  });

  function open(id) {
    // A card still drawn of a note deleted since (a node's dialog lists its notes as they were)
    // opens nothing: shown, the dialog would hold the last note drawn in it, whose buttons act
    // on that note.
    if (!find(id)) return;

    const isSame = shownId === id;
    shownId = id;
    drawn = null;
    draw({ keepScroll: isSame });
    if (!dialogEl.open) dialogEl.showModal();
    dialogEl.querySelector(".note-dialog-show")?.focus();
  }

  function redraw() {
    drawn = null;
    draw();
  }

  // Closes the dialog and goes on with `go()`, unless a changed text keeps it open (`holdDraft`).
  function leave(action, go) {
    if (holdDraft(action)) return;

    dialogEl.close();
    go();
  }

  // Draws the dialog again if what it shows changed; closes it when its note is gone. The same
  // note drawn again keeps its place; another note starts at its top (`keepScroll` false).
  function draw({ keepScroll = true } = {}) {
    if (shownId === null) return;

    const found = find(shownId);
    if (!found) {
      dialogEl.close();

      return;
    }

    const { note, run } = found;
    const key = noteDialogKey(note, run, run ? reviewOf(run.id) : null, [
      canSend(note),
      agent(),
      reviewers(),
      run ? busy(run.id) : "",
      threadLive(note),
      workDeletedWith(note),
    ]);
    if (key === drawn) return;

    drawn = key;
    const scroll = dialogEl.querySelector(".note-dialog-body")?.scrollTop ?? 0;
    keepingFocus(() => {
      const foot = footer.view(note, run);
      if (foot.parentNode === dialogEl) {
        dialogEl.firstElementChild.replaceWith(header(note, run));
        dialogEl.querySelector(".note-dialog-body").replaceWith(body(note, run));
      } else {
        dialogEl.replaceChildren(header(note, run), body(note, run), foot);
      }
    });
    if (keepScroll) dialogEl.querySelector(".note-dialog-body").scrollTop = scroll;
  }

  // Runs `rebuild` with the focus kept in the dialog. The question's form and the editor are the
  // same nodes across redraws, and so is the control in them that had the focus; a button
  // outside them is found by its class.
  function keepingFocus(rebuild) {
    const active = document.activeElement;
    const typing = [asking?.form, editing?.form].some((form) => form?.contains(active));
    const focused = !typing && dialogEl.contains(active) ? active.className : "";
    const text = active?.textContent;
    rebuild();
    if (typing) active.focus();
    if (!focused) return;

    // A class several buttons share (`button`) names none of them: the one with the same
    // text, else the only one, else the dialog itself, never a button that acts otherwise.
    const sharing = [...dialogEl.getElementsByClassName(focused)];
    const match =
      sharing.find((node) => node.textContent === text) ??
      (sharing.length === 1 ? sharing[0] : dialogEl);
    match.focus();
  }

  function header(note, run) {
    const status = noteStatus(note, run);
    const shows = note.target === "folder" ? "Show in files" : "Show in code";
    const show = plainButton("button note-dialog-show", shows);
    show.addEventListener("click", () => leave("leaving it", () => showInCode(note)));

    return dialogHeader({
      title: status.label,
      titleId: "note-dialog-title",
      titleClass: status.tone,
      where: `${note.id} · ${fullPlace(note)}`,
      lead: [statusIcon(status.kind)],
      // The files on the left are the whole repository already.
      actions: onRepo(note) ? [] : [show],
      onClose: () => leave("closing", () => {}),
    });
  }

  function body(note, run) {
    const main = el("div", "note-dialog-body");

    // The agent's question comes first: it is why a note needs the engineer (board 9).
    asking = keptQuestion(asking, run, answerQuestion);
    if (asking) main.append(asking.form);
    main.append(noteSection(note));

    const isLost = note.anchor === "lost";
    if (onLines(note)) {
      const label = isLost ? "Its lines when written; they are no longer in the file" : "Its lines";
      main.append(dialogSection(label, snippetView(note)));
    } else if (isLost) {
      const gone = `This ${note.target} is no longer in the repository`;
      main.append(dialogSection(gone, el("div", "note-dialog-note", note.path)));
    }

    if (run && isAsk(note)) {
      main.append(answer.view(note, run));
    } else if (run) {
      const review = {
        of: reviewOf(run.id),
        names: reviewers(),
        isBusy: busy(run.id) !== "",
        start: () => startReview(run.id),
      };
      const openIt = () => leave("leaving it", showRun);
      main.append(...runSections(note, run, { openRun: openIt, review, openMemory }));
    }

    return main;
  }

  // The note's text, with Edit; or, while it is edited, the editor.
  function noteSection(note) {
    const label = isAsk(note) ? "Your question" : "Your note";
    if (editing?.id === note.id) return dialogSection(label, editing.form);

    const text = el("div", "work-prose-card hub-prose note-dialog-note");
    fillMarkdown(text, note.body);
    const part = dialogSection(label, text);

    // The team memory remembered from it (src/notes.rs).
    if (isMemoryId(note.memory)) {
      const chip = plainButton("button remembered-chip", "Remembered");
      chip.title = "Open the team memory saved from this note";
      chip.addEventListener("click", () => openMemory(note.memory));
      part.firstChild.append(chip);
    }

    const edit = plainButton("button note-dialog-edit", "Edit");
    edit.addEventListener("click", () => startEditing(note));
    part.firstChild.append(edit);

    return part;
  }

  function startEditing(note) {
    editing = noteEditor(note, {
      editNote,
      isOpen: (form) => editing?.form === form,
      onStop: () => {
        editing = null;
        redraw();

        // Back to Edit: the focus kept by class could otherwise land on Send.
        dialogEl.querySelector(".note-dialog-edit")?.focus();
      },
    });
    redraw();
    editing.focus();
  }

  // When the note's text is being edited and changed, says so in the editor, focuses it, and
  // returns true: what would end the page (`action`, "quitting") waits for the engineer.
  function holdDraft(action) {
    return editing?.hold(action) ?? false;
  }

  // The note shown, when it can be resolved now, else null. An ask cannot while its run is
  // under way.
  function resolvable() {
    const found = dialogEl.open && shownId !== null ? find(shownId) : null;
    if (!found || isResolved(found.note)) return null;

    return isAsk(found.note) && isLive(found.run) ? null : found.note;
  }

  function resolveOpen() {
    const note = resolvable();
    if (!note || holdDraft("resolving it")) return false;

    resolve(note);

    return true;
  }

  return {
    open,
    draw: () => draw(),
    holdDraft,
    canResolve: () => resolvable() !== null,
    resolveOpen,
    isOpen: () => dialogEl.open,
  };
}

// The note's lines as they were when it was written, numbered from where they are now.
function snippetView(note) {
  const view = el("pre", "note-dialog-snippet");
  note.snippet.split("\n").forEach((text, index) => {
    const row = el("span", "row");
    row.append(
      el("span", "number", String(note.lines.start + index)),
      seenCode("span", "text", text || " "),
    );
    view.append(row);
  });

  return view;
}
