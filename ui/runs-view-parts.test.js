import { test } from "node:test";
import assert from "node:assert/strict";
import { readyState } from "./runs-view-parts.js";

test("work dropped with its pull request still open is said to be discarded", () => {
  const says = (record, commits) => readyState(record, "failing", commits)?.title;
  const at = (state, pull, mode = "work") => ({ state, mode, tip: "b", pullRequest: pull });
  const open = { state: "open", isDraft: false, lastPushed: "a" };

  assert.equal(says(at("discarded", open), "outdated"), "Discarded");
  assert.equal(says(at("discarded", open), "push"), "Discarded");
  assert.equal(
    says(at("open", open), "outdated"),
    "Out of date: the pull request moved on after this fix",
  );

  // Merging ends the thread as a discard does, and a review that only reads ends so by itself.
  assert.equal(says(at("discarded", { ...open, state: "merged" }), "none"), "Merged");
  assert.equal(says(at("discarded", open, "read"), "none"), "Checks are failing");
});
