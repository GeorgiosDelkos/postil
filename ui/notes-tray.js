// The tray's notes: a card per note (note-cards.js), grouped by where it is in the loop
// (status.js), its tabs (tray-tabs.js) and the send step (send-step.js). With a file open, its
// notes stand beside their lines (notes-margin.js) until the engineer asks for all of them.

import { $, el, keepFocus, plainButton } from "./dom.js";
import { roll } from "./motion.js";
import { noteCards } from "./note-cards.js";
import { onLines } from "./note-place.js";
import { notesMargin } from "./notes-margin.js";
import { sendStep } from "./send-step.js";
import { formatSlot } from "./settings.js";
import { groupNotes, planProgress } from "./status.js";
import { readChoice, saveChoice } from "./storage.js";
import { trayTabs } from "./tray-tabs.js";

const LIST_ALL_KEY = "postil.listAllNotes";

// `state` is the page's state: the tray reads `notes`, `notesError`, `file`, `settings` and
// `projectOpen`, and keeps `send` and `tab`. `runs` is the run panel (run-panel.js) and `menu`
// the context menu (context-menu.js). The callbacks:
// - `quotaBadge(agent)` is an agent's quota for the send step's menu, or null;
// - `openNote(id)` opens a note's dialog, and `drawNoteDetail()` draws it again if open;
// - `deleteNote(note, withWork)` deletes a note; `workDeletedWith(note)` names the work that
//   goes with it (run.js), "" for none;
// - `openSettings()` opens the settings;
// - `beforeSend()` clears the way for the send step, and returns false when it cannot open;
// - `restoreHeader()` gives the code pane's header back to the open file;
// - `code` places the lines of `codeEl` (code-view.js), and `isCodeShown()` says whether they are
//   in sight with the tray beside them;
// - `onSendChange()` is told that what Send offers may have changed;
// - `holdHeader(title)` takes the code pane's header for what covers the code;
// - `onTab(tab)` is told the tab shown, "notes", "run" or "memory", each time one is chosen.
export function notesTray({
  state,
  notesEl,
  runs,
  menu,
  quotaBadge,
  openNote,
  drawNoteDetail,
  deleteNote,
  workDeletedWith,
  openSettings,
  beforeSend,
  restoreHeader,
  onTab,
  code,
  codeEl,
  isCodeShown,
  onSendChange,
  holdHeader,
}) {
  const allButton = $("notes-all");
  const margin = notesMargin({ notesEl, codeEl, code });
  const cards = noteCards({ runs, deleteNote, workDeletedWith });
  const step = sendStep({
    state,
    notesEl,
    runs,
    menu,
    cards,
    quotaBadge,
    openSettings,
    beforeSend,
    restoreHeader,
    holdHeader,
    onSendChange,
    renderNotes: render,
    showTab,
  });
  const tabs = trayTabs(showTab);

  // Whether all notes are listed though a file is open. Kept for the next start.
  let listAll = readChoice(LIST_ALL_KEY) === "true";

  // What the panel was drawn from, as text. It is drawn again only when that changed: a run
  // updates many times a second, and a redraw would drop a card's hover and a delete waiting for
  // its second click. Null after what is always drawn again.
  let drawn = null;

  // Whether the notes stand beside the code's lines: a file's, with its lines in sight.
  function inMargin() {
    return state.tab === "notes" && !state.send && !listAll && isCodeShown();
  }

  allButton.addEventListener("click", () => {
    listAll = !listAll;
    saveChoice(LIST_ALL_KEY, String(listAll));
    render();
  });

  function render() {
    if (state.send) step.untickGone();

    const beside = inMargin();
    document.body.classList.toggle("notes-margin", beside);
    if (!beside || state.notesError) margin.hide();
    allButton.hidden =
      state.tab !== "notes" || Boolean(state.send) || !state.file || code.isRendered();
    allButton.setAttribute("aria-pressed", String(listAll));
    code.placeComposer();
    const count = state.notes.length;
    roll(
      $("note-count"),
      state.send ? step.countWords() : `${count} ${count === 1 ? "note" : "notes"}`,
    );
    step.renderBar();
    drawNoteDetail();

    // Notes that could not be read are not shown as none, nor as the last ones read.
    if (state.notesError || (count === 0 && !beside)) {
      drawn = null;
      notesEl.replaceChildren(
        state.notesError ? el("div", "empty", state.notesError) : emptyWords(),
      );

      return;
    }

    const live = runs.liveRuns();
    const inRuns = cards.idsInRuns(live);
    if (state.send) {
      drawn = step.renderOffered(drawn, live, inRuns);

      return;
    }

    const cardById = new Map(
      state.notes.map((note) => [note.id, cards.cardOf(note, live, inRuns)]),
    );
    const liveKey = live.map((run) => [run.id, run.status, planProgress(run)]);
    if (beside) renderMargin(cardById, liveKey);
    else renderGroups(cardById, live, liveKey);
  }

  // The notes of the open file at their lines; those on the whole file come first. What other
  // files have is one click away.
  function renderMargin(cardById, liveKey) {
    const here = state.notes.filter((note) => note.path === state.file.path);
    const elsewhere = state.notes.length - here.length;
    const last = Math.max(0, state.file.lines.length - 1);
    const lineOf = (note) => (onLines(note) ? Math.min(note.lines.start - 1, last) : 0);
    const lastLineOf = (note) => (onLines(note) ? Math.min(note.lines.end - 1, last) : 0);
    const key = JSON.stringify([
      "margin",
      state.file.path,
      here.map((note) => [lineOf(note), cardById.get(note.id)]),
      elsewhere,
      liveKey,
    ]);
    if (key === drawn) {
      margin.place();

      return;
    }

    drawn = key;
    let foot = null;
    if (elsewhere > 0) {
      foot = plainButton("pill margin-foot", `${elsewhere} in other files`);
      foot.addEventListener("click", () => allButton.click());
    } else if (here.length === 0) {
      foot = emptyWords();
    }

    margin.show(
      here.map((note) => ({
        id: note.id,
        line: lineOf(note),
        last: lastLineOf(note),
        node: noteItem(note, cardById.get(note.id)),
      })),
      foot,
    );
  }

  // Every note, grouped by where it is in the loop.
  function renderGroups(cardById, live, liveKey) {
    const key = JSON.stringify([...cardById.values(), ...liveKey]);
    if (key === drawn) return;

    drawn = key;
    const { inRun, open, done, resolved } = groupNotes(
      state.notes,
      (note) => cardById.get(note.id).status,
    );
    const group = (notes, left, right = "") =>
      notes.length === 0
        ? []
        : [groupHeader(left, right), ...notes.map((note) => noteItem(note, cardById.get(note.id)))];
    const parts = [
      ...group(inRun, ...runWords(inRun, live)),
      ...group(open, `Open · ${open.length}`),
      ...group(done, `Done · ${done.length}`, "Newest first"),
      ...group(resolved, `Resolved · ${resolved.length}`),
    ];
    keepFocus(notesEl, () => notesEl.replaceChildren(...parts));
  }

  // The header of the notes in the runs under way, `live`: one run says how far it is; several,
  // side by side, name themselves. With none live, the notes' runs were read before they ended.
  function runWords(notes, live) {
    const theirs = notes.map((note) => live.find((run) => run.notes?.includes(note.id)));
    const named = [...new Set(theirs.filter(Boolean))];
    const shown = named.length > 0 ? named : live;
    if (shown.length === 0) return ["In a run"];
    if (shown.length > 1) return [`In ${shown.map((run) => run.id).join(", ")}`];

    const [run] = shown;
    const progress = planProgress(run);

    return [
      `In ${run.id} · ${run.agent}`,
      progress ? `${progress.done} of ${progress.total} steps` : "",
    ];
  }

  function groupHeader(left, right) {
    const header = el("div", "note-group");
    header.append(el("span", "", left), el("span", "", right));

    return header;
  }

  function emptyWords() {
    const empty = el("div", "empty", "Select lines, then press ");
    empty.append(
      el("kbd", "", "c"),
      " to write a note, or right-click a file or folder for a note on all of it.",
    );

    return empty;
  }

  function noteItem(note, card) {
    return cards.cardItem(note, card, {
      onClick: () => openNote(note.id),
      after: card.sendable ? [sendButton(note)] : [],
    });
  }

  // The arrow on a card: sends the note alone to the default agent, or with Shift opens the
  // send step with only it ticked (decided with the owner on 2026-11-23).
  function sendButton(note) {
    const button = plainButton("note-send", "↗");
    button.setAttribute("aria-label", `Send note ${note.id} alone`);
    const agent = state.settings?.agent ? formatSlot(state.settings.agent) : "the agent";
    button.title = `Send ${note.id} to ${agent} now · Shift-click to see the prompt first`;
    button.dataset.focusKey = `send:${note.id}`;
    button.addEventListener("click", (event) => step.sendAlone(note, { review: event.shiftKey }));

    return button;
  }

  function showTab(tab) {
    state.tab = tab;

    // The send step belongs to the notes: another tab ends it, and the send bar hides.
    if (tab !== "notes") step.close();
    tabs.show(tab);
    render();
    onTab(tab);
  }

  return {
    render,
    renderSendBar: step.renderBar,
    runFor: cards.runFor,
    cardOf: cards.cardOf,
    noteCard: cards.noteCard,
    canSendAlone: cards.canSendAlone,
    openSend: step.open,
    closeSend: step.close,
    togglePreview: step.togglePreview,
    marginBox: () => (inMargin() ? notesEl.getBoundingClientRect() : null),
    sendNotes: step.send,
    sendAlone: step.sendAlone,
    showTab,
  };
}
