// The tray's notes: a card per note, grouped by where it is in the loop (status.js), and the
// send step. With a file open, its notes stand beside their lines (notes-margin.js) until the
// engineer asks for all of them.
//
// Sending (docs/design.md, "The loop", step 5): Cmd-Shift-Enter or the Send button opens the
// send step. The tray's notes get checkboxes, the open ones ticked (run.js, `sendable`),
// and one icon shows the prompt in the code pane, exactly as the agent will receive it.
// Cmd-Shift-Enter again, or Send, sends; Escape closes the step. The run then shows in the Run tab
// (run-panel.js), which takes the front whenever the agent needs the engineer.

import { $, el, keepFocus, statusIcon } from "./dom.js";
import { actOnSecondClick } from "./second-click.js";
import { showError } from "./toast.js";
import { agentLogoIcon } from "./ui-icons.js";
import { confirmOf } from "./confirm-keys.js";
import { fillInlineMarkdown } from "./markdown-view.js";
import { fullPlace, onLines, shortPlace } from "./note-place.js";
import { notesMargin } from "./notes-margin.js";
import { isAsk, isResolved, promptLines, sendable, waitsToSend } from "./run.js";
import { formatSlot } from "./settings.js";
import { groupNotes, noteStatus, planProgress, runOf } from "./status.js";

const LIST_ALL_KEY = "postil.listAllNotes";

// `state` is the page's state: the tray reads `notes`, `settings` and `projectOpen`, and keeps
// `send` and `tab`. `runs` is the run panel (run-panel.js) and `menu` the context menu
// (context-menu.js). The callbacks:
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
  const previewEl = $("prompt-preview");
  const allButton = $("notes-all");
  const margin = notesMargin({ notesEl, codeEl, code });

  // Whether all notes are listed though a file is open. Kept for the next start.
  let listAll = localStorage.getItem(LIST_ALL_KEY) === "true";

  // Whether the notes stand beside the code's lines: a file's, with its lines in sight.
  function inMargin() {
    return state.tab === "notes" && !state.send && !listAll && isCodeShown();
  }

  allButton.addEventListener("click", () => {
    listAll = !listAll;
    localStorage.setItem(LIST_ALL_KEY, String(listAll));
    renderNotes();
  });

  // The notes of the open file at their lines; those on the whole file come first. What other
  // files have is one click away.
  function renderMargin(cards, liveKey) {
    const here = state.notes.filter((note) => note.path === state.file.path);
    const elsewhere = state.notes.length - here.length;
    const last = Math.max(0, state.file.lines.length - 1);
    const at = (note) => (onLines(note) ? Math.min(note.lines.start - 1, last) : 0);
    const key = JSON.stringify([
      "margin",
      state.file.path,
      here.map((note) => [at(note), cards.get(note.id)]),
      elsewhere,
      liveKey,
    ]);
    if (key === drawnNotes) {
      margin.place();

      return;
    }

    drawnNotes = key;
    let foot = null;
    if (elsewhere > 0) {
      foot = el("button", "pill margin-foot", `${elsewhere} in other files`);
      foot.type = "button";
      foot.addEventListener("click", () => allButton.click());
    } else if (here.length === 0) {
      foot = emptyWords();
    }

    margin.show(
      here.map((note) => ({ line: at(note), node: noteItem(note, cards.get(note.id)) })),
      foot,
    );
  }

  function emptyWords() {
    const empty = el("div", "empty", "Select lines, then press ");
    empty.append(
      el("kbd", "", "c"),
      " to write a note, or right-click a file or folder for a note on all of it.",
    );
    return empty;
  }
  const sendBarEl = $("send-bar");

  function liveNoteIds(live) {
    const ids = new Set();
    for (const run of live) {
      if (run.review) continue;
      for (const id of run.notes) ids.add(id);
    }
    return ids;
  }

  // The tray: in the send step, every note with its checkbox, in the prompt's order; otherwise
  // the notes grouped by where they are in the loop (status.js), each card with its status.
  // Drawn again only when what it shows changed: a run updates many times a second, and a
  // redraw would drop a card's hover and a delete waiting for its second click.
  let drawnNotes = null;
  function renderNotes() {
    // A ticked note deleted, or gone in a refresh, during the send step is no longer in it:
    // the count and the prompt shown say what Send would send.
    const offeredCount = state.send
      ? state.notes.filter((note) => !isResolved(note) && !isAsk(note)).length
      : state.notes.length;
    if (state.send) {
      const known = new Set(
        state.notes.filter((note) => !isResolved(note) && !isAsk(note)).map((note) => note.id),
      );
      const gone = [...state.send.ticked].filter((id) => !known.has(id));
      for (const id of gone) state.send.ticked.delete(id);
      if (gone.length) showPrompt();
    }

    const beside = inMargin();
    document.body.classList.toggle("notes-margin", beside);
    if (!beside) margin.hide();
    allButton.hidden =
      state.tab !== "notes" || Boolean(state.send) || !state.file || code.isRendered();
    allButton.setAttribute("aria-pressed", String(listAll));
    code.placeComposer();
    const count = state.notes.length;
    $("note-count").textContent = state.send
      ? `${state.send.ticked.size} of ${offeredCount} selected`
      : count === 1
        ? "1 note"
        : `${count} notes`;
    renderSendBar();
    drawNoteDetail();

    // Notes that could not be read are not shown as none, nor as the last ones read.
    if (state.notesError) {
      drawnNotes = null;
      notesEl.replaceChildren(el("div", "empty", state.notesError));

      return;
    }

    if (count === 0 && !beside) {
      drawnNotes = null;
      notesEl.replaceChildren(emptyWords());

      return;
    }

    const live = runs.liveRuns();
    const liveIds = liveNoteIds(live);
    if (state.send) {
      // A resolved note is sent only once reopened (src/notes.rs, `resolve`), and an ask never.
      const offered = state.notes.filter((note) => !isResolved(note) && !isAsk(note));
      const cards = offered.map((note) => [note, cardOf(note, live, liveIds)]);
      const key = JSON.stringify(["send", cards.map(([, card]) => card)]);
      if (key === drawnNotes) {
        for (const box of notesEl.querySelectorAll("input.note-tick")) {
          box.checked = state.send.ticked.has(box.dataset.noteId);
        }

        return;
      }

      drawnNotes = key;

      // Drawn again with the keyboard where it was: a card, its tick or its ×.
      keepFocus(notesEl, () =>
        notesEl.replaceChildren(
          ...(state.send.warning ? [state.send.warning] : []),
          ...cards.map(([note, card]) => sendItem(note, card)),
        ),
      );

      return;
    }

    const cards = new Map(state.notes.map((note) => [note.id, cardOf(note, live, liveIds)]));
    const liveKey = live.map((run) => [run.id, run.status, planProgress(run)]);
    if (beside) {
      renderMargin(cards, liveKey);

      return;
    }

    const key = JSON.stringify([...cards.values(), ...liveKey]);
    if (key === drawnNotes) return;

    drawnNotes = key;

    const groups = groupNotes(state.notes, (note) => cards.get(note.id).status);
    const parts = [];
    if (groups.inRun.length && live.length) {
      // One run says how far it is; several, side by side, name themselves.
      const seenIds = new Set();
      const noteRuns = [];
      for (const note of groups.inRun) {
        const matched = live.find((run) => run.notes?.includes(note.id));
        if (matched && !seenIds.has(matched.id)) {
          seenIds.add(matched.id);
          noteRuns.push(matched);
        }
      }

      const shownRuns = noteRuns.length > 0 ? noteRuns : live;
      const progress = shownRuns.length === 1 ? planProgress(shownRuns[0]) : null;
      const title =
        shownRuns.length === 1
          ? `In ${shownRuns[0].id} · ${shownRuns[0].agent}`
          : `In ${shownRuns.map((run) => run.id).join(", ")}`;
      parts.push(
        groupHeader(title, progress ? `${progress.done} of ${progress.total} steps` : ""),
        ...groups.inRun.map((note) => noteItem(note, cards.get(note.id))),
      );
    }

    if (groups.open.length) {
      parts.push(
        groupHeader(`Open · ${groups.open.length}`, ""),
        ...groups.open.map((note) => noteItem(note, cards.get(note.id))),
      );
    }

    if (groups.done.length) {
      parts.push(
        groupHeader(`Done · ${groups.done.length}`, "Newest first"),
        ...groups.done.map((note) => noteItem(note, cards.get(note.id))),
      );
    }

    if (groups.resolved.length) {
      parts.push(
        groupHeader(`Resolved · ${groups.resolved.length}`, ""),
        ...groups.resolved.map((note) => noteItem(note, cards.get(note.id))),
      );
    }

    keepFocus(notesEl, () => notesEl.replaceChildren(...parts));
  }

  // The run a note's status comes from, or null (status.js, `runOf`).
  function runFor(note, live = runs.liveRuns()) {
    return runOf(note, { get: (id) => runs.byId(id) }, live);
  }

  // Everything a note's card shows, as plain data: two cards with equal data look the same. A
  // card is small, its status and the note in two lines at most, so the tray scans fast; what
  // the agent said and did is in the note's detail. The owner set this for every view on
  // 2026-11-23: compact cards, full information in the dialogs.
  function cardOf(note, live = runs.liveRuns(), liveIds = null) {
    const run = runFor(note, live);
    const status = noteStatus(note, run);
    return {
      id: note.id,
      place: shortPlace(note),
      fullPlace: fullPlace(note),
      body: note.body,
      outdated: note.anchor === "lost",
      status,
      // Named on its delete button, which is drawn again when it changes.
      deletes: workDeletedWith(note),
      sendable: canSendAlone() && !isResolved(note) && !isAsk(note) && !inLiveRun(note, liveIds),
    };
  }

  // Whether the arrow on a card sends its note now: fewer runs under way than a repository may
  // have (run-store.js, `MAX_LIVE`). A note whose lines moved can be sent too: the prompt
  // quotes the lines as they were (src/notes.rs, `prompt`), and an agent's edit is the usual
  // reason they moved.
  function canSendAlone() {
    return !runs.full();
  }

  function groupHeader(left, right) {
    const header = el("div", "note-group");
    header.append(el("span", "", left), el("span", "", right));
    return header;
  }

  // A note's card: its status, its place and id, and the note in two lines at most.
  function noteCard(card, onClick) {
    const button = el("button", `note ${card.status.kind}${card.outdated ? " outdated" : ""}`);
    button.type = "button";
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

  function noteItem(note, card) {
    const item = el("div", "note-item");
    const node = noteCard(card, () => openNote(note.id));
    node.dataset.focusKey = `card:${note.id}`;
    item.append(node);
    if (card.sendable) item.append(sendButton(note));
    item.append(deleteButton(item, note));

    return item;
  }

  // The arrow on a card: sends the note alone to the default agent, or with Shift opens the
  // send step with only it ticked (decided with the owner on 2026-11-23).
  function sendButton(note) {
    const button = el("button", "note-send", "↗");
    button.type = "button";
    button.setAttribute("aria-label", `Send note ${note.id} alone`);
    const agent = state.settings?.agent ? formatSlot(state.settings.agent) : "the agent";
    button.title = `Send ${note.id} to ${agent} now · Shift-click to see the prompt first`;
    button.dataset.focusKey = `send:${note.id}`;
    button.addEventListener("click", (event) => sendAlone(note, { review: event.shiftKey }));

    return button;
  }

  // A card of the send step: the same card, with its checkbox, and a click that ticks it.
  function sendItem(note, card = cardOf(note)) {
    const item = el("div", "note-item");
    const node = noteCard(card, () => toggleTick(note.id));
    node.dataset.focusKey = `card:${note.id}`;
    item.append(tickBox(note), node, deleteButton(item, note));

    return item;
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

  function toggleTick(id) {
    const nowTicked = !state.send.ticked.has(id);
    if (nowTicked) state.send.ticked.add(id);
    else state.send.ticked.delete(id);

    // Update the toggled checkbox, count, and send bar in place instead of rebuilding all cards.
    const box = notesEl.querySelector(`input.note-tick[data-note-id="${CSS.escape(id)}"]`);
    if (box) box.checked = nowTicked;
    const offeredCount = state.notes.filter((note) => !isResolved(note) && !isAsk(note)).length;
    $("note-count").textContent = `${state.send.ticked.size} of ${offeredCount} selected`;
    renderSendBar();
    showPrompt();
  }

  // The ×  on a note card. A note is the engineer's writing, so deleting takes two clicks: the
  // first turns the button into "Delete", the second deletes. Leaving the card undoes the first.
  function deleteButton(item, note) {
    const button = el("button", "note-delete", "×");
    button.type = "button";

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

  // ---- The send step ----------------------------------------------------------------------

  // The agent of this send, or the settings' agent.
  function chosenAgent() {
    return state.send?.agent ?? state.settings?.agent?.name ?? null;
  }

  // The notes ticked for the send, in the tray's order, which is the prompt's order.
  function tickedIds() {
    return state.notes.filter((note) => state.send.ticked.has(note.id)).map((note) => note.id);
  }

  // How many notes wait to be sent. One whose run has just started is still open (`inLiveRun`),
  // and waits for nothing more.
  function waiting() {
    const liveIds = liveNoteIds(runs.liveRuns());
    return state.notes.filter((note) => waitsToSend(note) && !inLiveRun(note, liveIds)).length;
  }

  let lastSendWords = null;
  function renderSendBar() {
    renderFocusPill();
    const open = waiting();
    const shown = state.projectOpen && !runs.full() && (state.send !== null || open > 0);
    sendBarEl.hidden = !shown;
    onSendChange();
    if (!shown) return;

    // In the send step the bar is one split button: the wide part sends and names the agent,
    // the narrow part chooses it (chosen with the owner on 2026-11-23 over a separate picker).
    const picker = $("agent-picker");
    picker.hidden = !state.send;
    sendBarEl.classList.toggle("split", Boolean(state.send));
    const button = $("send-button");
    const count = state.send ? tickedIds().length : open;
    const noun = count === 1 ? "1 note" : `${count} notes`;
    const agent = chosenAgent();
    const words = !state.send
      ? `Send ${noun}…`
      : agent
        ? `Send ${noun} to ${agent}`
        : "Choose an agent";
    if (words !== lastSendWords) {
      lastSendWords = words;
      button.replaceChildren(el("span", "send-words", words), el("kbd", "", "⌘⇧↵"));
    }

    button.disabled = Boolean(state.send) && agent !== null && (count === 0 || state.send.sending);
  }

  // Focus mode's pill (app.js, `toggleFocus`): the open notes' count and Send.
  let lastPillKey = null;
  function renderFocusPill() {
    const pill = $("focus-pill");
    const open = waiting();
    const full = runs.full();
    const key = `${open}|${full}`;
    if (key === lastPillKey) return;

    lastPillKey = key;
    pill.replaceChildren(open === 1 ? "1 open note" : `${open} open notes`);
    if (open > 0 && !full) pill.append(" · Send", el("kbd", "", "⌘⇧↵"));
    pill.disabled = open === 0 || full;
  }

  // Whether a run of this window under way carries `note`. A note is marked sent only once
  // its agent takes the turn, so until then it reads as open; sending it again would put it in
  // two threads at once, which the Rust process refuses.
  function inLiveRun(note, liveIds = null) {
    if (liveIds) return liveIds.has(note.id);
    return runs.liveRuns().some((run) => !run.review && run.notes.includes(note.id));
  }

  // The ids of the notes a send takes now (`sendable`), those in a run under way left out.
  function sendableNow() {
    const liveIds = liveNoteIds(runs.liveRuns());
    return sendable(state.notes.filter((note) => !inLiveRun(note, liveIds)));
  }

  // Opens the send step with `ids` ticked: the open notes not in a run under way, or the one
  // note of a Shift-click.
  function openSend(ids = sendableNow(), { preview = false } = {}) {
    if (!beforeSend()) return;

    state.send = { ticked: new Set(ids), agent: null, sending: false, preview, warning: null };
    showTab("notes");
    renderNotes();
    showPrompt();
  }

  function closeSend() {
    if (!state.send) return;

    state.send = null;
    previewEl.hidden = true;
    restoreHeader();
    renderNotes();
  }

  // Shows the prompt in place of the code, or the code again.
  function togglePreview() {
    if (!state.send) return;
    // The prompt covers the code, and with it a note begun since.
    if (!state.send.preview && !beforeSend()) return;

    state.send.preview = !state.send.preview;
    if (!state.send.preview) restoreHeader();
    renderSendBar();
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
      warn(null);
      previewEl.replaceChildren(el("div", "empty", "Tick the notes to send."));

      return;
    }

    const agent = chosenAgent();
    const agentParam = agent ? `&agent=${encodeURIComponent(agent)}` : "";
    let response;
    let reply;
    try {
      response = await fetch(`api/run/preview?notes=${ids.join(",")}${agentParam}`);
      reply = response.ok ? await response.json() : await response.text();
    } catch (error) {
      // No answer at all: say so rather than leave the last preview up as this one.
      response = { ok: false };
      reply = `The preview did not load: ${error?.message ?? error}`;
    }

    // A later tick, or the step closed, while this was in flight.
    if (request !== promptRequest || !state.send) return;

    if (!response.ok) {
      warn(null);
      previewEl.replaceChildren(el("div", "empty", reply));

      return;
    }

    warn(uncommittedWarning(reply));

    // The files linked after the text, as the Rust process links them: a folder note's folder
    // is named in the text only.
    const files = reply.files;
    const notes = ids.length === 1 ? "1 note" : `${ids.length} notes`;
    const fileCount = files.length === 1 ? "1 file" : `${files.length} files`;
    if (preview) $("file-meta").textContent = `${notes} · ${fileCount}`;
    const text = el("pre", "prompt-text");
    for (const line of promptLines(reply.prompt)) {
      text.append(el("span", `prompt-${line.kind}`, `${line.text}\n`));
    }

    const links = el("div", "prompt-links");
    links.append(el("span", "prompt-links-label", "Linked files"));
    for (const path of files) links.append(el("span", "prompt-link", path));
    previewEl.replaceChildren(text, ...(files.length ? [links] : []));
  }

  // Puts `warning` over the notes of the send step, or takes the one there away.
  function warn(warning) {
    notesEl.querySelector(":scope > .send-warning")?.remove();
    state.send.warning = warning;
    if (warning) notesEl.prepend(warning);
  }

  // What the send step says when the working tree has changes since the last commit: the
  // thread starts from that commit and does not see them, and a noted file among them may not
  // have the note's lines in the agent's copy (docs/design.md, "Threads"). Null when clean.
  function uncommittedWarning(reply) {
    if (reply.uncommitted === 0) return null;

    const warning = el("div", "send-warning");
    // `git status` failed: the tree is not known to be clean, so the step does not say it is.
    if (reply.uncommitted === null) {
      const unknown = `Could not check your working tree for uncommitted changes (${reply.uncommittedError}). The thread starts from the last commit.`;
      warning.append(el("div", "", unknown));

      return warning;
    }

    const changes = reply.uncommitted === 1 ? "1 change" : `${reply.uncommitted} changes`;
    warning.append(
      el(
        "div",
        "",
        `Your working tree has ${changes} since the last commit. The thread starts from that commit and does not see them.`,
      ),
    );
    if (reply.uncommittedNoted.length) {
      const noted = reply.uncommittedNoted.join(", ");
      warning.append(
        el(
          "div",
          "",
          `Changed among the noted files: ${noted}. The agent's copy may not have their notes' lines, or the file at all.`,
        ),
      );
    }

    return warning;
  }

  async function sendNotes() {
    const agent = chosenAgent();
    if (!state.send || state.send.sending || tickedIds().length === 0 || !agent) return;

    // This send step: the engineer may close it, and open another, while the request runs.
    // What follows touches only this one, never a later step with a request of its own.
    const send = state.send;
    send.sending = true;
    renderSendBar();

    // Send is usable again whatever happened, a request that never got an answer included.
    let started = false;
    try {
      started = await startRun(tickedIds(), agent);
    } catch (error) {
      showError(error?.message ?? error);
    } finally {
      send.sending = false;
      if (state.send === send) renderSendBar();
    }

    // A newer step is the engineer's next send: left as it is.
    if (!started || (state.send && state.send !== send)) return;

    closeSend();
    showTab("run");
  }

  // Sends `note` alone to the default agent, and stays on the notes: its card shows the run.
  // With `review`, or with no agent chosen yet, opens the send step with only it ticked.
  // The notes sent alone whose run has not been taken yet: a second click before the tray
  // knows of the run would send the note again, which the process refuses.
  const sendingAlone = new Set();
  async function sendAlone(note, { review }) {
    const agent = state.settings?.agent?.name;
    if (review || !agent) {
      openSend([note.id], { preview: review });

      return;
    }

    if (sendingAlone.has(note.id)) return;

    sendingAlone.add(note.id);
    try {
      if (await startRun([note.id], agent)) showTab("notes");
    } catch (error) {
      showError(error?.message ?? error);
    } finally {
      sendingAlone.delete(note.id);
    }
  }

  // Starts a run of `ids` with `agent`. Returns whether it started; a refusal is shown.
  async function startRun(ids, agent) {
    const body = JSON.stringify({ notes: ids, agent });
    const response = await fetch("api/run", { method: "POST", body });
    if (!response.ok) {
      showError(await response.text());

      return false;
    }

    await runs.sync();

    return true;
  }

  $("send-button").addEventListener("click", () => {
    if (!state.send) openSend();
    else if (chosenAgent()) sendNotes();
    else $("agent-picker").click();
  });

  // The agents turned on in the settings, to send this one run to; the settings' agent is the
  // default.
  $("agent-picker").addEventListener("click", (event) => {
    const { left, top } = event.currentTarget.getBoundingClientRect();
    const agents = state.settings?.enabledAgents ?? [];
    const actions = agents.map((name) => ({
      label: name,
      icon: agentLogoIcon(name),
      badge: quotaBadge?.(name) ?? null,
      detail: name === state.settings.agent?.name ? "default" : "",
      key: name === chosenAgent() ? "✓" : "",
      run: () => {
        if (!state.send) return;

        state.send.agent = name;
        renderSendBar();
        showPrompt();
      },
    }));
    actions.push({
      label: agents.length === 0 ? "Turn on an agent in Settings…" : "Agents in Settings…",
      separated: agents.length > 0,
      run: () => openSettings(),
    });
    menu.open(left, top, actions);
  });

  $("focus-pill").addEventListener("click", () => openSend());

  // ---- The tabs ---------------------------------------------------------------------------

  // Each tab's button, panel and part of the tray header, by element id.
  const TABS = {
    notes: { tab: "tab-notes", panel: "notes", header: "note-count" },
    run: { tab: "tab-run", panel: "run", header: "run-header" },
    memory: { tab: "tab-memory", panel: "memory", header: "memory-header" },
  };

  function showTab(tab) {
    state.tab = tab;

    // The send step belongs to the notes: another tab ends it, and the send bar hides.
    if (tab !== "notes") closeSend();
    for (const [name, ids] of Object.entries(TABS)) {
      const chosen = name === tab;
      const tabEl = $(ids.tab);
      tabEl.setAttribute("aria-selected", String(chosen));
      tabEl.tabIndex = chosen ? 0 : -1;
      $(ids.panel).hidden = !chosen;
      $(ids.header).hidden = !chosen;
    }

    renderNotes();
    onTab(tab);
  }

  $("tab-notes").addEventListener("click", () => showTab("notes"));
  $("tab-run").addEventListener("click", () => showTab("run"));
  $("tab-memory").addEventListener("click", () => showTab("memory"));
  const tabList = $("tab-notes").closest('[role="tablist"]');
  tabList?.addEventListener("keydown", (event) => {
    const visible = Object.entries(TABS).filter(([, ids]) => !$(ids.tab).hidden);
    if (visible.length === 0) return;

    const currentIdx = visible.findIndex(([name]) => name === state.tab);
    let nextIdx = -1;
    if (event.key === "ArrowRight") nextIdx = (currentIdx + 1) % visible.length;
    else if (event.key === "ArrowLeft")
      nextIdx = (currentIdx - 1 + visible.length) % visible.length;
    else if (event.key === "Home") nextIdx = 0;
    else if (event.key === "End") nextIdx = visible.length - 1;
    if (nextIdx === -1) return;

    event.preventDefault();
    const [nextName, nextIds] = visible[nextIdx];
    showTab(nextName);
    $(nextIds.tab).focus();
  });

  return {
    render: renderNotes,
    renderSendBar,
    runFor,
    cardOf,
    noteCard,
    canSendAlone,
    inLiveRun,
    openSend,
    closeSend,
    togglePreview,
    marginBox: () => (inMargin() ? notesEl.getBoundingClientRect() : null),
    sendNotes,
    sendAlone,
    showTab,
  };
}
