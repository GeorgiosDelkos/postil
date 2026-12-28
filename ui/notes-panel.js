// The notes in the Work view: the list of all of them (notes-panel-list.js) and the page of one,
// with its text to edit (notes-panel-edit.js), what its run did (notes-panel-run.js), and
// sending, resolving and remembering it.

import { confirmPill, hero, holdButton, iconButton, pill, toneOf } from "./cockpit-parts.js";
import { confirmOf } from "./confirm-keys.js";
import { el, errorText, seenCode } from "./dom.js";
import { fillMarkdown } from "./markdown-view.js";
import { isMemoryId } from "./memory.js";
import { fullPlace } from "./note-place.js";
import { noteEdit } from "./notes-panel-edit.js";
import { notesList } from "./notes-panel-list.js";
import { runSection, runShownFor } from "./notes-panel-run.js";
import { noteDetailDigest } from "./reviews-overview.js";
import { isAsk, isLive, isResolved, sentIn } from "./run.js";

// `runs` is the run panel (run-panel.js) and `tray` the notes tray, for a note's card and its
// run (notes-tray.js). The others are the Work view's (runs-view.js).
export function notesPanel({
  state,
  runs,
  tray,
  openNoteInCode,
  openFileAtLine,
  selectRunNode,
  selectNote,
  showChanges,
  openMemory,
  editNote,
  resolveNote,
  reopenNote,
  deleteNote,
  workDeletedWith,
  rememberNote,
  makeNoteFromAsk,
  sendNoteAlone,
  openSendInWorkspace,
  onError,
  onRedraw,
}) {
  const edit = noteEdit({ state, editNote, selectNote, onError, onRedraw });

  // What the page showed of a run last (`runShown`).
  let lastShown = null;

  // Draws the answer of the page shown as it grows, or null (`runSection`).
  let streamReply = null;

  // `runShownFor`, read again only once the note or its run changed.
  function runShown(note, run) {
    if (!run) return null;

    const { entries, status } = run;
    const last = lastShown;
    if (last?.note !== note || last.entries !== entries || last.status !== status) {
      lastShown = { note, entries, status, shown: runShownFor(note, run) };
    }

    return lastShown.shown;
  }

  // ---- The list -----------------------------------------------------------------------------

  function cardsNow() {
    const live = runs.liveRuns();

    return state.notes.map((note) => tray.cardOf(note, live));
  }

  function listSignature() {
    return JSON.stringify(["open-notes", runs.full(), state.projectOpen, state.notes, cardsNow()]);
  }

  function buildList() {
    const cards = new Map(cardsNow().map((card) => [card.id, card]));

    return notesList(state.notes, cards, {
      canSend: state.projectOpen && !runs.full(),
      openSend: openSendInWorkspace,
      selectNote,
      sendAlone,
    });
  }

  function sendAlone(note, options) {
    unlessEdited("sending it", () => void sendNoteAlone(note, options));
  }

  // Goes on with `go()`, unless an edit holds back `action`.
  function unlessEdited(action, go) {
    if (!edit.holds(action)) go();
  }

  // ---- The page of a note -------------------------------------------------------------------

  // What the page of `note` is drawn from: `sig` as text, to tell whether it changed, and the
  // rest for `buildNote`.
  function noteSignature(note) {
    edit.dropOfGoneNote();
    const card = tray.cardOf(note, runs.liveRuns());
    const run = tray.runFor(note);
    const isEditing = edit.isOf(note);
    const shown = isEditing ? null : runShown(note, run);
    const rootId = sentIn(note);
    const threadBusy = !isMemoryId(note.memory) && Boolean(rootId && runs.threadLive(rootId));
    const sig = noteDetailDigest({
      note,
      card,
      run,
      // Not the reply itself, which `updateStream` draws as it grows.
      shown: shown && { ...shown, reply: shown.reply !== "" },
      isEditing,
      saving: isEditing && edit.isSaving(),
      threadBusy,
    });

    return { sig, card, run, shown, isEditing, threadBusy };
  }

  function updateStream(note) {
    const shown = edit.isOf(note) ? null : runShown(note, tray.runFor(note));
    if (shown) streamReply?.(shown.reply);
  }

  function buildNote(note, { card, run, shown, isEditing, threadBusy }) {
    const head = hero({
      tone: toneOf(card.status.tone),
      icon: isAsk(note) ? "ask" : "note",
      agent: run?.agent,
      title: card.status.label,
      sub: [note.id, fullPlace(note)],
      busy: isLive(run),
    });
    const openInCode = iconButton(
      "code",
      "Open in Code",
      () => unlessEdited("opening in Code", () => openNoteInCode(note)),
      { key: `note-code:${note.id}` },
    );

    streamReply = null;
    const sections = [...placeSections(note), textSection(note, isEditing)];
    if (run) {
      const { section, stream } = runSection(note, run, shown ?? runShown(note, run), {
        statusKind: card.status.kind,
        selectRunNode,
        showChanges,
        openFileAtLine,
      });
      sections.push(section);
      streamReply = stream;
    }

    return {
      head,
      tools: isEditing ? [openInCode] : [openInCode, ...noteTools(note, threadBusy)],
      acts: noteActs(note, card, run),
      more: isAsk(note) && !isEditing ? [makeNotePill(note)] : [],
      sections,
      links: false,
    };
  }

  // The page's main buttons: Resolve or Reopen, and Send.
  function noteActs(note, card, run) {
    const acts = [isResolved(note) ? reopenPill(note) : resolvePill(note, card, run)];
    if (card.sendable) {
      const send = pill("Send", (event) => sendAlone(note, { review: event.shiftKey }), {
        key: `note-send:${note.id}`,
        main: true,
        tone: "run",
        icon: "arrowUp",
      });
      send.title = "Send this note alone. Shift-click shows the prompt first.";
      acts.push(send);
    }

    acts.at(-1).classList.add("dock-main");

    return acts;
  }

  function reopenPill(note) {
    return pill("Reopen", () => unlessEdited("reopening it", () => void reopenNote(note)), {
      key: `note-reopen:${note.id}`,
    });
  }

  function resolvePill(note, card, run) {
    const isAnswering = isAsk(note) && isLive(run);
    const resolve = pill(
      "Resolve",
      () => unlessEdited("resolving it", () => void resolveNote(note)),
      {
        key: `note-resolve:${note.id}`,
        disabled: isAnswering,
        main: !card.sendable,
        icon: "check",
      },
    );
    if (isAnswering) resolve.title = "Wait for the answer to finish";

    return resolve;
  }

  // The icons of a note not being edited: Edit, its memory and Delete.
  function noteTools(note, threadBusy) {
    const isKept = isMemoryId(note.memory);
    const memoryWords = isKept ? "View Memory" : "Remember";

    return [
      iconButton("note", "Edit", () => edit.start(note), { key: `note-edit-open:${note.id}` }),
      iconButton(
        "database",
        threadBusy ? "Wait for the run" : memoryWords,
        () => (isKept ? openMemory(note.memory) : rememberNote(note)),
        { key: `note-memory:${note.id}`, disabled: threadBusy },
      ),
      deleteButton(note),
    ];
  }

  function deleteButton(note) {
    const work = workDeletedWith(note);
    const act = () => void deleteNote(note, Boolean(work));
    const options = {
      key: `note-delete:${note.id}`,
      ...confirmOf.noteDelete("work", note.id, work),
    };

    // An icon says nothing of the work that goes too: then it is a button of words.
    return work
      ? confirmPill(`Delete with ${work}`, act, options)
      : holdButton("trash", "Delete", act, options);
  }

  // The asks a change note is being made from, by id, each with the button drawn last for it: a
  // redraw meanwhile must not offer it again.
  const making = new Map();

  function makeNotePill(note) {
    const button = pill("Make a change note", async () => {
      making.set(note.id, button);
      button.disabled = true;
      try {
        const problem = await makeNoteFromAsk(note);
        if (problem) onError(problem);
      } catch (error) {
        onError(errorText(error));
      } finally {
        making.get(note.id).disabled = false;
        making.delete(note.id);
      }
    });
    if (making.has(note.id)) {
      making.set(note.id, button);
      button.disabled = true;
    }

    return button;
  }

  // Where the note is: that its lines are gone, when they are, and the lines as they were.
  function placeSections(note) {
    const sections = [];
    if (note.anchor === "lost") {
      const lost =
        "This note's original lines moved or changed since it was written. You can still send it or jump to its file.";
      sections.push(el("div", "send-warning", lost));
    }

    if (note.snippet) {
      const section = el("section", "runs-detail-section");
      section.append(seenCode("pre", "run-code reviews-snippet", note.snippet));
      sections.push(section);
    }

    return sections;
  }

  function textSection(note, isEditing) {
    const section = el("section", "runs-detail-section");
    if (isEditing) {
      section.append(edit.view(note));
    } else {
      const text = el("div", "work-prose-card hub-prose reviews-note-body-card");
      fillMarkdown(text, note.body);
      section.append(text);
    }

    return section;
  }

  return {
    listSignature,
    buildList,
    noteSignature,
    updateStream,
    buildNote,
    draftHolder: edit.draftHolder,
    clearUnchangedEdit: edit.dropUnchanged,
  };
}
