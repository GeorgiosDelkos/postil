// A plan at its gate as the sheet over the Hub shows it (hub-answer.js): what the open project's
// gate shows (runs-view-gate.js), read in one go, with what is written for the planner or the
// implementer, and the buttons that decide.

import { holdButton, pill } from "./cockpit-parts.js";
import { confirmOf } from "./confirm-keys.js";
import { el } from "./dom.js";
import { gateComments } from "./gate-comments.js";
import { fillInlineMarkdown, markdownView } from "./markdown-view.js";
import { STALE_EDIT, isLaneEditStale, laneEditBody, planForm } from "./plan-editor.js";
import { showToast } from "./toast.js";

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

// The files a plan names are its repository's, not the open project's, which the code pane shows:
// none is made a link to open.
const md = (text, className) => markdownView(text, className, { files: false });
const inline = (node, text) => fillInlineMarkdown(node, text, { files: false });

const headingOf = (text) => el("h4", "hub-answer-head", text);

function stepList(steps) {
  const list = el("ol", "plan-steps hub-answer-steps");
  for (const step of steps) {
    const row = el("li");
    if (step.path) row.append(el("code", "plan-path", step.path), " — ");
    row.append(inline(el("span"), step.change ?? ""));
    list.append(row);
  }

  return list;
}

function planParts({ plan, planReply }) {
  if (!plan) return [md(planReply || "No structured plan captured.", "hub-prose")];

  const parts = [];
  if (plan.summary) parts.push(md(plan.summary, "hub-prose"));
  if (plan.approach) parts.push(md(plan.approach, "hub-prose md-soft"));
  if (plan.steps?.length) parts.push(stepList(plan.steps));
  for (const [heading, items] of planLists(plan)) {
    const list = el("ul", "plan-steps");
    list.append(...items.map((item) => inline(el("li"), String(item))));
    parts.push(headingOf(heading), list);
  }

  return parts;
}

function judgeParts({ planJudge: judge, planEdited }) {
  if (!judge?.verdict && !judge?.critique) return [];

  const parts = [headingOf(judge.verdict ? `Judge: ${judge.verdict}` : "Judge")];
  if (planEdited) parts.push(el("p", "sheet-note", "You edited the plan since it was judged."));
  if (judge.critique) parts.push(md(judge.critique, "hub-prose md-soft"));

  return parts;
}

// The judge's proposals, each with its box, which puts its id in `checked` or takes it out.
function proposalGroup(proposals, checked) {
  const group = el("fieldset", "hub-answer-proposals");
  group.append(el("legend", "hub-answer-head", "The judge's proposals to take"));
  for (const { id, title, detail } of proposals) {
    const box = el("input");
    box.type = "checkbox";
    box.checked = checked.has(id);
    box.addEventListener("change", () => {
      if (box.checked) checked.add(id);
      else checked.delete(id);
    });

    const text = el("span", "hub-answer-proposal-text");
    text.append(el("strong", "", title ?? id));
    if (detail) text.append(md(detail, "md-small md-soft"));
    const label = el("label", "hub-answer-proposal");
    label.append(box, text);
    group.append(label);
  }

  return group;
}

// The gate of pipeline `pipe` of the repository at `repoPath`: `parts` to draw, `checked`, the ids
// of the proposals ticked, and `field`, the box to write in, whose id is `fieldId`. `kept` is the
// form drawn before of the same gate, whose ticks and words stay; `checked` null for ticks that
// were of another judgment.
export function gateForm(pipe, fieldId, repoPath, kept = null) {
  const checked = kept?.checked ?? new Set(pipe.acceptedProposals ?? []);
  const proposals = pipe.planJudge?.proposals ?? [];

  const label = el("label", "hub-answer-head", "Instructions for the planner or the implementer");
  label.htmlFor = fieldId;
  const field = el("textarea", "field hub-answer-say");
  field.id = fieldId;
  field.rows = 3;
  field.placeholder = "Say what to change";
  field.value = kept?.field.value ?? pipe.extraInstructions ?? "";

  const said = gateComments(pipe, repoPath);
  const parts = [
    ...(said ? [said] : []),
    ...planParts(pipe),
    ...judgeParts(pipe),
    ...(proposals.length ? [proposalGroup(proposals, checked)] : []),
    label,
    field,
  ];

  return { parts, checked, field };
}

// The plan of pipeline `pipe` as `edit` (`beginLaneEdit`) changes it by hand, in place of its gate:
// `parts` and `buttons`. `save(body)` sends the change, and resolves to whether it was taken;
// `cancel()` draws the gate again.
export function gateEditor(pipe, edit, { save, cancel }) {
  const form = planForm(edit.draft, pipe.id);
  const back = pill("Cancel", cancel);
  if (isLaneEditStale(edit, pipe)) {
    return { parts: [el("p", "sheet-note tone-you", STALE_EDIT), form], buttons: [back] };
  }

  const send = async () => {
    const body = laneEditBody(pipe.id, edit);
    if (!body) {
      showToast("Write the plan first.", "you");

      return;
    }

    // Written meanwhile, it would be in neither the plan saved nor the form.
    const held = [back, done, ...form.querySelectorAll(".field")];
    for (const control of held) control.disabled = true;
    if (await save(body)) return;

    for (const control of held) control.disabled = false;
  };
  const done = pill("Save", () => void send(), { main: true, tone: "done", icon: "check" });

  return { parts: [form], buttons: [back, done] };
}

// The buttons that decide on the plan drawn as `form` (`gateForm`): `{ discard, revise, approve }`.
// `target` is what the sheet shows, taken as drawn, and `send(route, body, done, options)` posts
// an answer.
export function gateButtons(pipe, { checked, field }, target, send) {
  const { pipelineId, repoName, repoPath } = target;
  const which = `${pipelineId} in ${repoName}`;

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
      `Asked for another plan of ${which}`,
    );
  });

  const sendApproval = () =>
    void send(
      "api/lane/gate/approve",
      approveBody(pipelineId, checked, field.value),
      `Approved the plan of ${which}`,
    );
  const approve = pill("Approve", sendApproval, { main: true, tone: "done", icon: "check" });
  approve.title = "Start the work. What you wrote goes with the plan.";

  // As the open project's gate: held, or clicked twice, as nothing brings it back. A double
  // click is not two.
  const sendDiscard = () =>
    void send(
      "api/lane/gate/discard",
      { repo: repoPath, pipeline: pipelineId },
      `Discarded the plan of ${which}`,
      { addressed: false },
    );
  const discard = holdButton("trash", "Discard the plan", sendDiscard, {
    key: `hub-answer-discard:${pipelineId}`,
    ...confirmOf.gateDiscard(repoPath, pipelineId, {
      plan: pipe.stages?.find((stage) => stage.kind === "plan")?.runId,
    }),
  });

  return { discard, revise, approve };
}
