// The sheet over the Hub that answers, in place, what waits for the engineer in a repository
// that is not open (issue #302, decided with the owner on 2026-12-20): a run's permission
// request or question, with the same card and form the open project's pages draw, and a
// pipeline's plan at its gate, to approve or send back. Each answer goes to the repository's
// runner, open or kept in the background, addressed by the repository and the run's or the
// pipeline's id (`repoRoute`); the server refuses any repository neither open nor followed.
// What Postil answers itself, or refuses (auto_answer, a read-only stage's edits, a pipeline's
// merge and push), never reaches the page, so never this sheet either. Switching to the
// repository stays at its foot, never needed. A plan shows here what the open project's gate
// shows, and is discarded here as there (issue #308): deciding in place is never deciding on
// less.

import { confirmPill, pill } from "./cockpit-parts.js";
import { permissionCard } from "./dialog-parts.js";
import { el, errorText, isComposing } from "./dom.js";
import { confirmOf } from "./confirm-keys.js";
import { repoRoute } from "./hub.js";
import { gateButtons, gateEditor, gateForm } from "./hub-answer-gate.js";
import { beginLaneEdit, isLaneEditDirty, isLaneEditStale } from "./plan-editor.js";
import { keptQuestion } from "./question-form.js";
import { foldRun } from "./run-fold.js";
import { isLive, openPermission, permissionKey, permissionKeys } from "./run.js";
import { ACT_THERE } from "./runs-view-parts.js";
import { sheet } from "./sheet.js";

// What waits in run `run` (`GET api/run`, src/run/log.rs `RunView`) for the engineer: its open
// permission request, else null, and whether it asks a question. A run no longer live waits
// for nothing.
export function waitingIn(run) {
  if (!isLive(run)) return { permission: null, asks: false };

  const items = foldRun(run.entries ?? []).items;
  const permission = openPermission(items);
  const asks = items.some((item) => item.type === "question" && item.answer === undefined);

  return { permission, asks };
}

// What the Hub's latest read (`items`, `api/hub`) says of what sheet target `target` shows: a
// mark that changes when what waits there changes (answered elsewhere, timed out, asked anew),
// and whether it still waits. Null when the Hub holds no item of its pipeline: nothing to go by.
export function waitMark(target, items) {
  const item = (items ?? []).find(
    (it) => it?.repoPath === target?.repoPath && it.pipeline?.id === target?.pipelineId,
  );
  const pipe = item?.pipeline;
  if (!pipe) return null;

  if (target.kind === "gate") {
    return { mark: String(pipe.status), waits: pipe.status === "awaitingGate" };
  }

  const waiting = pipe.waiting ?? null;

  return {
    mark: JSON.stringify(waiting),
    waits: Boolean(waiting) && waiting.runId === target.runId,
  };
}

// `dialogEl` becomes the sheet. `onSwitch(repoPath, pipelineId, runId)` opens the repository,
// `onAnswered(text)` follows an answer taken (the Hub reads itself again and says so),
// `onError(text)` says what failed, and `focusBack()` finds where the focus goes when the
// button that opened the sheet is gone (the Hub drew its item again meanwhile).
export function answerSheet({ dialogEl, onSwitch, onAnswered, onError, focusBack = () => {} }) {
  let target = null;
  let opener = null;

  // The open permission request drawn, for its keys, and the question's form, kept while the
  // question stays the same so a redraw keeps what was typed.
  let permission = null;
  let asking = null;

  // What an answer is on its way to, by its key (`keyOf`): a second press must not send another
  // there, and what waits elsewhere can be answered meanwhile.
  const sending = new Set();
  const keyOf = ({ kind, repoPath, pipelineId, runId }) =>
    JSON.stringify([kind, repoPath, pipelineId, runId]);
  const isSending = () => target !== null && sending.has(keyOf(target));

  // The plans being changed by hand, by what the sheet shows (`keyOf`): each
  // `{ edit, form, target }`, `form` the gate it was begun from. Closed, the sheet keeps one that
  // something was typed in.
  const edits = new Map();
  const written = () => [...edits.values()].find(({ edit }) => isLaneEditDirty(edit)) ?? null;

  // What the Hub last said waits there (`waitMark`), to read it again once that changes.
  let seen = null;

  // Turns to `what`, or to nothing, with nothing drawn or read of it yet.
  function show(what) {
    target = what;
    permission = null;
    asking = null;
    seen = null;
  }

  const panel = sheet({
    dialogEl,
    title: "Waits for you",
    onClose: () => {
      const back = opener;
      opener = null;
      for (const [key, { edit }] of edits) if (!isLaneEditDirty(edit)) edits.delete(key);
      show(null);
      if (back?.isConnected) back.focus();
      else focusBack();
    },
  });
  dialogEl.classList.add("hub-answer");

  dialogEl.addEventListener("keydown", (event) => {
    // Cmd-Enter sends the question's answer wherever the focus is in the sheet, as its hint
    // says: a click on a choice may leave the focus on the dialog, outside the form, whose
    // own Cmd-Enter stops here (#361).
    if (asking?.form.isConnected && event.key === "Enter" && event.metaKey && !isComposing(event)) {
      event.preventDefault();
      asking.form.requestSubmit();

      return;
    }

    if (!permission || isSending() || isComposing(event)) return;
    // As the open project's pages: no key answers while the engineer types, the question's
    // fields included.
    if (event.target?.matches?.("input, textarea, select, [contenteditable]")) return;

    const key = permissionKey(event);
    const option = key ? permissionKeys(permission.request.options).get(key) : undefined;
    if (option === undefined) return;

    event.preventDefault();
    void answerPermission(permission.run.id, permission.request.request, option);
  });

  function foot(extra = []) {
    const parts = [];
    if (target && onSwitch) {
      const { repoPath, repoName, pipelineId, runId } = target;
      const go = pill(`Switch to ${repoName}`, () => {
        panel.close();
        onSwitch(repoPath, pipelineId, runId ?? null);
      });
      go.title = `Open ${repoName} and follow the run there`;
      parts.push(go);
    }
    panel.foot.replaceChildren(...parts, ...extra);
  }

  function say(text, tone = null) {
    const note = el("p", "sheet-note hub-answer-note", text);
    if (tone) note.classList.add(`tone-${tone}`);
    panel.body.replaceChildren(note);
  }

  // Posts `body` to `route`, addressed to the repository (`?repo=`) unless the body names it,
  // as a gate's discard does (`addressed`).
  async function post(route, body, { addressed = true } = {}) {
    const response = await fetch(addressed ? repoRoute(route, target.repoPath) : route, {
      method: "POST",
      body: JSON.stringify(body),
    });
    if (!response.ok) throw new Error(await response.text());
    return response;
  }

  // Sends an answer once; on success the sheet closes and the Hub is told, on failure the
  // reason is said and what waits is read again. Resolves to whether it was taken.
  async function send(route, body, done, options = {}) {
    if (!target || isSending()) return false;

    const shown = target;
    const key = keyOf(shown);
    // Closed and opened again on the same meanwhile, the sheet may show what was just answered.
    const readAgain = () => {
      if (target && target !== shown && keyOf(target) === key) void reload();
    };
    sending.add(key);
    try {
      await post(route, body, options);
      if (target === shown) panel.close();
      onAnswered(done);

      return true;
    } catch (error) {
      onError(errorText(error));
      if (target === shown) void reload({ focus: true });

      return false;
    } finally {
      sending.delete(key);
      readAgain();
    }
  }

  const answerPermission = (runId, request, option) =>
    send(
      "api/run/permission",
      { run: runId, request, option },
      `Answered ${runId} in ${target?.repoName}`,
    );
  const answerQuestion = (runId, request, content) =>
    send(
      "api/run/question",
      { run: runId, request, content },
      `Answered ${runId} in ${target?.repoName}`,
    );

  // Stops run `runId` there, as its Stop does in the open project (issue #340).
  const stopRun = (runId) =>
    send("api/run/cancel", { run: runId }, `Stopping ${runId} in ${target?.repoName}`);

  // The Stop of live run `run`, asking once more: nothing brings back what its agent was doing.
  function stopButton(run) {
    if (!isLive(run) || !target) return [];

    const stop = confirmPill("Stop", () => void stopRun(run.id), {
      ...confirmOf.runStop(target.repoPath, run.id),
      key: `hub-answer-stop:${run.id}`,
      icon: "close",
    });
    stop.classList.add("hub-answer-stop");

    return [stop];
  }

  // Puts the focus on `node` when asked to, or when a redraw took it away from the sheet.
  function focusOn(node, asked) {
    const active = document.activeElement;
    const lost = !active || active === document.body || !dialogEl.contains(active);
    if (asked || lost) (node ?? dialogEl.querySelector(".sheet-head button"))?.focus();
  }

  // Says `text` in place of what waited, over `buttons`: no key answers what is not shown.
  function sayOnly(text, { tone = null, buttons = [], focus }) {
    permission = null;
    say(text, tone);
    foot(buttons);
    focusOn(null, focus);
  }

  function drawRun(run, focus) {
    const { permission: open } = waitingIn(run);
    const parts = [];
    permission = open ? { run, request: open } : null;
    if (open) {
      const label = `Permission · ${run.id} · ${run.agent ?? ""}`.trim();
      const card = permissionCard(run, open, answerPermission, label);
      card.classList.add("hub-answer-card");
      parts.push(card);
    }

    asking = keptQuestion(asking, run, answerQuestion);
    if (asking) parts.push(asking.form);
    if (parts.length === 0) {
      sayOnly("Nothing waits for an answer here any more.", { buttons: stopButton(run), focus });

      return;
    }

    panel.body.replaceChildren(...parts);
    foot(stopButton(run));
    const first =
      panel.body.querySelector("button.primary") ??
      panel.body.querySelector("input, textarea, select, button");
    focusOn(first, focus);
  }

  // Draws the gate of `pipe`, or its plan while it is being changed by hand. `form` is the form
  // drawn before an edit of its plan.
  function drawGate(pipe, focus, form = null) {
    permission = null;
    asking = null;
    if (pipe?.status !== "awaitingGate") {
      edits.delete(keyOf(target));
      sayOnly("The plan waits no more: it was approved, sent back or discarded.", { focus });

      return;
    }

    // Only the window that holds the plan can answer it.
    if (pipe.inOtherWindow) {
      edits.delete(keyOf(target));
      sayOnly(ACT_THERE, { focus });

      return;
    }

    const kept = edits.get(keyOf(target));
    if (kept) {
      drawEditor(pipe, kept);

      return;
    }

    const drawn = gateForm(pipe, `${dialogEl.id}-say`, target.repoPath, form);
    panel.body.replaceChildren(...drawn.parts);
    const { discard, revise, approve } = gateButtons(pipe, drawn, target, send);
    const begin = () => {
      const kept = { edit: beginLaneEdit(pipe), form: drawn, target };
      edits.set(keyOf(target), kept);
      drawEditor(pipe, kept);
    };
    const edit = pill("Edit the plan", begin, { icon: "note" });
    foot([discard, ...(pipe.plan ? [edit] : []), revise, approve]);
    focusOn(approve, focus);
  }

  // The plan of `pipe` to change by hand, in place of its gate, as `kept` has it. Refused, the gate
  // is read again, which says so when the plan is another by now.
  function drawEditor(pipe, kept) {
    const key = keyOf(target);
    const isShown = () => target !== null && keyOf(target) === key;
    const save = async (body) => {
      try {
        const response = await post("api/lane/plan/edit", body);
        const edited = await response.json();
        edits.delete(key);
        if (isShown()) drawGate(edited, true, kept.form);

        return true;
      } catch (error) {
        onError(errorText(error));
        if (isShown()) void reload({ focus: true });

        return false;
      }
    };
    const cancel = () => {
      edits.delete(key);
      // The ticks are of the judgment of the plan the edit began from.
      const isSame = !isLaneEditStale(kept.edit, pipe);
      drawGate(pipe, true, { ...kept.form, checked: isSame ? kept.form.checked : null });
    };

    const editor = gateEditor(pipe, kept.edit, { save, cancel });
    panel.body.replaceChildren(...editor.parts);
    foot(editor.buttons);
    focusOn(panel.body.querySelector(".field"), true);
  }

  // Reads what waits again and draws it. `focus`: put the focus on its first control, as when
  // the sheet opens; else it stays where it is, unless the redraw took it.
  async function reload({ focus = false } = {}) {
    const shown = target;
    if (!shown) return;

    const atGate = shown.kind === "gate";
    const route = atGate ? "api/pipelines" : `api/run?id=${encodeURIComponent(shown.runId)}`;
    try {
      const response = await fetch(repoRoute(route, shown.repoPath));
      if (!response.ok) throw new Error(await response.text());

      const read = await response.json();
      if (target !== shown) return;

      if (atGate) {
        const list = Array.isArray(read) ? read : [];
        drawGate(
          list.find((pipe) => pipe.id === shown.pipelineId),
          focus,
        );
      } else {
        drawRun(read, focus);
      }
    } catch (error) {
      if (target !== shown) return;

      // What cannot be read cannot be saved to either: an edit kept is not to hold a quit for good.
      const drop = pill("Drop your edit of the plan", () => {
        edits.delete(keyOf(shown));
        panel.close();
      });
      const buttons = edits.has(keyOf(shown)) ? [drop] : [];
      sayOnly(errorText(error), { tone: "fail", buttons, focus });
    }
  }

  // The Hub read itself again (`items`, its items): what the sheet shows is read again once
  // what waits there changed, answered in another window or timed out, say, so the sheet never
  // offers what no longer waits. A plan still at its gate is left as it is, with what was
  // typed for it.
  function sync(items) {
    if (!target || isSending()) return;

    const now = waitMark(target, items);
    if (!now || now.mark === seen?.mark) return;

    const first = seen === null;
    seen = now;

    // The sheet read what waits itself when it opened: the Hub's first word after it only
    // matters when it says nothing waits.
    if (first && now.waits) return;
    if (target.kind === "gate" && now.waits) return;

    void reload();
  }

  // Opens the sheet on `what`: `{ kind: "request", repoPath, repoName, pipelineId, runId }` for
  // a run that waits, or `{ kind: "gate", repoPath, repoName, pipelineId }` for a plan at its
  // gate. `from` is the button that opened it, which gets the focus back.
  async function open(what, from = null) {
    const active = document.activeElement;
    opener = from ?? (active && active !== document.body ? active : null);
    show(what);
    panel.heading.textContent =
      what.kind === "gate"
        ? `The plan waits in ${what.repoName}`
        : `Waits for your answer in ${what.repoName}`;
    say("Reading…");
    foot();
    panel.open();

    // The focus is in the sheet from the start: its close button, until what waits is drawn.
    dialogEl.querySelector(".sheet-head button")?.focus();
    await reload({ focus: true });
  }

  return {
    open,
    sync,
    close: () => panel.close(),
    isOpen: () => panel.isOpen(),
    // Whether a plan is changed by hand and not saved; `revealDraft` opens the sheet on it.
    hasDraft: () => written() !== null,
    revealDraft: () => void open(written().target),
  };
}
