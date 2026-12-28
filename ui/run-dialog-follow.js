// The box of the run dialog (run-dialog.js) that asks a thread for more.

import { attachDictation } from "./dictation.js";
import { el, isComposing } from "./dom.js";
import { notStartedWarning } from "./status.js";
import { ended, readsOnly } from "./run-dialog-parts.js";

// The box that sends a follow-up to the latest run of thread `root`, `latest`. The dialog keeps
// it across redraws, so a draft and the focus survive the run streaming. `update` takes the latest
// run and, for a pipeline's stage, the turn behind it that gets the follow-up instead
// (work-tree-pipeline.js, `turnBehindStage`); `onSentBehind(turn)` is told once one is sent there.
export function followUpForm({ store, root, latest, busyThread, onSentBehind, onError }) {
  const form = el("form", "follow-up");
  const input = el("textarea", "field follow-up-input");
  input.rows = 3;
  input.setAttribute("aria-label", "Follow-up");
  const why = el("span", "note-dialog-why");
  const button = el("button", "button primary tone-run");
  button.type = "submit";
  const dictation = attachDictation(input);
  const actions = el("div", "follow-up-actions");
  actions.append(why, dictation.button, button);
  form.append(input, actions);
  let target = latest;
  let behind = null;
  let sending = false;

  // Why the draft kept the page from ending (`hold`), until the engineer types again.
  let held = "";
  const update = (shown, turnBehind = behind) => {
    behind = turnBehind;
    target = shown;
    const next = behind?.turn ?? shown;
    const over = ended(store.thread(root.id));
    input.readOnly = over;
    button.replaceChildren(`Send to ${next.agent}`, el("kbd", "", "⌘↵"));
    if (over) {
      button.disabled = true;
      why.textContent =
        "This thread ended: it takes no follow-up. Copy what you wrote before closing.";
      why.classList.remove("failed");

      return;
    }

    const busy = busyThread(behind?.thread ?? root.id);
    input.placeholder = placeholder(next);
    button.disabled = busy !== "" || sending;

    // The held message wins: it says why the page did not end, which the engineer asked for.
    // An agent not started here only warns: the engineer may fix why (issue #381).
    why.textContent = held || busy || (notStartedWarning(next) ?? "");
    why.classList.toggle("failed", held !== "");
  };
  const placeholder = ({ id, agent }) => {
    if (behind) return `Ask ${agent}, which goes on from ${id}, the latest turn of this thread`;

    return readsOnly(root, store.thread(root.id))
      ? `Ask ${agent} a follow-up`
      : `Ask ${agent} for more, or to change what it did in ${id}`;
  };
  const written = () => input.value.trim() !== "";
  // A draft of a thread that ended can never be sent: it holds nothing.
  const hasDraft = () => written() && !ended(store.thread(root.id));
  const hold = (action) => {
    held = `Send or clear this follow-up before ${action}.`;
    update(target);
    input.focus();
  };
  input.addEventListener("input", () => {
    if (!held) return;
    held = "";
    update(target);
  });
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    const sent = input.value;
    const text = sent.trim();
    if (!text || button.disabled) return;

    sending = true;
    update(target);
    const sentBehind = behind;
    store
      .post("api/run/follow", { of: target.id, text })
      .then(
        () => {
          // What was typed while it was sent is the next follow-up: only the sent text goes.
          if (input.value.startsWith(sent))
            input.value = input.value.slice(sent.length).trimStart();
          // Sent, the follow-up no longer holds the page: nothing says to send it.
          if (!hasDraft()) held = "";
          if (sentBehind) onSentBehind(sentBehind.turn);
        },
        (error) => onError(error.message),
      )
      .finally(() => {
        sending = false;
        update(target);
      });
  });
  input.addEventListener("keydown", (event) => {
    // An input method's ⌘↵ picks its candidate: the text is not yet what was typed.
    if (isComposing(event)) return;
    if (event.key === "Enter" && event.metaKey) {
      event.preventDefault();
      event.stopPropagation();
      form.requestSubmit();
    }
  });

  return { root: root.id, form, update, written, hasDraft, hold };
}
