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

test("what is being written stays in reach when its finding or its review goes", (t) => {
  t.mock.method(globalThis, "fetch", async () => new Response("{}"));
  const drafts = reviewDrafts({ onRedraw() {} });
  const review = (id, ...findings) => ({ id, number: 7, findings });
  const finding = { id: "F2", text: "as found" };
  const first = review("R1", finding);
  const second = review("R2");
  drafts.draftOf(first).editing = { id: "F2", text: "my words", was: "as found" };
  drafts.pullOf(7).composer = {
    pipeline: "R1",
    path: "a.rs",
    line: 1,
    side: "RIGHT",
    text: "Why?",
  };

  // The judge rejects the finding: its box is gone, and holds nothing.
  drafts.forgetGone([review("R1"), second]);
  assert.equal(drafts.draftOf(first).editing, null);
  assert.equal(drafts.snapshotOf(first).findings[0].body, "my words", "until comments are read");
  assert.equal(drafts.pullOf(7).composer.pipeline, "R1");

  drafts.forgetGone([second]);
  assert.equal(drafts.pullOf(7).composer.pipeline, "R2");
});

test("the engineer's text of a finding the judge rejects becomes a comment of theirs", (t) => {
  t.mock.method(globalThis, "fetch", async () => new Response("{}"));
  const said = [];
  const drafts = reviewDrafts({ onRedraw() {}, say: (text) => said.push(text) });
  const review = (...findings) => ({ id: "R1", number: 7, headOid: "abc", findings });
  const finding = (id, more) => ({ id, text: `text of ${id}`, path: "a.rs", line: 3, ...more });
  const before = review(
    finding("F1"),
    finding("F2"),
    finding("F3", { path: null, line: null }),
    finding("F4"),
    finding("F5"),
  );
  const draft = drafts.draftOf(before);
  const pull = drafts.pullOf(7);
  pull.loaded = true;
  pull.comments = [{ path: "b.rs", line: 1, side: "LEFT", body: "saved" }];
  draft.summary = "In all, fine.";
  draft.edits.set("F1", "my F1").set("F3", "my F3").set("F4", "my F4");
  draft.excluded.add("F4");
  draft.editing = { id: "F2", text: "my F2, half", was: "text of F2" };

  // F5 was not edited, and F4 was left out: neither is the engineer's to post.
  drafts.forgetGone([review()]);
  const { manualComments, summary } = drafts.snapshotOf(review());
  const place = { path: "a.rs", line: 3, side: "RIGHT", commit: "abc" };
  assert.deepEqual(manualComments.slice(1), [
    { ...place, body: "my F1" },
    { ...place, body: "my F2, half" },
  ]);
  assert.equal(summary, "In all, fine.\n\nmy F3");
  assert.equal(draft.editing, null);
  assert.equal(pull.editing.index, 2, "what was being typed goes on in its comment");

  drafts.forgetGone([review()]);
  assert.equal(pull.comments.length, 3, "once");
  assert.deepEqual(
    said.map((text) => text.match(/F\d/)[0]),
    ["F1", "F3", "F2"],
  );
});

test("a text posted with its finding is no comment to post again once the judge rejects it", (t) => {
  t.mock.method(globalThis, "fetch", async () => new Response("{}"));
  const drafts = reviewDrafts({ onRedraw() {}, say() {} });
  const finding = (id) => ({ id, text: `text of ${id}`, path: "a.rs", line: 3 });
  const before = { id: "R1", number: 7, findings: [finding("F1"), finding("F2")] };
  const gone = { ...before, findings: [] };
  const { edits } = drafts.draftOf(before);
  const pull = drafts.pullOf(7);
  pull.loaded = true;
  edits.set("F1", "my F1").set("F2", "my F2");
  const { findings } = drafts.snapshotOf(before);

  // Rejected while it is posted: what is sent is not known as posted yet.
  drafts.forgetGone([gone], new Set(["R1"]));
  assert.equal(pull.comments.length, 0);
  drafts.clearPosted(before, [], findings);
  edits.set("F2", "my F2, changed since");
  drafts.forgetGone([gone]);
  assert.deepEqual(
    pull.comments.map(({ body }) => body),
    ["my F2, changed since"],
  );
});

test("an edit of a comment that a post left behind goes on at its new place", async (t) => {
  t.mock.method(globalThis, "fetch", async () => new Response("{}"));
  const drafts = reviewDrafts({ onRedraw() {} });
  const pr = { id: "R1", number: 7, findings: [] };
  const pull = drafts.pullOf(7);
  const [sent, left] = [{ body: "sent" }, { body: "left" }];
  pull.comments = [sent, left];
  pull.editing = { index: 1, text: "left, and more", was: "left" };
  drafts.clearPosted(pr, [sent], []);
  assert.deepEqual(pull.comments, [left]);
  assert.deepEqual(pull.editing, { index: 0, text: "left, and more", was: "left" });

  drafts.clearPosted(pr, [left], []);
  assert.equal(pull.editing, null);
});
