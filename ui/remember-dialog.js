// The Remember dialog (docs/review-assist.md, "Postil writes memory"): the agent's draft of a
// team memory from a note, which the engineer edits and saves. It is a `<dialog>` of its own, so
// a memory opened from "Already recorded?" shows over it and closes back to the draft.

import { dialogHeader, dialogSection } from "./dialog-parts.js";
import { attachDictation } from "./dictation.js";
import { el, isComposing, plainButton, postilCheckbox } from "./dom.js";
import { recallView } from "./memory-tab.js";
import {
  MEMORY_WRITE_LIMIT,
  NOTE_TYPES,
  checkMemoryDraft,
  isNearDuplicateError,
  pollMemory,
  replyProblem,
  utf8Length,
} from "./memory.js";
import { followDraft, startDraft, stopRun } from "./remember-draft.js";
import { showError, showToast } from "./toast.js";

// How long the summary rests before its duplicate check runs, in ms. Arbitrary: a pause
// between words, so typing a summary asks once, not once per key.
const RECALL_PAUSE_MS = 300;

// From how many UTF-8 bytes the body's size shows beside it: three quarters of what a Save
// sends, so the count appears before the limit is near.
const COUNT_FROM = (MEMORY_WRITE_LIMIT * 3) / 4;

// `dialogEl` is the Remember `<dialog>`. `memoryRepo()` gives the repository's name in team
// memory, or null when it has none (no origin remote); `openMemory(id)` opens a memory's
// dialog; `onDraftStarted()` says a draft run started, which the runs follow; `onSaved(reply)`
// follows a Save, with what hippius-mem wrote. `open({ note, where, path, body })` drafts from
// note `note` (`where` names it in the header, `path` is the file the memory can show beside in
// the code, or null, and `body` is its text, what the dialog falls back to when the draft cannot
// even start).
export function rememberDialog(dialogEl, { memoryRepo, openMemory, onDraftStarted, onSaved }) {
  // The dialog while open: what it drafts from, the draft run while it runs, the form once
  // there is one, and what stops its asks (`stops`). Null while closed.
  let shown = null;

  // Ends what `closed` had going: its asks, and a draft run still running, stopped as Stop
  // would. A Save under way is left to finish: the server writes the memory all the same, and
  // its answer still says how it went (`save`).
  function release(closed) {
    for (const stop of closed.stops.values()) stop();
    if (closed.draftRun) stopRun(closed.draftRun);
  }

  dialogEl.addEventListener("close", () => {
    // `close` fires a task after `close()`: when `open` closed the dialog to show it again,
    // it has released the old draft itself, and `shown` is the new one.
    if (!shown || dialogEl.open) return;

    release(shown);
    shown = null;
  });

  // Escape and the close button keep a memory the engineer typed in, as quitting does: the form
  // says why, and Cancel lets it go. One the agent drafted and nobody touched goes.
  const holdEdited = () => Boolean(shown?.form?.edited) && holdDraft("closing");
  dialogEl.addEventListener("cancel", (event) => {
    if (holdEdited()) event.preventDefault();
  });
  dialogEl.addEventListener("keydown", (event) => {
    // An input method's ⌘↵ picks its candidate: the text is not yet what was typed.
    if (isComposing(event)) return;

    if (event.key === "Enter" && event.metaKey && shown?.form) {
      event.preventDefault();
      save(false);
    }
  });

  function open({ note, where, path = null, body }) {
    if (shown) release(shown);
    if (dialogEl.open) dialogEl.close();
    shown = { note, where, path, body, draftRun: null, form: null, stops: new Map() };
    const drafting = shown;
    dialogEl.replaceChildren(
      header(where),
      bodyPart(el("div", "note-dialog-said muted remember-drafting", "Drafting from the thread…")),
    );
    if (!dialogEl.open) {
      dialogEl.showModal();
      dialogEl.focus();
    }

    void draftFrom(drafting);
  }

  // Opens the form with the draft once it is in, or with the note's text and why there is none.
  async function draftFrom(drafting) {
    const reply = await startDraft(drafting.note);
    if (shown !== drafting) {
      // Closed before the draft's start was answered: its run is stopped, as on a close after.
      if (reply.kind === "run") stopRun(reply.run);

      return;
    }

    if (reply.kind === "fallback") return edit({ body: reply.body });
    if (reply.kind === "error") {
      return edit({ body: drafting.body, notice: `No draft: ${reply.error}` });
    }

    drafting.draftRun = reply.run;
    onDraftStarted();
    const stop = followDraft(reply.run, (draft) => {
      drafting.stops.delete("draft");
      drafting.draftRun = null;
      if (draft.state === "ready") edit(draft);
      else edit({ body: reply.fallback, notice: `No draft: ${draft.problem}` });
    });
    drafting.stops.set("draft", stop);
  }

  // Opens the form with `summary` and `body`, and `notice` above it when there is no draft.
  function edit({ summary = "", body, notice = null }) {
    const repo = memoryRepo();
    const form = {
      typeEl: select(
        "remember-type",
        "Type",
        NOTE_TYPES.map((type) => [type, type]),
      ),
      scopeEl: select("remember-scope", "Scope", [
        ["repo", repo ? `This repository (${repo})` : "This repository"],
        ["global", "The whole team"],
      ]),
      tie: shown.path ? tieBox(shown.path) : null,
      summaryEl: el("input", "field remember-summary"),
      bodyEl: el("textarea", "field remember-body"),
      countEl: el("span", "meta remember-count"),
      checkEl: el("div", "remember-check"),
      whyEl: el("span", "note-dialog-why"),
      saveEl: plainButton("button primary tone-memory remember-save"),
      anywayEl: plainButton("button remember-anyway", "Save anyway"),
      saving: false,
      edited: false,
    };
    shown.form = form;
    form.typeEl.control.value = "gotcha";
    // No origin remote: the repository has no name in team memory to write it under.
    form.scopeEl.control.value = repo ? "repo" : "global";
    form.scopeEl.options[0].disabled = !repo;
    form.scopeEl.control.addEventListener("change", showTie);
    showTie();
    form.summaryEl.value = summary;
    form.summaryEl.setAttribute("aria-label", "Summary");
    form.summaryEl.placeholder = "One line, with the words a teammate would search for";
    form.bodyEl.value = body;
    form.bodyEl.rows = 8;
    form.bodyEl.setAttribute("aria-label", "The memory");
    form.saveEl.append("Save", el("kbd", "", "⌘↵"));
    form.saveEl.addEventListener("click", () => save(false));
    form.anywayEl.hidden = true;
    form.anywayEl.title = "hippius-mem holds a memory with a summary like this one";
    form.anywayEl.addEventListener("click", () => save(true));
    form.summaryEl.addEventListener("input", () => {
      form.edited = true;
      // Save anyway was offered for the summary hippius-mem refused: another is checked again.
      form.anywayEl.hidden = true;
      checkLater();
    });
    form.bodyEl.addEventListener("input", () => {
      form.edited = true;
      count();
    });
    count();

    const main = bodyPart();
    if (notice) main.append(el("div", "run-notice", notice));
    const summaryRow = el("div", "dictation-field");
    summaryRow.append(form.summaryEl, attachDictation(form.summaryEl).button);
    const bodyLabel = el("div", "note-dialog-label");
    bodyLabel.append(el("span", "", "Memory"), form.countEl);
    const bodyRow = el("div", "dictation-field");
    bodyRow.append(form.bodyEl, attachDictation(form.bodyEl).button);
    const memory = el("section", "note-dialog-section");
    memory.append(bodyLabel, bodyRow);
    const fields = el("div", "remember-fields");
    fields.append(form.typeEl.label, form.scopeEl.label);
    main.append(
      dialogSection("Already recorded?", form.checkEl),
      fields,
      ...(form.tie ? [form.tie.label] : []),
      dialogSection("Summary", summaryRow),
      memory,
      el("div", "note-dialog-said muted", "Sent as shown above."),
    );
    const cancel = plainButton("button", "Cancel");
    cancel.addEventListener("click", () => dialogEl.close());
    const foot = el("footer", "note-dialog-footer");
    foot.append(el("span", "spacer"), form.whyEl, cancel, form.anywayEl, form.saveEl);
    dialogEl.replaceChildren(header(shown.where), main, foot);
    checkNow();
    form.summaryEl.focus();
  }

  // The whole team's memory names no repository, so it is tied to no file.
  function showTie() {
    const { tie, scopeEl } = shown.form;
    if (tie) tie.label.hidden = scopeEl.control.value !== "repo";
  }

  // The body's size, shown once it nears what a Save sends.
  function count() {
    const { bodyEl, countEl } = shown.form;
    const bytes = utf8Length(bodyEl.value);
    countEl.textContent = bytes >= COUNT_FROM ? `${bytes} / ${MEMORY_WRITE_LIMIT} bytes` : "";
    countEl.classList.toggle("failed", bytes > MEMORY_WRITE_LIMIT);
  }

  function checkLater() {
    shown.stops.get("check")?.();
    const timer = setTimeout(checkNow, RECALL_PAUSE_MS);
    shown.stops.set("check", () => clearTimeout(timer));
    shown.form.checkEl.replaceChildren();
  }

  // The duplicate check: a recall of the summary, drawn above the form. One that cannot run
  // says so and leaves Save as it was.
  function checkNow() {
    const form = shown.form;
    shown.stops.get("check")?.();
    shown.stops.delete("check");
    const summary = form.summaryEl.value;
    if (!summary.trim()) {
      form.checkEl.replaceChildren(el("div", "empty", "A summary is checked once written."));

      return;
    }

    const stop = pollMemory(`api/memory/recall?text=${encodeURIComponent(summary)}`, {
      onReply: (reply) => {
        if (reply.state === "pending" || reply.state === "ready") {
          form.checkEl.replaceChildren(
            ...recallView(reply, { nothing: "Nothing like it is recorded.", openMemory }),
          );

          return;
        }

        const reason = (replyProblem(reply) ?? "unexpected reply").replace(/\.$/, "");
        form.checkEl.replaceChildren(el("div", "empty", `Check did not run: ${reason}.`));
      },
    });
    shown.stops.set("check", stop);
  }

  // Saves the text as the form shows it, unchanged; `force` when hippius-mem refused the
  // summary as a near-duplicate and the engineer saves anyway. Ignored while a Save runs, so
  // two clicks write once.
  function save(force) {
    const form = shown?.form;
    if (!form || form.saving) return;

    const draft = {
      summary: form.summaryEl.value,
      body: form.bodyEl.value,
      scope: form.scopeEl.control.value,
    };
    const problem = checkMemoryDraft({ ...draft, memoryRepo: memoryRepo() });
    if (problem) return say(problem);

    const request = { ...draft, noteType: form.typeEl.control.value };
    if (shown.note) request.note = shown.note;
    if (form.tie?.box.checked && draft.scope === "repo") request.path = shown.path;
    if (force) request.force = true;
    setSaving(form, true);
    say("Saving…", false);
    const saving = shown;
    pollMemory("api/memory/remember", {
      method: "POST",
      body: JSON.stringify(request),
      onReply: (reply) => {
        if (reply.state === "pending") return;

        // Closed, or another draft opened, since: the outcome still counts, said in a toast.
        if (shown !== saving) {
          if (reply.state === "ready") {
            showToast("Saved to team memory.");
            onSaved(reply);
          } else {
            showError(`Memory not saved: ${replyProblem(reply)}`);
          }

          return;
        }

        setSaving(form, false);
        if (reply.state === "ready") {
          dialogEl.close();
          onSaved(reply);

          return;
        }

        const error = replyProblem(reply);
        form.anywayEl.hidden = !isNearDuplicateError(error);
        say(`Not saved: ${error}`);
      },
    });
  }

  // While `form` is saved nothing in it can be changed: what is saved is what they show.
  function setSaving(form, saving) {
    form.saving = saving;
    form.saveEl.disabled = saving;
    form.anywayEl.disabled = saving;
    form.typeEl.control.disabled = saving;
    form.scopeEl.control.disabled = saving;
    if (form.tie) form.tie.box.disabled = saving;
    form.summaryEl.readOnly = saving;
    form.bodyEl.readOnly = saving;
  }

  function say(text, failed = true) {
    const { whyEl } = shown.form;
    whyEl.textContent = text;
    whyEl.classList.toggle("failed", failed);
  }

  // When the dialog holds text the engineer may want, says so, focuses it, and returns true:
  // what would end the page (`action`, "quitting") waits for the engineer.
  function holdDraft(action) {
    const form = shown?.form;
    if (!dialogEl.open || !form) return false;
    if (!form.edited && !form.summaryEl.value.trim() && !form.bodyEl.value.trim()) return false;

    say(`Save or cancel this memory before ${action}.`);
    form.summaryEl.focus();

    return true;
  }

  function header(where) {
    return dialogHeader({
      title: "Remember",
      titleId: "remember-dialog-title",
      where,
      onClose: () => {
        if (!holdEdited()) dialogEl.close();
      },
    });
  }

  return { open, holdDraft, isOpen: () => dialogEl.open };
}

function bodyPart(...children) {
  const main = el("div", "note-dialog-body");
  main.append(...children);

  return main;
}

// The box that ties the memory to the file at `path`, ticked: `{ label, box }`.
function tieBox(path) {
  const label = el("label", "remember-tie");
  const box = postilCheckbox({
    checked: true,
    title: "On the line of the function or type the summary names, or in the file's header",
  });
  label.append(box, el("span", "", `Show beside the code of ${path}`));

  return { label, box };
}

// A labelled `<select>` of `choices`, `[value, text]` each: `{ label, control, options }`.
function select(className, text, choices) {
  const label = el("label", `remember-field ${className}`);
  const control = el("select", "field");
  const options = choices.map(([value, words]) => {
    const option = el("option", "", words);
    option.value = value;

    return option;
  });
  control.append(...options);
  label.append(el("span", "", text), control);

  return { label, control, options };
}
