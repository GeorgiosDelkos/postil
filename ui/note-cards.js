// A note's card, as the tray (notes-tray.js), its send step (send-step.js), the changes
// (changes-hunks.js) and a map node's dialog (diagram-node-dialog.js) show it: its status, its
// place and the note in two lines at most.

import { confirmOf } from "./confirm-keys.js";
import { el, plainButton, statusIcon } from "./dom.js";
import { fillInlineMarkdown } from "./markdown-view.js";
import { fullPlace, shortPlace } from "./note-place.js";
import { isAsk, isResolved } from "./run.js";
import { actOnSecondClick } from "./second-click.js";
import { noteStatus, runOf } from "./status.js";

// `runs` is the run panel (run-panel.js). `deleteNote(note, withWork)` deletes a note, and
// `workDeletedWith(note)` names the work that goes with it (run.js), "" for none.
export function noteCards({ runs, deleteNote, workDeletedWith }) {
  // The run a note's status comes from, or null (status.js, `runOf`).
  function runFor(note, live = runs.liveRuns()) {
    return runOf(note, { get: (id) => runs.byId(id) }, live);
  }

  // The ids of the notes that runs of this window under way carry. A note is marked sent only
  // once its agent takes the turn, so until then it reads as open; sending it again would put it
  // in two threads at once, which the Rust process refuses.
  function idsInRuns(live = runs.liveRuns()) {
    return new Set(live.filter((run) => !run.review).flatMap((run) => run.notes));
  }

  // Whether a note's arrow sends it now: fewer runs under way than a repository may have
  // (run-store.js, `MAX_LIVE`), and the note in none of them. A note whose lines moved can be
  // sent too: the prompt quotes the lines as they were (src/notes.rs, `prompt`), and an agent's
  // edit is the usual reason they moved.
  function canSendAlone(note, inRuns = idsInRuns()) {
    return !runs.full() && !isResolved(note) && !isAsk(note) && !inRuns.has(note.id);
  }

  // Everything a note's card shows, as plain data: two cards with equal data look the same. A
  // card is small, its status and the note in two lines at most, so the tray scans fast; what
  // the agent said and did is in the note's detail. The owner set this for every view on
  // 2026-11-23: compact cards, full information in the dialogs.
  function cardOf(note, live = runs.liveRuns(), inRuns = idsInRuns(live)) {
    return {
      id: note.id,
      place: shortPlace(note),
      fullPlace: fullPlace(note),
      body: note.body,
      outdated: note.anchor === "lost",
      status: noteStatus(note, runFor(note, live)),
      // Named on its delete button, which is drawn again when it changes.
      deletes: workDeletedWith(note),
      sendable: canSendAlone(note, inRuns),
    };
  }

  function noteCard(card, onClick) {
    const button = plainButton(`note ${card.status.kind}${card.outdated ? " outdated" : ""}`);
    const head = el("div", "note-where");
    const label = el("span", `note-status tone-${card.status.tone}`);
    const said = card.outdated ? `${card.status.label} · outdated` : card.status.label;
    label.append(statusIcon(card.status.kind), said);
    const place = el("span", "note-place", card.place);
    place.title = card.fullPlace;
    head.append(label, place, el("span", "note-id", card.id));

    // No links in it: the card is a button itself.
    const body = fillInlineMarkdown(el("div", "note-body"), card.body, {
      files: false,
      links: false,
    });
    button.append(head, body);
    button.addEventListener("click", onClick);

    return button;
  }

  // The card with the buttons beside it: `before` it and `after` it, then its ×.
  function cardItem(note, card, { onClick, before = [], after = [] }) {
    const item = el("div", "note-item");
    const button = noteCard(card, onClick);
    button.dataset.focusKey = `card:${note.id}`;
    item.append(...before, button, ...after, deleteButton(item, note));

    return item;
  }

  // The × on a note card. A note is the engineer's writing, so deleting takes two clicks: the
  // first turns the button into "Delete", the second deletes. Leaving the card undoes the first.
  function deleteButton(item, note) {
    const button = plainButton("note-delete", "×");

    // What the button says goes too, and all the delete is told of: one drawn anew says anew.
    const work = workDeletedWith(note);
    const what = `note ${note.id}${work && ` and ${work}`}`;
    button.setAttribute("aria-label", `Delete ${what}`);
    button.dataset.focusKey = `note-delete:${note.id}`;
    actOnSecondClick(button, {
      ...confirmOf.noteDelete("card", note.id, work),
      area: item,

      // A hold deletes with no word but the ×: only what has no work to lose.
      hold: !work,
      arm: () => {
        item.classList.add("confirming");
        button.textContent = work ? `Delete with ${work}` : "Delete";
        button.setAttribute("aria-label", `Click again to delete ${what}`);
      },
      disarm: () => {
        item.classList.remove("confirming");
        button.textContent = "×";
        button.setAttribute("aria-label", `Delete ${what}`);
      },
      act: () => deleteNote(note, Boolean(work)),
    });

    return button;
  }

  return { runFor, idsInRuns, canSendAlone, cardOf, noteCard, cardItem };
}
