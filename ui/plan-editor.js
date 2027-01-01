// The form a plan is changed in by hand: of Planning Mode (plan-parts.js), and of a lane's plan at
// its gate or once it failed before its build (runs-view-gate.js, hub-answer-gate.js).

import { el } from "./dom.js";
import {
  draftDocument,
  editorDraft,
  formatStepsForEditor,
  parseLinesList,
  parseStepsList,
} from "./plan-helpers.js";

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

// Whether the plan of `pipeline` is no longer the one `edit` began from: the server refuses to
// write over it.
export const isLaneEditStale = ({ was }, pipeline) =>
  JSON.stringify(was) !== JSON.stringify(pipeline.plan);

export const STALE_EDIT =
  "The plan changed since you began. Copy what you wrote, then Cancel to see it as it is now.";

// The items of a list as its box `text` has them: a line nobody touched is the item of `was` it
// was drawn from, as `draw` drew it, word for word. Read back from its line it may be another: a
// step of two lines, or one with a colon in it. Any other line is read by `read`.
function readList(text, was, draw, read) {
  const lines = text.split(/\r?\n/);
  const left = was.map((item) => ({ item, drawn: draw(item).split(/\r?\n/) }));
  const items = [];
  for (let at = 0; at < lines.length;) {
    const standsHere = ({ drawn }) => drawn.every((line, index) => line === lines[at + index]);
    // Of two that stand here, the longer: the other is its first line alone.
    const found = left.filter(standsHere).sort((a, b) => b.drawn.length - a.drawn.length)[0];
    if (found) {
      left.splice(left.indexOf(found), 1);
      items.push(found.item);
      at += found.drawn.length;
    } else {
      items.push(...read(lines[at]));
      at += 1;
    }
  }

  return items;
}

// The PlanDocument `draft` holds, null when nothing of one is written. What nobody touched is as in
// `was`, the document the edit began from (null when there was none), which `base` is the draft of.
// One with no summary goes by `title`.
export function editedDocument({ was, base, draft }, title) {
  const written = draftDocument(draft, title);
  if (!written || !was) return written;

  const plan = { ...written };
  for (const key of ["summary", "approach"]) {
    if (was[key] && draft[key] === base[key]) plan[key] = was[key];
  }

  const drawStep = (step) => formatStepsForEditor([step]);
  for (const [key, draw, read] of [
    ["steps", drawStep, parseStepsList],
    ["invariants", String, parseLinesList],
    ["risks", String, parseLinesList],
    ["tests", String, parseLinesList],
  ]) {
    const items = was[key] ?? [];
    plan[key] = draft[key] === base[key] ? items : readList(draft[key], items, draw, read);
  }

  return plan;
}

// The body that saves `edit` (`EditPlanRequest`, src/run/pipeline.rs), or null when nothing of a
// plan is written.
export function laneEditBody(pipelineId, edit) {
  const plan = editedDocument(edit, edit.base.title);

  return plan && { pipeline: pipelineId, was: edit.was, plan };
}
