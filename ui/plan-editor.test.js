import assert from "node:assert/strict";
import { test } from "node:test";

import { canEditPlan, canSkipJudge } from "./pipeline-rules.js";
import { beginLaneEdit, editedDocument, isLaneEditDirty, laneEditBody } from "./plan-editor.js";
import { editorDraft } from "./plan-helpers.js";

const PLAN = {
  summary: "Split the lock",
  approach: "Two locks",
  steps: [
    // Read back from the editor's lines, this one step would be two, the first with a path.
    { path: null, change: "src/run.rs: split it\nthen name both" },
    { path: "src/slot.rs", change: "Take teh lock" },
  ],
  invariants: ["No lock across git"],
  risks: [],
  tests: [],
};
const lane = (over = {}) => ({
  id: "R1",
  title: "Slots",
  status: "failed",
  currentStage: 1,
  plan: PLAN,
  stages: [
    { kind: "plan", status: "completed", runId: "R1" },
    { kind: "planJudge", status: "failed", runId: "R2" },
    { kind: "implement", status: "pending", runId: null },
  ],
  ...over,
});

test("an edit of a lane's plan changes what was typed and leaves the rest word for word", () => {
  const edit = beginLaneEdit(lane());
  assert.equal(isLaneEditDirty(edit), false);

  edit.draft.risks = "- Two locks, one order\n\n";
  assert.equal(isLaneEditDirty(edit), true);
  assert.deepEqual(laneEditBody("R1", edit), {
    pipeline: "R1",
    was: PLAN,
    plan: { ...PLAN, risks: ["Two locks, one order"] },
  });

  // One step corrected, one put before it: the step beside them is as the planner wrote it.
  edit.draft.steps = `Read first\n${edit.draft.steps.replace("teh", "the")}`;
  assert.deepEqual(laneEditBody("R1", edit).plan.steps, [
    { path: null, change: "Read first" },
    PLAN.steps[0],
    { path: "src/slot.rs", change: "Take the lock" },
  ]);

  for (const key of Object.keys(PLAN)) edit.draft[key] = " ";
  assert.equal(laneEditBody("R1", edit), null, "nothing is no plan");
});

test("a document written where there was none is read from its boxes, and goes by the title", () => {
  const base = editorDraft({ title: "Slots" });
  const draft = { ...base, steps: "src/slot.rs — Take the lock" };
  assert.equal(editedDocument({ was: null, base, draft: base }, "Slots"), null);

  const steps = [{ path: "src/slot.rs", change: "Take the lock" }];
  const written = { summary: "Slots", approach: "", steps, invariants: [], risks: [], tests: [] };
  assert.deepEqual(editedDocument({ was: null, base, draft }, "Slots"), written);

  // One the planner left without a summary goes by the title too.
  const was = { ...written, summary: "" };
  const begun = editorDraft({ title: "Slots", document: was });
  assert.equal(editedDocument({ was, base: begun, draft: begun }, "Slots").summary, "Slots");
});

test("a list nobody touched keeps its order, also where one item reads as two others", () => {
  const was = { ...PLAN, risks: ["Slow", "Racy", "Slow\nRacy"] };
  const base = editorDraft({ title: "Slots", document: was });
  const draft = { ...base, approach: "One lock" };
  const edited = editedDocument({ was, base, draft }, "Slots");
  assert.deepEqual(edited, { ...was, approach: "One lock" });
});

test("a plan is the engineer's to change until a build starts, and its judge to skip where it ended", () => {
  const [plan, judge, build] = lane().stages;
  const built = [plan, { ...judge, status: "completed" }, { ...build, runId: "R3" }];
  const tries = [{ runId: "R3", stage: 2 }];
  const atBuild = [plan, { ...judge, status: "completed" }, { ...build, status: "failed" }];
  for (const [what, pipeline, thread, edits, skips] of [
    ["failed at its judge", lane(), "open", true, true],
    ["stopped at its judge", lane({ status: "stopped" }), null, true, true],
    ["at its gate", lane({ status: "awaitingGate" }), "open", true, false],
    ["at work", lane({ status: "running" }), "open", false, false],
    ["with no plan", lane({ plan: null }), "open", false, false],
    ["held by another window", lane({ inOtherWindow: true }), "open", false, false],
    ["discarded", lane({ status: "stopped" }), "discarded", false, false],
    ["whose build did not start", lane({ stages: atBuild }), "open", true, false],
    ["whose build failed", lane({ stages: built }), "open", false, false],
    [
      "whose build is retried",
      lane({ stages: atBuild, earlierTries: tries }),
      "open",
      false,
      false,
    ],
  ]) {
    assert.equal(canEditPlan(pipeline, thread), edits, `edit one ${what}`);
    assert.equal(canSkipJudge(pipeline, thread), skips, `skip in one ${what}`);
  }
});
