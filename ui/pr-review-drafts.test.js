import assert from "node:assert/strict";
import { test } from "node:test";
import { reviewDrafts } from "./pr-review-drafts.js";

test("a review that ran again keeps what was edited, and leaves out what was posted before", () => {
  const drafts = reviewDrafts({ onRedraw() {} });
  const finding = (id, more) => ({ id, text: `text of ${id}`, ...more });
  const review = (...findings) => ({ id: "R1", number: 7, findings });
  const kept = (pr) => drafts.snapshotOf(pr).findings.map(({ id, body }) => [id, body]);

  const before = review(finding("F1"), finding("F2"));
  drafts.draftOf(before).edits.set("F1", "edited");
  drafts.draftOf(before).excluded.add("F2");
  const failed = review(finding("F1"), finding("F2"), finding("F3"));
  assert.deepEqual(kept(failed), [
    ["F1", "edited"],
    ["F3", "text of F3"],
  ]);

  const settled = { settled: true };
  const posted = review(finding("F1", settled), finding("F2", settled), finding("F3"));
  assert.deepEqual(kept(posted), [["F3", "text of F3"]]);

  // Ticked again, it goes with the next post.
  drafts.draftOf(posted).excluded.delete("F1");
  assert.deepEqual(kept(posted)[0], ["F1", "edited"]);
});
