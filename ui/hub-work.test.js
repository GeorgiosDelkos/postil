import { test } from "node:test";
import assert from "node:assert/strict";
import { hubState } from "./hub-state.js";
import { hubWork } from "./hub-work.js";

const ID = "pr:/r::9";

// The page of pull request #9, held on its Fix stage and on the Work side, whose fix waited to be
// pushed and then is, or is dropped: which of the two it is still held at.
function heldAfterPush(stage, { hasDraft = false, isDropped = false } = {}) {
  const ui = hubState();
  ui.data = { items: [] };
  ui.manualStageByItem.set(ID, stage);
  ui.reviewSubModeByItem.set(ID, "embedded");
  const work = hubWork({ ui, getRunsMain: () => ({ hasDraft: () => hasDraft }) });
  const pullRequest = { url: "https://github.com/o/r/pull/9", state: "open", lastPushed: "a" };
  const at = (tip, state = "open") => {
    const thread = { id: "R3", state, tip, pullRequest };
    const item = { id: ID, kind: "pr", isActiveRepo: true, pipeline: { id: "R3" }, thread };

    work.followPrs({ byId: new Map([[ID, item]]) }, new Set());
  };
  at("b");
  assert.equal(ui.manualStageByItem.get(ID), stage, "held until the push");
  if (isDropped) at("b", "discarded");
  else at("a");

  return [ui.manualStageByItem.get(ID), ui.reviewSubModeByItem.get(ID)];
}

test("a push, or a discard, lets go of the Fix stage and the side of Review, not from under a follow-up", () => {
  assert.deepEqual(heldAfterPush("fix"), [undefined, undefined]);
  assert.deepEqual(heldAfterPush("fix", { isDropped: true }), [undefined, undefined]);
  assert.deepEqual(heldAfterPush("merge"), ["merge", undefined]);
  assert.deepEqual(heldAfterPush("fix", { hasDraft: true }), ["fix", "embedded"]);
});
