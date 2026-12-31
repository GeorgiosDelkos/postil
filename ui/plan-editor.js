// The form a plan is changed in by hand: of Planning Mode (plan-parts.js), and of a lane's plan at
// its gate or once it failed before its build (runs-view-gate.js, hub-answer-gate.js).

import { el } from "./dom.js";
import { draftDocument, editorDraft } from "./plan-helpers.js";

// What a plan has beside its document: a lane's is its issue's, and not the plan's to change.
const HEAD = [
  ["Title", "title", 0, "Short and clear"],
  ["Labels", "labels", 0, "enhancement, ui"],
  ["Goal", "goal", 2, "The problem, or what to reach"],
];

const DOCUMENT = [
  ["Summary", "summary", 2, "The plan in a sentence or two"],
  ["Approach", "approach", 4, "How, and the choices that matter"],
  ["Steps, one per line", "steps", 5, "src/plans.rs — Add PlanManager persistence"],
  ["Must stay true, one per line", "invariants", 3, "Stays read-only"],
  ["Risks, one per line", "risks", 3, "What could go wrong"],
  ["Tests, one per line", "tests", 3, "cargo test --locked"],
];

// The fields of `draft` (plan-helpers.js, `editorDraft`), which is changed as they are typed in.
// `id` tells their focus keys from another plan's, and `head` adds what is beside the document.
export function planForm(draft, id, { head = false, disabled = false } = {}) {
  const form = el("div", "plan-edit-card");
  for (const [label, key, rows, hint] of head ? [...HEAD, ...DOCUMENT] : DOCUMENT) {
    const wrap = el("label", "plan-edit-field");
    wrap.append(el("span", "hub-subhead", label));
    const input = el(rows ? "textarea" : "input", "field");
    if (rows) input.rows = rows;
    else input.type = "text";
    input.value = draft[key];
    input.placeholder = hint;
    input.disabled = disabled;
    input.dataset.focusKey = `plan-edit:${id}:${key}`;
    input.addEventListener("input", () => {
      draft[key] = input.value;
    });
    wrap.append(input);
    form.append(wrap);
  }

  return form;
}

// An edit of the plan of lane pipeline `pipeline`, begun now: `was` is the plan it began from,
// which the server is told so that a newer one is not written over.
export function beginLaneEdit(pipeline) {
  const draft = editorDraft({ title: pipeline.title, document: pipeline.plan });

  return { was: pipeline.plan, base: { ...draft }, draft };
}

export const isLaneEditDirty = ({ base, draft }) =>
  Object.keys(base).some((key) => draft[key] !== base[key]);

// The body that saves `edit` (`EditPlanRequest`, src/run/pipeline.rs), or null when nothing of a
// plan is written. A list nobody touched goes as it was: a line of it may read otherwise once
// split into lines and put together again.
export function laneEditBody(pipelineId, { was, base, draft }) {
  const written = draftDocument(draft, base.title);
  if (!written) return null;

  const plan = { ...written };
  for (const key of Object.keys(written)) {
    if (draft[key] === base[key] && was[key] !== undefined) plan[key] = was[key];
  }

  return { pipeline: pipelineId, was, plan };
}
