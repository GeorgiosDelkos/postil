// The Plan Gate of the Work view (runs-view.js): the plan to approve, to change by hand, to send
// back or to discard. A plan whose lane failed before its build is changed by hand here too.

import { ACT_THERE, buildArchitectPlanCard, leads, titleLine } from "./runs-view-parts.js";
import { hero, holdButton, peekRow, pill } from "./cockpit-parts.js";
import { el, errorText } from "./dom.js";
import { showToast } from "./toast.js";
import { uiIcon } from "./ui-icons.js";
import { confirmOf } from "./confirm-keys.js";
import { fillInlineMarkdown, markdownView } from "./markdown-view.js";
import { gateComments } from "./gate-comments.js";
import { toggleSwitch } from "./settings-controls.js";
import {
  STALE_EDIT,
  beginLaneEdit,
  isLaneEditStale,
  laneEditBody,
  planForm,
} from "./plan-editor.js";

// `ui` is the view's own state; the gate keeps its drafts in `ui.gateState`, and the plans being
// changed by hand in `ui.planEdits`.
export function planGate({
  ui,
  runs,
  pipelineGate,
  repoRoot,
  drawFrame,
  render,
  redrawDetail,
  buildStageStepper,
  onError,
}) {
  // What of the Plan Gate's state changes what is drawn; what is typed does not.
  function gatePeek(pipeline) {
    const st = ui.gateState.get(pipeline.id);
    const drawn = st ? [st.peek, [...st.checked]] : null;

    return [ui.planEdits.has(pipeline.id), pipeline.planEdited ?? false, drawn];
  }

  function gateStateFor(pipeline) {
    const key = `${pipeline.id}:${pipeline.status}:${pipeline.stages?.find((s) => s.kind === "planJudge")?.runId ?? ""}`;
    let st = ui.gateState.get(pipeline.id);
    if (!st || st.key !== key) {
      st = {
        key,
        checked: new Set(pipeline.acceptedProposals ?? []),
        say: pipeline.extraInstructions ?? "",
        // What it began with is kept by the pipeline: no draft to lose.
        given: (pipeline.extraInstructions ?? "").trim(),
        peek: null,
      };
      ui.gateState.set(pipeline.id, st);
    }

    return st;
  }

  async function postGate(route, body) {
    if (ui.gateBusy) return false;

    ui.gateBusy = true;
    redrawDetail();
    try {
      const response = await fetch(route, { method: "POST", body: JSON.stringify(body) });
      if (!response.ok) throw new Error(await response.text());

      await Promise.all([runs.sync(), pipelineGate.sync()]);

      return true;
    } catch (error) {
      onError(errorText(error));

      return false;
    } finally {
      ui.gateBusy = false;
      redrawDetail();
    }
  }

  function editButton(pipeline) {
    const begin = () => {
      ui.planEdits.set(pipeline.id, beginLaneEdit(pipeline));
      redrawDetail();
      ui.dom?.detailBody.querySelector(".plan-edit-card .field")?.focus();
    };

    return pill("Edit the plan", begin, {
      icon: "note",
      disabled: ui.gateBusy,
      key: `plan-edit:${pipeline.id}`,
    });
  }

  // Goes on without the judge the lane ended at: the plan then waits at its gate.
  function skipJudgeButton(pipeline) {
    const skip = () => void postGate("api/lane/plan/skip-judge", { pipeline: pipeline.id });
    const button = pill("Skip the judge", skip, {
      icon: "arrowRight",
      disabled: ui.gateBusy,
      key: `skip-judge:${pipeline.id}`,
    });
    button.title = "Read the plan and approve it yourself";

    return button;
  }

  // The form in place of all else, while the plan of `pipeline` is being changed by hand.
  function renderPlanEditor(pipeline) {
    const edit = ui.planEdits.get(pipeline.id);
    // Not while this very edit is being saved.
    const isStale = !ui.gateBusy && isLaneEditStale(edit, pipeline);
    const close = () => {
      ui.planEdits.delete(pipeline.id);
      redrawDetail();
    };
    const save = async () => {
      const body = laneEditBody(pipeline.id, edit);
      if (!body) {
        showToast("Write the plan first.", "you");

        return;
      }
      if (await postGate("api/lane/plan/edit", body)) close();
    };

    const cancel = pill("Cancel", close, {
      disabled: ui.gateBusy,
      key: `plan-cancel:${pipeline.id}`,
    });
    const saved = pill(ui.gateBusy ? "Saving…" : "Save", () => void save(), {
      main: true,
      tone: "done",
      icon: "check",
      disabled: ui.gateBusy,
      key: `plan-save:${pipeline.id}`,
    });
    drawFrame(
      hero({
        tone: "you",
        icon: "plan",
        title: "Edit the plan",
        sub: [isStale ? STALE_EDIT : "The implementer follows what you save"],
      }),
      { acts: isStale ? [cancel] : [cancel, leads(saved)] },
    );
    ui.dom.drawFind();
    ui.dom.detailBody.replaceChildren(planForm(edit.draft, pipeline.id, { disabled: ui.gateBusy }));
  }

  // The Plan Gate: the plan's steps, the judge's proposals to take or leave, and the rest of both
  // behind an icon each. The dock's box is for both readers: sent, the planner thinks again;
  // approved, the implementer gets it with the plan.
  function renderPlanGate(pipeline) {
    const st = gateStateFor(pipeline);
    const { plan, planJudge: judge } = pipeline;
    const planner = pipeline.stages?.find((stage) => stage.kind === "plan");
    const steps = plan?.steps ?? [];
    const proposals = judge?.proposals ?? [];
    // Only the window that holds the plan can answer it: here it is read.
    const isHeld = Boolean(pipeline.inOtherWindow);
    const gone = (sent) => {
      if (sent) ui.gateState.delete(pipeline.id);
    };

    const discard = holdButton(
      "trash",
      "Discard the plan",
      () => {
        const root = repoRoot?.();
        if (!root) {
          showToast("Open the project to discard its plan.", "you");
          return;
        }
        void postGate("api/lane/gate/discard", { repo: root, pipeline: pipeline.id }).then(gone);
      },
      // A double click is not two: nothing brings a discarded plan back.
      {
        key: `gate-discard:${pipeline.id}`,
        disabled: ui.gateBusy,
        ...confirmOf.gateDiscard(null, pipeline.id, { plan: planner?.runId }),
      },
    );
    const approve = pill(
      ui.gateBusy ? "Working…" : "Approve",
      () =>
        void postGate("api/lane/gate/approve", {
          pipeline: pipeline.id,
          acceptedProposals: [...st.checked],
          extraInstructions: st.say.trim() || null,
        }).then(gone),
      {
        main: true,
        tone: "done",
        icon: "check",
        disabled: ui.gateBusy,
        key: `gate-approve:${pipeline.id}`,
      },
    );
    approve.title = "Start the work. What you wrote goes with the plan.";

    const count = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;
    drawFrame(
      hero({
        tone: "you",
        icon: "plan",
        agent: planner?.agent,
        title: titleLine(plan?.summary) || "The plan is ready",
        sub: [
          steps.length ? count(steps.length, "step") : null,
          proposals.length ? count(proposals.length, "proposal") : null,
          judge?.verdict ? `Judge: ${judge.verdict}` : null,
          pipeline.planEdited ? "Edited by you" : null,
          isHeld ? ACT_THERE : null,
        ],
      }),
      isHeld
        ? {}
        : { tools: [discard], acts: [...(plan ? [editButton(pipeline)] : []), leads(approve)] },
    );
    const say = {
      key: `gate:${pipeline.id}`,
      focusKey: `gate-extra:${pipeline.id}`,
      placeholder: "Say what to change",
      label: "Instructions for the planner or the implementer",
      value: st.say,
      disabled: ui.gateBusy,
      write: (text) => {
        st.say = text;
      },
      send: {
        label: "Ask for another plan",
        busy: ui.gateBusy,
        run(text) {
          void postGate("api/lane/gate/revise", { pipeline: pipeline.id, feedback: text }).then(
            (sent) => {
              if (!sent || st.say.trim() !== text) return;
              st.say = "";
              render();
            },
          );
        },
      },
    };
    if (!isHeld) ui.dom.drawSay(say);

    const prose = (text) => markdownView(text, "hub-prose");
    const said = isHeld ? null : gateComments(pipeline, repoRoot?.());
    const sections = said ? [said] : [];

    // The card on top holds one line of it, and what is approved is read whole.
    const summary = plan?.summary?.trim() ?? "";
    if (summary.length > 72 || summary.includes("\n")) {
      const card = el("div", "work-prose-card");
      card.append(prose(summary));
      sections.push(card);
    }

    if (steps.length > 0) {
      const list = el("ol", "row-card plan-rows");
      steps.forEach((step, index) => {
        const row = el("li", "row-line");
        const text = el("div", "row-text");
        if (step.path) text.append(el("code", "plan-path", step.path));
        text.append(fillInlineMarkdown(el("span"), step.change));
        row.append(el("span", "row-number num", String(index + 1)), text);
        list.append(row);
      });
      sections.push(list);
    }

    if (proposals.length > 0) {
      const list = el("div", "row-card proposal-list");
      for (const prop of proposals) {
        const row = el("div", "row-line proposal-item");
        const on = st.checked.has(prop.id);
        const flip = () => {
          if (on) st.checked.delete(prop.id);
          else st.checked.add(prop.id);
          redrawDetail();
        };
        const text = el("div", "row-text");
        text.append(
          el("span", "proposal-title", prop.title),
          markdownView(prop.detail ?? "", "md-small md-soft"),
        );
        row.append(
          uiIcon("sparkles"),
          text,
          toggleSwitch(`proposal:${pipeline.id}:${prop.id}`, on, flip, {
            label: `Include proposal ${prop.id}: ${prop.title}`,
            disabled: ui.gateBusy || isHeld,
          }),
        );
        list.append(row);
      }
      sections.push(list);
    }

    const bullets = (items) => prose(items.map((item) => `- ${item}`).join("\n"));
    const peek = (key, icon, label, draw) => ({ key, icon, label, draw });
    const peeks = [
      plan?.approach && peek("approach", "compass", "Approach", () => prose(plan.approach)),
      judge?.critique && peek("judge", "scale", "What the judge says", () => prose(judge.critique)),
      plan?.invariants?.length &&
        peek("rules", "shieldCheck", "What must stay true", () => bullets(plan.invariants)),
      plan?.risks?.length && peek("risks", "alertCircle", "Risks", () => bullets(plan.risks)),
      plan?.tests?.length && peek("tests", "flask", "Tests", () => bullets(plan.tests)),
    ].filter(Boolean);
    if (!plan) sections.push(buildArchitectPlanCard(pipeline));
    if (peeks.length > 0) {
      sections.push(
        ...peekRow(peeks, st.peek, (key) => {
          st.peek = key;
          redrawDetail();
        }),
      );
    }

    const ran = (pipeline.stages ?? []).filter((stage) => stage.runId);
    if (ran.length > 0) sections.push(buildStageStepper(pipeline, ran));
    ui.dom.detailBody.replaceChildren(...sections);
  }

  return { gatePeek, renderPlanGate, renderPlanEditor, editButton, skipJudgeButton };
}
