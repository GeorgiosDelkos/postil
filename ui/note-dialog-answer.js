// An ask's answer in its dialog (note-dialog.js): the agent's reply, whole, with Make it a note
// and the run, where the follow-ups go.

import { dialogSection } from "./dialog-parts.js";
import { el, errorText, plainButton } from "./dom.js";
import { fillMarkdown } from "./markdown-view.js";
import { isLive } from "./run.js";
import { replyText, runFailure } from "./run-reply.js";
import { runStatus } from "./status.js";

// `leave(action, go)` closes the dialog and goes on with `go()`, unless an edit holds it, and
// `redraw()` draws it again. The others are the dialog's.
export function noteAnswer({ makeNote, openRun, leave, redraw }) {
  // Make it a note's state for the note shown, `{ id, busy, said, failed }`: kept here, as an
  // answer streaming in draws the body again many times a second, which would enable the
  // button mid-request and drop what it said.
  let making = null;

  // The answer's text drawn last, `{ run, node }`: moved into each new body, so a streamed part
  // draws only what it adds (`fillMarkdown`), and a diagram is neither laid out again nor
  // turned back from its source.
  let drawnText = null;

  // The answer under the notice that its edits were undone when it made any
  // (docs/review-assist-plan.md, "Corrections to the design", 3).
  function view(note, run) {
    const answer = el("div", "note-dialog-answer");
    const title = isLive(run) ? `${run.agent} is answering` : `${run.agent}'s answer`;
    const part = dialogSection(title, answer);
    const actions = el("span", "note-dialog-actions");
    actions.append(openButton(run), makeButton(note));
    part.firstChild.append(actions);
    for (const notice of [run.memoryNotice, run.problem]) {
      if (notice) answer.append(el("div", "run-notice", notice));
    }

    answer.append(textView(note, run), madeView(note));

    return part;
  }

  function openButton(run) {
    const button = plainButton("button note-dialog-run", `Open ${run.id}`);
    button.title = "Its steps, and a follow-up question";
    button.addEventListener("click", () => leave("leaving it", () => openRun(run.id)));

    return button;
  }

  const makingOf = (note) => (making?.id === note.id ? making : null);

  function makeButton(note) {
    const button = plainButton("button note-dialog-make", "Make it a note");
    button.title = "A note asking for a change, on what this asks about, with your text";
    button.disabled = Boolean(makingOf(note)?.busy);
    button.addEventListener("click", () => void make(note));

    return button;
  }

  async function make(note) {
    if (makingOf(note)?.busy) return;

    const mine = { id: note.id, busy: true, said: "", failed: false };
    making = mine;
    redraw();
    const failure = await makeNote(note).catch(errorText);
    mine.busy = false;
    mine.said = failure ?? "Made a note: it is in the tray, to send when you choose.";
    mine.failed = failure !== null;
    // Another note's made since, or the dialog closed, has nothing to say it in.
    if (making === mine) redraw();
  }

  // What Make it a note came to, once it has.
  function madeView(note) {
    const mine = makingOf(note);
    return el("span", `note-dialog-why${mine?.failed ? " failed" : ""}`, mine?.said ?? "");
  }

  function textView(note, run) {
    const text = replyText(run);
    if (text) {
      if (drawnText?.run !== run.id) drawnText = { run: run.id, node: el("div", "run-message") };
      fillMarkdown(drawnText.node, text);

      return drawnText.node;
    }

    const words = {
      starting: `${run.agent} is starting.`,
      working: `${run.agent} is reading. The answer shows here as it writes it.`,
      needs: `${run.agent} is waiting for you in the run.`,
      stopped: "Nothing: the run was stopped before the agent answered.",
      failed: runFailure(run) ?? "The run failed.",
    }[runStatus(note, run).kind];

    return el("div", "note-dialog-said muted", words ?? "No answer.");
  }

  // The dialog closed: what was drawn and said goes with it.
  function reset() {
    making = null;
    drawnText = null;
  }

  return { view, reset };
}
