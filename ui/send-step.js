// The send step (docs/design.md, "The loop", step 5): Cmd-Shift-Enter or the Send button opens
// it. The tray's notes get checkboxes, the open ones ticked (run.js, `sendable`), and one icon
// shows the prompt in the code pane, exactly as the agent will receive it. Cmd-Shift-Enter
// again, or Send, sends; Escape closes the step. The run then shows in the Run tab
// (run-panel.js), which takes the front whenever the agent needs the engineer.

import { $, el, errorText, keepFocus } from "./dom.js";
import { fetchFromCommit } from "./first-commit.js";
import { flyTo, placesOf, roll } from "./motion.js";
import { isAsk, isResolved, sendable, waitsToSend } from "./run.js";
import { promptParts, uncommittedWarning } from "./send-prompt.js";
import { showError } from "./toast.js";
import { agentLogoIcon } from "./ui-icons.js";

const counted = (count, word) => `${count} ${word}${count === 1 ? "" : "s"}`;

// `state.send` is the step while it is open, else null: `ticked` the ids of the notes ticked,
// `agent` the one chosen for this send (null for the settings' agent), `sending` whether the
// send is under way, `preview` whether the prompt covers the code, and `warning` what stands
// over the notes. `cards` are the notes' cards (note-cards.js), `renderNotes()` draws the tray,
// and `showTab(tab)` shows one of its tabs; notes-tray.js has the others.
export function sendStep({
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
  renderNotes,
  showTab,
}) {
  const previewEl = $("prompt-preview");
  const sendBarEl = $("send-bar");
  const sendButton = $("send-button");
  const agentPicker = $("agent-picker");
  const focusPill = $("focus-pill");

  // The notes the step offers: a resolved note is sent only once reopened (src/notes.rs,
  // `resolve`), and an ask never.
  const offered = () => state.notes.filter((note) => !isResolved(note) && !isAsk(note));

  // The agent of this send, or the settings' agent.
  const chosenAgent = () => state.send?.agent ?? state.settings?.agent?.name ?? null;

  // The notes ticked for the send, in the tray's order, which is the prompt's order.
  function tickedIds() {
    return state.notes.filter((note) => state.send.ticked.has(note.id)).map((note) => note.id);
  }

  // ---- The notes with their checkboxes ------------------------------------------------------

  // Unticks a note deleted, or gone in a refresh, during the step: the count and the prompt
  // shown say what Send would send.
  function untickGone() {
    const known = new Set(offered().map((note) => note.id));
    const gone = [...state.send.ticked].filter((id) => !known.has(id));
    for (const id of gone) state.send.ticked.delete(id);
    if (gone.length) void showPrompt();
  }

  // How many notes are ticked, for the tray's header.
  const countWords = () => `${state.send.ticked.size} of ${offered().length} selected`;

  // Draws the notes with their checkboxes, unless they are as `drawn` says, which only moves the
  // ticks. Returns what `drawn` is then: the cards as text.
  function renderOffered(drawn, live, inRuns) {
    const items = offered().map((note) => [note, cards.cardOf(note, live, inRuns)]);
    const key = JSON.stringify(["send", items.map(([, card]) => card)]);
    if (key === drawn) {
      for (const box of notesEl.querySelectorAll("input.note-tick")) {
        box.checked = state.send.ticked.has(box.dataset.noteId);
      }

      return key;
    }

    // Drawn again with the keyboard where it was: a card, its tick or its ×.
    keepFocus(notesEl, () =>
      notesEl.replaceChildren(
        ...(state.send.warning ? [state.send.warning] : []),
        ...items.map(([note, card]) =>
          cards.cardItem(note, card, {
            onClick: () => toggleTick(note.id),
            before: [tickBox(note)],
          }),
        ),
      ),
    );

    return key;
  }

  // The checkbox that puts a note in the send, or takes it out.
  function tickBox(note) {
    const box = el("input", "note-tick");
    box.type = "checkbox";
    box.dataset.noteId = note.id;
    box.dataset.focusKey = `tick:${note.id}`;
    box.checked = state.send.ticked.has(note.id);
    box.setAttribute("aria-label", `Send note ${note.id}`);
    box.addEventListener("change", () => toggleTick(note.id));

    return box;
  }

  // Updates the checkbox, the count and the send bar in place instead of drawing every card.
  function toggleTick(id) {
    const { ticked } = state.send;
    if (!ticked.delete(id)) ticked.add(id);
    const box = notesEl.querySelector(`input.note-tick[data-note-id="${CSS.escape(id)}"]`);
    if (box) box.checked = ticked.has(id);
    roll($("note-count"), countWords());
    renderBar();
    void showPrompt();
  }

  // ---- The send bar -------------------------------------------------------------------------

  // The notes in no run under way: one whose run has just started is still open, and waits for
  // nothing more.
  function notInRuns() {
    const inRuns = cards.idsInRuns();
    return state.notes.filter((note) => !inRuns.has(note.id));
  }

  let lastWords = null;
  function renderBar() {
    const open = notInRuns().filter(waitsToSend).length;
    const isFull = runs.full();
    renderFocusPill(open, isFull);
    const isShown = state.projectOpen && !isFull && (state.send !== null || open > 0);
    sendBarEl.hidden = !isShown;
    onSendChange();
    if (!isShown) return;

    // In the send step the bar is one split button: the wide part sends and names the agent,
    // the narrow part chooses it (chosen with the owner on 2026-11-23 over a separate picker).
    const isOpen = Boolean(state.send);
    agentPicker.hidden = !isOpen;
    sendBarEl.classList.toggle("split", isOpen);
    const count = isOpen ? tickedIds().length : open;
    const agent = chosenAgent();
    const words = barWords(counted(count, "note"), agent);
    if (words !== lastWords) {
      lastWords = words;
      sendButton.replaceChildren(el("span", "send-words", words), el("kbd", "", "⌘⇧↵"));
    }

    sendButton.disabled = isOpen && agent !== null && (count === 0 || state.send.sending);
  }

  function barWords(notes, agent) {
    if (!state.send) return `Send ${notes}…`;

    return agent ? `Send ${notes} to ${agent}` : "Choose an agent";
  }

  // Focus mode's pill (workspace.js, `toggleFocus`): the open notes' count and Send.
  let lastPill = null;
  function renderFocusPill(open, isFull) {
    const key = `${open}|${isFull}`;
    if (key === lastPill) return;

    lastPill = key;
    focusPill.replaceChildren(counted(open, "open note"));
    if (open > 0 && !isFull) focusPill.append(" · Send", el("kbd", "", "⌘⇧↵"));
    focusPill.disabled = open === 0 || isFull;
  }

  // The agents turned on in the settings, to send this one run to; the settings' agent is the
  // default.
  function openAgentMenu() {
    const { left, top } = agentPicker.getBoundingClientRect();
    const agents = state.settings?.enabledAgents ?? [];
    const actions = agents.map((name) => ({
      label: name,
      icon: agentLogoIcon(name),
      badge: quotaBadge(name),
      detail: name === state.settings.agent?.name ? "default" : "",
      key: name === chosenAgent() ? "✓" : "",
      run: () => {
        if (!state.send) return;

        state.send.agent = name;
        renderBar();
        void showPrompt();
      },
    }));
    actions.push({
      label: agents.length === 0 ? "Turn on an agent in Settings…" : "Agents in Settings…",
      separated: agents.length > 0,
      run: () => openSettings(),
    });
    menu.open(left, top, actions);
  }

  sendButton.addEventListener("click", () => {
    if (!state.send) open();
    else if (chosenAgent()) void send();
    else agentPicker.click();
  });
  agentPicker.addEventListener("click", openAgentMenu);
  focusPill.addEventListener("click", () => open());

  // ---- Opening and closing ------------------------------------------------------------------

  // Opens the send step with `ids` ticked: the open notes not in a run under way, or the one
  // note of a Shift-click.
  function open(ids = sendable(notInRuns()), { preview = false } = {}) {
    if (!beforeSend()) return;

    state.send = { ticked: new Set(ids), agent: null, sending: false, preview, warning: null };
    showTab("notes");
    renderNotes();
    void showPrompt();
  }

  function close() {
    if (!state.send) return;

    state.send = null;
    previewEl.hidden = true;
    restoreHeader();
    renderNotes();
  }

  // ---- The prompt ---------------------------------------------------------------------------

  // Shows the prompt in place of the code, or the code again.
  function togglePreview() {
    if (!state.send) return;
    // The prompt covers the code, and with it a note begun since.
    if (!state.send.preview && !beforeSend()) return;

    state.send.preview = !state.send.preview;
    if (!state.send.preview) restoreHeader();
    renderBar();
    void showPrompt();
    if (state.send.preview) previewEl.focus();
  }

  // Reads the prompt of the ticked notes, as the Rust process builds it: what it warns of
  // stands over the notes, and the prompt itself in the code pane while it is asked for.
  let promptRequest = 0;
  async function showPrompt() {
    if (!state.send) return;

    const ids = tickedIds();
    const request = ++promptRequest;
    const { preview } = state.send;
    previewEl.hidden = !preview;
    if (preview) {
      holdHeader("What the agent receives");
      $("file-meta").textContent = "";
    }

    if (ids.length === 0) {
      sayNoPrompt("Tick the notes to send.");

      return;
    }

    const { reply, failure } = await readPrompt(ids, chosenAgent());

    // A later tick, or the step closed, while this was in flight.
    if (request !== promptRequest || !state.send) return;

    if (failure !== undefined) {
      sayNoPrompt(failure);

      return;
    }

    warn(uncommittedWarning(reply));
    if (preview) {
      const files = counted(reply.files.length, "file");
      $("file-meta").textContent = `${counted(ids.length, "note")} · ${files}`;
    }

    previewEl.replaceChildren(...promptParts(reply));
  }

  // The prompt of the notes `ids` for `agent`, as `{ reply }`, or `{ failure }` with why there
  // is none.
  async function readPrompt(ids, agent) {
    const agentParam = agent ? `&agent=${encodeURIComponent(agent)}` : "";
    try {
      const response = await fetch(`api/run/preview?notes=${ids.join(",")}${agentParam}`);
      if (!response.ok) return { failure: await response.text() };

      return { reply: await response.json() };
    } catch (error) {
      // No answer at all: say so rather than leave the last preview up as this one.
      return { failure: `The preview did not load: ${errorText(error)}` };
    }
  }

  function sayNoPrompt(why) {
    warn(null);
    previewEl.replaceChildren(el("div", "empty", why));
  }

  // Puts `warning` over the notes, or takes the one there away.
  function warn(warning) {
    notesEl.querySelector(":scope > .send-warning")?.remove();
    state.send.warning = warning;
    if (warning) notesEl.prepend(warning);
  }

  // ---- Sending ------------------------------------------------------------------------------

  async function send() {
    const agent = chosenAgent();
    if (!state.send || state.send.sending || tickedIds().length === 0 || !agent) return;

    // This send step: the engineer may close it, and open another, while the request runs.
    // What follows touches only this one, never a later step with a request of its own.
    const step = state.send;
    step.sending = true;
    renderBar();

    // Send is usable again whatever happened.
    const ticked = notesEl.querySelectorAll(".note-item:has(input.note-tick:checked) > .note");
    const places = placesOf(ticked);
    const started = await startRun(tickedIds(), agent);
    step.sending = false;
    if (state.send === step) renderBar();

    // A newer step is the engineer's next send: left as it is.
    if (!started || (state.send && state.send !== step)) return;

    close();
    showTab("run");
    // What was sent goes where its run now shows.
    flyTo(places, $("tab-run"));
  }

  // The notes sent alone whose run has not been taken yet: a second click before the tray
  // knows of the run would send the note again, which the process refuses.
  const sendingAlone = new Set();

  // Sends `note` alone to the default agent, and stays on the notes: its card shows the run.
  // With `review`, or with no agent chosen yet, opens the send step with only it ticked.
  async function sendAlone(note, { review }) {
    const agent = state.settings?.agent?.name;
    if (review || !agent) {
      open([note.id], { preview: review });

      return;
    }

    if (sendingAlone.has(note.id)) return;

    sendingAlone.add(note.id);
    try {
      if (await startRun([note.id], agent)) showTab("notes");
    } catch (error) {
      showError(errorText(error));
    } finally {
      sendingAlone.delete(note.id);
    }
  }

  // Starts a run of `ids` with `agent`. Returns whether it started; why it did not is shown.
  async function startRun(ids, agent) {
    try {
      const body = JSON.stringify({ notes: ids, agent });
      const response = await fetchFromCommit("api/run", { method: "POST", body });
      if (response.ok) {
        await runs.sync();

        return true;
      }

      showError(await response.text());
    } catch (error) {
      showError(errorText(error));
    }

    return false;
  }

  return {
    untickGone,
    countWords,
    renderOffered,
    renderBar,
    open,
    close,
    togglePreview,
    send,
    sendAlone,
  };
}
