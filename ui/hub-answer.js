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

import { confirmPill, holdButton, pill } from "./cockpit-parts.js";
import { permissionCard } from "./dialog-parts.js";
import { el, isComposing } from "./dom.js";
import { showToast } from "./toast.js";
import { confirmOf } from "./confirm-keys.js";
import { repoRoute } from "./hub.js";
import { fillInlineMarkdown, markdownView } from "./markdown-view.js";
import { keptQuestion } from "./question-form.js";
import { foldRun } from "./run-fold.js";
import { isLive, openPermission, permissionKey, permissionKeys } from "./run.js";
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

// The body of a plan's approval at its gate, as the open project's gate sends it
// (`ApproveGateRequest`, src/run/pipeline.rs): the judge's proposals ticked, and what the
// engineer wrote for the implementer, or null.
export function approveBody(pipelineId, checked, say) {
  const text = String(say ?? "").trim();
  return {
    pipeline: pipelineId,
    acceptedProposals: [...checked],
    extraInstructions: text || null,
  };
}

// The lists of plan `plan` the gate shows under its steps, each with its heading, as the open
// project's gate names them: what must stay true, the risks and the tests. Empty ones are left
// out.
export function planLists(plan) {
  return [
    ["What must stay true", plan?.invariants],
    ["Risks", plan?.risks],
    ["Tests", plan?.tests],
  ].filter(([, items]) => Array.isArray(items) && items.length > 0);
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

  // Set while an answer is on its way: a second press must not send another.
  let sending = false;

  // What the Hub last said waits there (`waitMark`), to read it again once that changes.
  let seen = null;

  const panel = sheet({
    dialogEl,
    title: "Waits for you",
    onClose: () => {
      const back = opener;
      target = null;
      opener = null;
      permission = null;
      asking = null;
      seen = null;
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

    if (!permission || sending || isComposing(event)) return;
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
    if (sending || !target) return false;

    sending = true;
    const shown = target;
    try {
      await post(route, body, options);
      if (target === shown) panel.close();
      onAnswered(done);

      return true;
    } catch (error) {
      onError(String(error?.message ?? error));
      if (target === shown) void reload({ focus: true });

      return false;
    } finally {
      sending = false;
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
      say("Nothing waits for an answer here any more.");
      foot(stopButton(run));
      focusOn(null, focus);

      return;
    }

    panel.body.replaceChildren(...parts);
    foot(stopButton(run));
    const first =
      panel.body.querySelector("button.primary") ??
      panel.body.querySelector("input, textarea, select, button");
    focusOn(first, focus);
  }

  function drawGate(pipe, focus) {
    permission = null;
    asking = null;
    if (pipe?.status !== "awaitingGate") {
      say("The plan waits no more: it was approved, sent back or discarded.");
      foot();
      focusOn(null, focus);

      return;
    }

    const plan = pipe.plan;
    const judge = pipe.planJudge;
    const parts = [];

    // The files a plan names are its repository's, not the open project's, which the code
    // pane shows: none is made a link to open.
    const md = (text, className) => markdownView(text, className, { files: false });
    const inline = (node, text) => fillInlineMarkdown(node, text, { files: false });
    if (plan?.summary) parts.push(md(plan.summary, "hub-prose"));
    if (plan?.approach) parts.push(md(plan.approach, "hub-prose md-soft"));
    if (!plan) parts.push(md(pipe.planReply || "No structured plan captured.", "hub-prose"));
    if (plan?.steps?.length) {
      const list = el("ol", "plan-steps hub-answer-steps");
      for (const step of plan.steps) {
        const row = el("li");
        if (step.path) row.append(el("code", "plan-path", step.path), " — ");
        row.append(inline(el("span"), step.change ?? ""));
        list.append(row);
      }
      parts.push(list);
    }

    // What the open project's gate shows behind an icon each (runs-view-gate.js, `renderPlanGate`).
    for (const [heading, items] of planLists(plan)) {
      parts.push(el("h4", "hub-answer-head", heading));
      const list = el("ul", "plan-steps");
      for (const item of items) list.append(inline(el("li"), String(item)));
      parts.push(list);
    }

    if (judge?.verdict || judge?.critique) {
      parts.push(el("h4", "hub-answer-head", `Judge${judge.verdict ? `: ${judge.verdict}` : ""}`));
      if (judge.critique) parts.push(md(judge.critique, "hub-prose md-soft"));
    }

    const checked = new Set(pipe.acceptedProposals ?? []);
    const proposals = judge?.proposals ?? [];
    if (proposals.length) {
      const group = el("fieldset", "hub-answer-proposals");
      group.append(el("legend", "hub-answer-head", "The judge's proposals to take"));
      for (const prop of proposals) {
        const label = el("label", "hub-answer-proposal");
        const box = el("input");
        box.type = "checkbox";
        box.checked = checked.has(prop.id);
        box.addEventListener("change", () => {
          if (box.checked) checked.add(prop.id);
          else checked.delete(prop.id);
        });
        const text = el("span", "hub-answer-proposal-text");
        text.append(el("strong", "", prop.title ?? prop.id));
        if (prop.detail) text.append(md(prop.detail, "md-small md-soft"));
        label.append(box, text);
        group.append(label);
      }

      parts.push(group);
    }

    const fieldId = `${dialogEl.id}-say`;
    const sayLabel = el(
      "label",
      "hub-answer-head",
      "Instructions for the planner or the implementer",
    );
    sayLabel.htmlFor = fieldId;
    const field = el("textarea", "field hub-answer-say");
    field.id = fieldId;
    field.rows = 3;
    field.placeholder = "Say what to change";
    field.value = pipe.extraInstructions ?? "";
    parts.push(sayLabel, field);
    panel.body.replaceChildren(...parts);

    // Taken as drawn: an answer goes to the plan this sheet shows.
    const { pipelineId, repoName, repoPath } = target;
    const revise = pill("Ask for another plan", () => {
      const feedback = field.value.trim();
      if (!feedback) {
        showToast("Say what to change first.", "you");
        field.focus();
        return;
      }
      void send(
        "api/lane/gate/revise",
        { pipeline: pipelineId, feedback },
        `Asked for another plan of ${pipelineId} in ${repoName}`,
      );
    });
    const approve = pill(
      "Approve",
      () =>
        void send(
          "api/lane/gate/approve",
          approveBody(pipelineId, checked, field.value),
          `Approved the plan of ${pipelineId} in ${repoName}`,
        ),
      { main: true, icon: "check" },
    );
    approve.title = "Start the work. What you wrote goes with the plan.";

    // As the open project's gate: held, or clicked twice, as nothing brings it back.
    const discard = holdButton(
      "trash",
      "Discard the plan",
      () =>
        void send(
          "api/lane/gate/discard",
          { repo: repoPath, pipeline: pipelineId },
          `Discarded the plan of ${pipelineId} in ${repoName}`,
          { addressed: false },
        ),
      // A double click is not two, as at the open project's gate.
      {
        key: `hub-answer-discard:${pipelineId}`,
        ...confirmOf.gateDiscard(repoPath, pipelineId, {
          plan: pipe.stages?.find((stage) => stage.kind === "plan")?.runId,
        }),
      },
    );
    foot([discard, revise, approve]);
    focusOn(approve, focus);
  }

  // Reads what waits again and draws it. `focus`: put the focus on its first control, as when
  // the sheet opens; else it stays where it is, unless the redraw took it.
  async function reload({ focus = false } = {}) {
    const shown = target;
    if (!shown) return;
    try {
      if (shown.kind === "gate") {
        const response = await fetch(repoRoute("api/pipelines", shown.repoPath));
        if (!response.ok) throw new Error(await response.text());

        const list = await response.json();
        if (target !== shown) return;

        drawGate(
          (Array.isArray(list) ? list : []).find((p) => p.id === shown.pipelineId),
          focus,
        );
      } else {
        const route = `api/run?id=${encodeURIComponent(shown.runId)}`;
        const response = await fetch(repoRoute(route, shown.repoPath));
        if (!response.ok) throw new Error(await response.text());

        const run = await response.json();
        if (target !== shown) return;

        drawRun(run, focus);
      }
    } catch (error) {
      if (target !== shown) return;

      say(String(error?.message ?? error), "fail");
      foot();
      focusOn(null, focus);
    }
  }

  // The Hub read itself again (`items`, its items): what the sheet shows is read again once
  // what waits there changed, answered in another window or timed out, say, so the sheet never
  // offers what no longer waits. A plan still at its gate is left as it is, with what was
  // typed for it.
  function sync(items) {
    if (!target || sending) return;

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
    target = what;
    permission = null;
    asking = null;
    seen = null;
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
  };
}
