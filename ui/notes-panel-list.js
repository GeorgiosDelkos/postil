// The Work view's list of every note (notes-panel.js), grouped by where each is in the loop.

import { hero, pill } from "./cockpit-parts.js";
import { el, plainButton, statusIcon } from "./dom.js";
import { fillInlineMarkdown } from "./markdown-view.js";
import { waitsToSend } from "./run.js";
import { groupNotes } from "./status.js";

// The list of `notes`, whose cards are `cards`, by id (note-cards.js). `canSend` is whether a run
// can start now; `openSend()` opens the send step, `selectNote(id)` shows a note, and
// `sendAlone(note, { review })` sends one.
export function notesList(notes, cards, { canSend, openSend, selectNote, sendAlone }) {
  const waiting = notes.filter(waitsToSend).length;
  const head = hero({
    tone: waiting > 0 ? "you" : "rest",
    icon: "note",
    title: `${waiting} ${waiting === 1 ? "note" : "notes"} to send`,
    sub: `${notes.length} in all`,
  });
  const acts = [];
  if (canSend && waiting > 0) {
    const send = pill("Send", () => openSend(), {
      main: true,
      tone: "run",
      icon: "arrowUp",
      key: "notes-send",
    });
    send.classList.add("dock-main");
    acts.push(send);
  }

  const { open, inRun, done, resolved } = groupNotes(notes, (note) => cards.get(note.id).status);
  const sections = [
    ["Open Notes", open],
    ["In Run", inRun],
    ["Done", done],
    ["Resolved", resolved],
  ]
    .filter(([, group]) => group.length > 0)
    .map(([heading, group]) => {
      const section = el("section", "runs-detail-section");
      const list = el("div", "runs-findings-list");
      list.append(
        ...group.map((note) => noteRow(note, cards.get(note.id), { selectNote, sendAlone })),
      );
      section.append(el("div", "hub-subhead", `${heading} (${group.length})`), list);

      return section;
    });
  if (sections.length === 0) {
    const none = "No margin notes yet. Select lines in Code and press c to write a note.";
    sections.push(el("div", "runs-detail-empty", none));
  }

  return { head, acts, sections };
}

function noteRow(note, card, { selectNote, sendAlone }) {
  const row = el("div", "reviews-note-row");
  const button = plainButton("runs-card reviews-note-card");
  button.dataset.focusKey = `open-note:${note.id}`;
  const top = el("div", "runs-card-top");
  const left = el("span", "runs-card-id-group");
  const said = card.outdated ? `${card.status.label} · outdated` : card.status.label;
  const status = el("span", `note-status tone-${card.status.tone}`);
  status.append(statusIcon(card.status.kind), said);
  left.append(status);
  const right = el("span", "runs-card-right");
  right.append(el("span", "note-place", card.place), el("span", "note-id", note.id));
  top.append(left, right);
  const preview = el("div", "runs-card-title reviews-note-preview");
  button.append(top, fillInlineMarkdown(preview, note.body, { files: false, links: false }));
  button.addEventListener("click", () => selectNote(note.id));
  row.append(button);

  if (card.sendable) {
    const send = plainButton("note-send reviews-quick-send", "↗");
    send.title = `Send ${note.id} alone · Shift-click to preview prompt`;
    send.setAttribute("aria-label", `Send note ${note.id} alone`);
    send.addEventListener("click", (event) => {
      event.stopPropagation();
      sendAlone(note, { review: event.shiftKey });
    });
    row.append(send);
  }

  return row;
}
