// The footer of a note's dialog (note-dialog.js): what can be done with the note.

import { confirmOf } from "./confirm-keys.js";
import { el, plainButton } from "./dom.js";
import { isAsk, isLive, isResolved } from "./run.js";
import { actOnSecondClick } from "./second-click.js";

// `leave(action, go)` closes the dialog and goes on with `go()`, unless an edit holds it;
// `holdDraft(action)` is whether one does. `isShown(id)` says whether the dialog shows note `id`,
// `close()` closes it and `redraw()` draws it again. The others are the dialog's.
export function noteFooter({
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
  isShown,
  close,
  redraw,
}) {
  // The footer drawn last, `{ key, node }`.
  let drawn = null;

  // The notes an issue is being written from, by their ids: kept across redraws.
  const creatingIssue = new Set();

  // The footer for `note` and its `run`, or null for none: the same node while what its buttons
  // show and act on stays the same. A reply that streams a line about the note changes the body
  // on every part, many times a second, and a footer drawn again with it would drop clicks and
  // disarm the two-click Delete.
  function view(note, run) {
    const key = JSON.stringify([
      note,
      canSend(note),
      agent(),
      run?.id ?? null,
      isLive(run),
      threadLive(note),
      workDeletedWith(note),
      creatingIssue.has(note.id),
    ]);
    if (drawn?.key !== key) {
      const node = el("footer", "note-dialog-footer");
      const { why, buttons } = isAsk(note) ? askParts(note, run) : noteParts(note, run);
      node.append(
        deleteButton(note),
        el("span", "spacer"),
        // A disabled button says why beside it, not only in a tooltip.
        el("span", "note-dialog-why", why),
        ...buttons,
      );
      drawn = { key, node };
    }

    return drawn.node;
  }

  // An ask is never sent: it was asked once, and goes on as follow-ups of its run. Resolving
  // ends its thread, which the server refuses while it runs.
  function askParts(note, run) {
    const isAnswering = isLive(run) && !isResolved(note);
    const resolving = resolveButton(note);
    resolving.disabled = isAnswering;

    return {
      why: isAnswering ? "Wait for the answer, or stop the run." : whyNotRemembered(note),
      buttons: [rememberButton(note), resolving],
    };
  }

  function noteParts(note, run) {
    return {
      why: whyNotSent(note) || whyNotRemembered(note),
      buttons: [
        issueButton(note),
        rememberButton(note),
        resolveButton(note),
        sendButton(note, run),
      ],
    };
  }

  function whyNotSent(note) {
    if (canSend(note)) return "";
    if (isResolved(note)) return "Reopen it to send it again.";

    return "Wait for the run under way, or stop it.";
  }

  const whyNotRemembered = (note) => (threadLive(note) ? "Wait for the run." : "");

  // Sends to the default agent, whichever agent ran the note before.
  function sendButton(note, run) {
    const to = agent();
    const button = plainButton("button primary tone-run note-dialog-send");
    button.disabled = !canSend(note);
    const words = run && !isLive(run) ? "Send again" : "Send";
    button.append(to ? `${words} to ${to}` : words, el("kbd", "", "⌘↵"));
    button.title =
      "Sends this note alone to the default agent. Shift-click shows the prompt first.";
    // Sent now, a changed text being edited would go as it was before.
    button.addEventListener("click", ({ shiftKey }) =>
      leave("sending it", () => send(note, { review: shiftKey })),
    );

    return button;
  }

  function issueButton(note) {
    const isBusy = creatingIssue.has(note.id);
    const button = plainButton("button note-dialog-issue", isBusy ? "Creating…" : "Create Issue");
    button.disabled = isBusy;
    button.title = "Have an agent write a GitHub issue from this note";
    button.addEventListener("click", async () => {
      if (creatingIssue.has(note.id)) return;
      if (holdDraft("making an issue of it")) return;

      creatingIssue.add(note.id);
      button.disabled = true;
      button.textContent = "Creating…";
      try {
        const isCreated = await createIssue(note);
        if (isCreated && isShown(note.id)) close();
      } finally {
        creatingIssue.delete(note.id);
        if (button.isConnected) {
          button.disabled = false;
          button.textContent = "Create Issue";
        }
        if (isShown(note.id)) redraw();
      }
    });

    return button;
  }

  // Remember drafts a team memory from the note, in its thread; not while a run of the thread
  // is under way, whose agent the draft would go to (docs/review-assist-plan.md, step 9.4).
  function rememberButton(note) {
    const button = plainButton("button note-dialog-remember", "Remember");
    button.disabled = threadLive(note);
    button.title = button.disabled
      ? "Wait for the run"
      : "Draft a team memory from this note, to edit and save";
    button.addEventListener("click", () => leave("leaving it", () => remember(note)));

    return button;
  }

  // Resolve ends the note's loop, kept with the run it was sent in; Reopen undoes it.
  function resolveButton(note) {
    const isDone = isResolved(note);
    const button = plainButton("button note-dialog-resolve", isDone ? "Reopen" : "Resolve");
    button.title = isDone ? "Back to where it was before you resolved it." : "Mark the note done.";
    button.addEventListener("click", () => (isDone ? reopen(note) : resolve(note)));

    return button;
  }

  // A note is the engineer's writing, so deleting takes two clicks, as on the card.
  function deleteButton(note) {
    const work = workDeletedWith(note);
    const name = work ? `Delete note and ${work}` : "Delete note";
    const button = plainButton("button note-dialog-delete", name);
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
        close();
        remove(note, Boolean(work));
      },
    });

    return button;
  }

  // The dialog closed: the next one draws its own.
  function reset() {
    drawn = null;
  }

  return { view, reset };
}
