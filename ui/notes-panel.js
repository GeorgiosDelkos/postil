// Inline Open Notes queue & Margin Note inspector for the unified Work view.
// Supports filtering notes, inline editing (`⌘↵` save), code navigation, sending a note alone,
// resolving/reopening, remembering to team memory, and inspecting a linked run's response.

import {
  actOnSecondClick,
  el,
  focusUnlessTyping,
  isComposing,
  showToast,
  statusIcon,
} from "./dom.js";
import { fillInlineMarkdown, fillMarkdown } from "./markdown-view.js";
import { isMemoryId } from "./memory.js";
import { fullPlace } from "./note-place.js";
import { noteDetailDigest } from "./reviews-overview.js";
import {
  hasBeforeSnapshot,
  isAsk,
  isLive,
  isResolved,
  sentIn,
  statusLine,
  statusWord,
  toolMark,
  waitsToSend,
} from "./run.js";
import {
  agentSaid,
  changedFiles,
  fileStats,
  groupNotes,
  noteHistory,
  replyShown,
} from "./status.js";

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
  rememberNote,
  makeNoteFromAsk,
  sendNoteAlone,
  openSendInWorkspace,
  onError,
  onRedraw,
}) {
  // Inline note edit state: `{ noteId, text, original, saving } | null`
  let editing = null;
  let lastRunShown = null;
  let streamReply = null;

  function dropEditOfGoneNote() {
    if (editing && !state.notes.some((note) => note.id === editing.noteId)) {
      editing = null;
    }
  }

  function clearUnchangedEdit(exceptNoteId = null) {
    if (editing && editing.text === editing.original && editing.noteId !== exceptNoteId) {
      editing = null;
    }
  }

  function draftHolder() {
    dropEditOfGoneNote();
    if (editing?.text?.trim() && editing.text !== editing.original) {
      return { noteId: editing.noteId };
    }
    return null;
  }

  function guardEditDraft(action) {
    const holder = draftHolder();
    if (!holder) return false;
    showToast(`Save or cancel your edit of ${holder.noteId} before ${action}.`);
    selectNote(holder.noteId);
    return true;
  }

  function runShown(note, run) {
    if (!run) return null;
    const last = lastRunShown;
    if (last?.note === note && last.entries === run.entries && last.status === run.status) {
      return last.shown;
    }
    const said = agentSaid(run, note.id);
    const shown = {
      said,
      reply: !said && isAsk(note) ? replyShown(run).trim() : "",
      stats: fileStats(note, run),
      filesChanged: changedFiles(note, run),
      history: noteHistory(note, run).slice(-10),
      snapshot: hasBeforeSnapshot(run),
    };
    lastRunShown = { note, entries: run.entries, status: run.status, shown };
    return shown;
  }

  function listSignature() {
    const notes = state.notes;
    const liveRuns = runs.liveRuns();
    const cards = notes.map((n) => tray.cardOf(n, liveRuns));
    return JSON.stringify(["open-notes", runs.full(), state.projectOpen, notes, cards]);
  }

  function buildList() {
    const notes = state.notes;
    const liveRuns = runs.liveRuns();
    const cards = new Map(notes.map((n) => [n.id, tray.cardOf(n, liveRuns)]));
    const statusOf = (note) => cards.get(note.id).status;
    const groups = groupNotes(notes, statusOf);
    const sendableOpen = notes.filter(waitsToSend).length;

    const titleGroup = el("div", "runs-detail-title-group");
    titleGroup.append(
      statusIcon("open"),
      el("span", "hub-pane-title", "Open Notes"),
      el("span", "meta", `${sendableOpen} ready to send · ${notes.length} total`),
    );

    const actions = el("div", "runs-detail-actions");
    if (state.projectOpen && sendableOpen > 0 && !runs.full()) {
      const sendBtn = el(
        "button",
        "button primary",
        sendableOpen === 1 ? "Send 1 open…" : `Send ${sendableOpen} open…`,
      );
      sendBtn.type = "button";
      sendBtn.addEventListener("click", () => openSendInWorkspace());
      actions.append(sendBtn);
    }

    const sections = [];
    const appendGroup = (heading, items) => {
      if (!items.length) return;
      const sec = el("section", "runs-detail-section");
      sec.append(el("div", "hub-subhead", `${heading} (${items.length})`));
      const list = el("div", "runs-findings-list");
      for (const note of items) {
        const card = cards.get(note.id);
        const row = el("div", "reviews-note-row");
        const btn = el("button", "runs-card reviews-note-card");
        btn.type = "button";
        btn.dataset.focusKey = `open-note:${note.id}`;
        const top = el("div", "runs-card-top");
        const left = el("span", "runs-card-id-group");
        const said = card.outdated ? `${card.status.label} · outdated` : card.status.label;
        const statusEl = el("span", `note-status tone-${card.status.tone}`);
        statusEl.append(statusIcon(card.status.kind), said);
        left.append(statusEl);
        const right = el("span", "runs-card-right");
        right.append(el("span", "note-place", card.place), el("span", "note-id", note.id));
        top.append(left, right);
        btn.append(
          top,
          fillInlineMarkdown(el("div", "runs-card-title reviews-note-preview"), note.body, {
            files: false,
            links: false,
          }),
        );
        btn.addEventListener("click", () => selectNote(note.id));
        row.append(btn);

        if (card.sendable) {
          const quickBtn = el("button", "note-send reviews-quick-send", "↗");
          quickBtn.type = "button";
          quickBtn.title = `Send ${note.id} alone · Shift-click to preview prompt`;
          quickBtn.setAttribute("aria-label", `Send note ${note.id} alone`);
          quickBtn.addEventListener("click", (event) => {
            event.stopPropagation();
            if (guardEditDraft("sending it")) return;
            void sendNoteAlone(note, { review: event.shiftKey });
          });
          row.append(quickBtn);
        }
        list.append(row);
      }
      sec.append(list);
      sections.push(sec);
    };

    appendGroup("Open Notes", groups.open);
    appendGroup("In Run", groups.inRun);
    appendGroup("Done", groups.done);
    appendGroup("Resolved", groups.resolved);

    if (sections.length === 0) {
      sections.push(
        el(
          "div",
          "runs-detail-empty",
          "No margin notes yet. Select lines in Code and press c to write a note.",
        ),
      );
    }

    return { titleGroup, actions, sections };
  }

  function noteSignature(note) {
    dropEditOfGoneNote();
    const liveRuns = runs.liveRuns();
    const card = tray.cardOf(note, liveRuns);
    const run = tray.runFor(note);
    const isEditing = editing?.noteId === note.id;
    const shown = isEditing ? null : runShown(note, run);
    const rootId = sentIn(note);
    const threadBusy = !isMemoryId(note.memory) && Boolean(rootId && runs.threadLive(rootId));
    return {
      sig: noteDetailDigest({
        note,
        card,
        run,
        shown: shown && { ...shown, reply: shown.reply !== "" },
        isEditing,
        saving: isEditing ? editing.saving : false,
        threadBusy,
      }),
      card,
      run,
      shown,
      isEditing,
      threadBusy,
    };
  }

  function updateStream(note) {
    const run = tray.runFor(note);
    const shown = editing?.noteId === note.id ? null : runShown(note, run);
    if (shown) streamReply?.(shown.reply);
  }

  function buildNote(note, { card, run, shown, isEditing, threadBusy }) {
    streamReply = null;
    const titleGroup = el("div", "runs-detail-title-group");
    titleGroup.append(
      statusIcon(card.status.kind),
      el("span", "run-id", note.id),
      el("span", "hub-pane-title", fullPlace(note)),
      el("span", "runs-followup-badge", isAsk(note) ? "Question" : "Change"),
    );

    const actions = el("div", "runs-detail-actions");
    const openCodeBtn = el("button", "button", "Open in Code");
    openCodeBtn.type = "button";
    openCodeBtn.addEventListener("click", () => {
      if (guardEditDraft("opening in Code")) return;
      openNoteInCode(note);
    });
    actions.append(openCodeBtn);

    if (card.sendable) {
      const sendBtn = el("button", "button primary", "Send alone");
      sendBtn.type = "button";
      sendBtn.title = "Send now · Shift-click to preview prompt";
      sendBtn.addEventListener("click", (event) => {
        if (guardEditDraft("sending it")) return;
        void sendNoteAlone(note, { review: event.shiftKey });
      });
      actions.append(sendBtn);
    }

    if (!isResolved(note)) {
      const resBtn = el("button", "button", "Resolve");
      resBtn.type = "button";
      const askLive = isAsk(note) && isLive(run);
      resBtn.disabled = askLive;
      if (askLive) resBtn.title = "Wait for the answer to finish";
      resBtn.addEventListener("click", () => {
        if (guardEditDraft("resolving it")) return;
        void resolveNote(note);
      });
      actions.append(resBtn);
    } else {
      const reopenBtn = el("button", "button", "Reopen");
      reopenBtn.type = "button";
      reopenBtn.addEventListener("click", () => {
        if (guardEditDraft("reopening it")) return;
        void reopenNote(note);
      });
      actions.append(reopenBtn);
    }

    const sections = [];
    if (note.anchor === "lost") {
      sections.push(
        el(
          "div",
          "send-warning",
          "This note's original lines moved or changed since it was written. You can still send it or jump to its file.",
        ),
      );
    }

    if (note.snippet) {
      const snipSec = el("section", "runs-detail-section");
      snipSec.append(
        el("div", "hub-subhead", `Code Context · ${fullPlace(note)}`),
        el("pre", "run-code reviews-snippet", note.snippet),
      );
      sections.push(snipSec);
    }

    const bodySec = el("section", "runs-detail-section");
    const bodyHead = el("div", "reviews-section-bar");
    bodyHead.append(el("div", "hub-subhead", isAsk(note) ? "Question" : "Note"));
    const bodyBtns = el("div", "runs-detail-actions");
    if (!isEditing) {
      const editBtn = el("button", "button", "Edit");
      editBtn.type = "button";
      editBtn.addEventListener("click", () => {
        dropEditOfGoneNote();
        if (editing && editing.noteId !== note.id && editing.text !== editing.original) {
          showToast(`Save or cancel your edit of ${editing.noteId} first.`);
          selectNote(editing.noteId);
          return;
        }
        editing = { noteId: note.id, text: note.body, original: note.body, saving: false };
        onRedraw();
      });
      bodyBtns.append(editBtn);

      if (isAsk(note)) {
        const makeBtn = el("button", "button", "Make Change Note");
        makeBtn.type = "button";
        makeBtn.addEventListener("click", async () => {
          makeBtn.disabled = true;
          try {
            const problem = await makeNoteFromAsk(note);
            if (problem) onError(problem);
          } finally {
            makeBtn.disabled = false;
          }
        });
        bodyBtns.append(makeBtn);
      }

      const hasMemory = isMemoryId(note.memory);
      const memBtn = el("button", "button", hasMemory ? "View Memory" : "Remember");
      memBtn.type = "button";
      memBtn.disabled = Boolean(threadBusy);
      if (threadBusy) memBtn.title = "Wait for the run";
      memBtn.addEventListener("click", () => {
        if (hasMemory) openMemory(note.memory);
        else rememberNote(note);
      });
      bodyBtns.append(memBtn);

      const delBtn = el("button", "button", "Delete");
      delBtn.type = "button";
      actOnSecondClick(delBtn, {
        arm: () => {
          delBtn.textContent = "Confirm Delete";
        },
        disarm: () => {
          delBtn.textContent = "Delete";
        },
        act: () => void deleteNote(note),
      });
      bodyBtns.append(delBtn);
    }
    bodyHead.append(bodyBtns);
    bodySec.append(bodyHead);

    if (isEditing) {
      const editor = el("div", "reviews-note-editor");
      const textarea = el("textarea", "field");
      textarea.dataset.focusKey = `note-edit:${note.id}`;
      textarea.rows = 4;
      textarea.value = editing.text;
      textarea.disabled = editing.saving;
      textarea.addEventListener("input", () => {
        if (editing) editing.text = textarea.value;
      });
      const saveEdit = async () => {
        if (!editing) return;
        const nextBody = editing.text.trim();
        if (!nextBody || editing.saving) return;
        editing.saving = true;
        onRedraw();
        try {
          const saved = await editNote(note, nextBody);
          if (editing?.noteId === note.id) {
            if (saved) editing = null;
            else editing.saving = false;
          }
        } catch (error) {
          if (editing?.noteId === note.id) editing.saving = false;
          onError?.(String(error?.message ?? error));
        } finally {
          onRedraw();
        }
      };
      textarea.addEventListener("keydown", (event) => {
        if (isComposing(event) || !editing) return;
        if (event.key === "Enter" && event.metaKey) {
          event.preventDefault();
          void saveEdit();
        } else if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          if (editing.text.trim() && editing.text !== editing.original) {
            showToast("Save or cancel your edit of this note.");
            return;
          }
          editing = null;
          onRedraw();
        }
      });
      const editActions = el("div", "plan-gate-actions");
      const cancelBtn = el("button", "button", "Cancel");
      cancelBtn.type = "button";
      cancelBtn.disabled = editing.saving;
      cancelBtn.addEventListener("click", () => {
        editing = null;
        onRedraw();
      });
      const saveBtn = el("button", "button primary", editing.saving ? "Saving…" : "Save");
      saveBtn.type = "button";
      saveBtn.disabled = editing.saving;
      saveBtn.addEventListener("click", () => void saveEdit());
      editActions.append(cancelBtn, saveBtn);
      editor.append(textarea, editActions);
      bodySec.append(editor);
      queueMicrotask(() => focusUnlessTyping(textarea));
    } else {
      const bodyCard = el("div", "work-prose-card hub-prose reviews-note-body-card");
      fillMarkdown(bodyCard, note.body);
      bodySec.append(bodyCard);
    }
    sections.push(bodySec);

    if (run) {
      const runSec = el("section", "runs-detail-section runs-turn-section");
      const runHead = el("div", "reviews-section-bar");
      const runInfo = el("div", "runs-detail-title-group");
      runInfo.append(
        statusIcon(card.status.kind),
        el("span", "run-id", run.id),
        el("span", "runs-card-agent", run.agent),
        el("span", `run-entry-status tone-${statusLine(run).tone}`, statusWord(run)),
      );
      const runBtns = el("div", "runs-detail-actions");
      const openRunBtn = el("button", "button", "Open Run");
      openRunBtn.type = "button";
      openRunBtn.addEventListener("click", () => selectRunNode(run.id));
      runBtns.append(openRunBtn);
      if (hasBeforeSnapshot(run)) {
        const diffBtn = el("button", "button", "Walkthrough");
        diffBtn.type = "button";
        diffBtn.addEventListener("click", () => showChanges(run.id, run.id));
        runBtns.append(diffBtn);
      }
      runHead.append(runInfo, runBtns);
      runSec.append(runHead);

      const { said, reply, stats, filesChanged, history } = shown ?? runShown(note, run);
      if (said) {
        const saidCard = el("div", "work-prose-card hub-prose runs-followup-prompt");
        fillMarkdown(saidCard, said);
        runSec.append(saidCard);
      } else if (reply) {
        const prose = el("div", "work-prose-card hub-prose run-message");
        fillMarkdown(prose, reply);
        runSec.append(prose);
        streamReply = (now) => {
          if (prose.isConnected) fillMarkdown(prose, now);
        };
      }
      if (stats) {
        runSec.append(el("div", "meta", `Changes on target: +${stats.added} −${stats.removed}`));
      }
      if (filesChanged.length > 0) {
        const list = el("div", "runs-notes-row");
        for (const f of filesChanged) {
          const chip = el("button", "runs-note-chip");
          chip.type = "button";
          chip.append(el("span", "", f.path), el("span", "meta", `+${f.added} −${f.removed}`));
          chip.addEventListener("click", () => openFileAtLine(f.path, null));
          list.append(chip);
        }
        runSec.append(list);
      }
      if (history.length > 0) {
        const list = el("div", "runs-tool-list");
        for (const step of history) {
          const row = el("div", "runs-check-row");
          if (step.kind === "tool") {
            row.append(
              el("span", `tool-state ${step.state}`, toolMark(step)),
              el("span", "runs-tool-verb", step.verb),
              el("span", "runs-tool-target", step.target),
            );
          } else {
            row.append(
              statusIcon(step.status === "completed" ? "resolved" : "pending"),
              el("span", "", step.text),
            );
          }
          list.append(row);
        }
        runSec.append(list);
      }
      sections.push(runSec);
    }

    return { titleGroup, actions, sections };
  }

  return {
    listSignature,
    buildList,
    noteSignature,
    updateStream,
    buildNote,
    draftHolder,
    clearUnchangedEdit,
  };
}
