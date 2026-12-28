import assert from "node:assert/strict";
import test from "node:test";
import { markdownBlocks } from "./markdown.js";
import {
  autoPrVerdict,
  asSent,
  commenterOf,
  commentThreads,
  collectPrPipelines,
  draftsLeftAfterPost,
  formatPrReviewFixInstructions,
  pruneStale,
  movedSinceReview,
  draftsLeftOut,
  noteDetailDigest,
  shownCommit,
  verdictMeta,
  noFindingsText,
  partlyRead,
  postedReviewLine,
  prReviewDock,
} from "./reviews-overview.js";

const makeNote = (id, overrides = {}) => ({
  id,
  path: "src/app.rs",
  target: "lines",
  lines: { start: 10, end: 12 },
  body: "Check error handling",
  anchor: "found",
  state: "open",
  intent: "change",
  ...overrides,
});

test("collectPrPipelines keeps the pull requests' pipelines", () => {
  const pipelines = [
    { id: "P1", kind: "pullRequest", number: 99 },
    { id: "P2", kind: "issue", number: 80 },
  ];
  assert.deepEqual(
    collectPrPipelines(pipelines).map((pipeline) => pipeline.id),
    ["P1"],
  );
});

test("the diff comments added while a review was posted are kept, and only those", () => {
  const a = { path: "a.rs", line: 1, body: "x" };
  const alike = { path: "a.rs", line: 1, body: "x" };
  const added = { path: "b.rs", line: 2, body: "y" };
  assert.deepEqual(draftsLeftAfterPost([a, alike, added], [a, alike]), [added]);
  assert.deepEqual(draftsLeftAfterPost([a, added], [a, alike]), [added]);
  assert.deepEqual(draftsLeftAfterPost([alike], [a]), [alike], "alike, but not the one sent");
  assert.deepEqual(draftsLeftAfterPost(), []);
});

test("what was kept for reviews no longer listed goes, but not what the engineer wrote", () => {
  const map = new Map([
    ["R1", { text: "" }],
    ["R2", { text: "" }],
    ["R3", { text: "half a summary" }],
  ]);
  pruneStale(map, new Set(["R1"]), (v) => Boolean(v.text));
  assert.deepEqual([...map.keys()], ["R1", "R3"]);
  pruneStale(map, new Set());
  assert.deepEqual([...map.keys()], []);
});

test("the diff section says when the pull request moved on since its review", () => {
  assert.equal(movedSinceReview(null), null);
  assert.equal(movedSinceReview({ headOid: "abc1234567" }), null, "no review's diff");
  assert.equal(movedSinceReview({ headOid: "abc1234567", reviewedOid: "abc1234567" }), null);
  assert.equal(movedSinceReview({ reviewedOid: "abc1234567" }), null);
  assert.equal(
    movedSinceReview({ headOid: "def9876543", reviewedOid: "abc1234567" }),
    "The pull request has new commits since this review: this is the diff the review read, " +
      "at abc1234, and comments are posted on it.",
  );
});

test("the saved diff comments the review body had no room for stay drafts", () => {
  const sent = [{ body: "a" }, { body: "b" }, { body: "c" }];
  // Two findings came first: the drafts are comments 2 to 4; 0 is a finding left out.
  assert.deepEqual(draftsLeftOut(sent, 2, [0, 3, 4]), [{ body: "b" }, { body: "c" }]);
  assert.deepEqual(draftsLeftOut(sent, 2, []), []);
  assert.deepEqual(draftsLeftOut(), []);
});

test("a comment is saved with the commit of the diff it was written on", () => {
  assert.equal(shownCommit({ headOid: "new", reviewedOid: "old" }), "old");
  assert.equal(shownCommit({ headOid: "new" }), "new");
  assert.equal(shownCommit(null), null);
});

test("noteDetailDigest changes with what the detail shows of the run, not with each chunk", () => {
  const note = makeNote("N1");
  const card = { status: { kind: "working", label: "Working" } };
  const shown = { said: null, history: [{ kind: "tool", verb: "edit", state: "" }] };
  const tick1 = noteDetailDigest({
    note,
    card,
    run: { id: "R1", status: "running", total: 1 },
    shown,
    isEditing: false,
    saving: false,
  });
  const tick2 = noteDetailDigest({
    note,
    card,
    run: { id: "R1", status: "running", total: 2 },
    shown: structuredClone(shown),
    isEditing: false,
    saving: false,
  });
  // Built again on a chunk that shows nothing new, the detail would disarm its two-click
  // Delete and drop a click under way.
  assert.equal(tick1, tick2, "a chunk that changes nothing shown must leave the detail alone");
  const tick3 = noteDetailDigest({
    note,
    card,
    run: { id: "R1", status: "running", total: 3 },
    shown: { ...shown, said: "done" },
    isEditing: false,
    saving: false,
  });
  assert.notEqual(tick2, tick3, "what the agent said of the note must refresh note detail");

  const edit1 = noteDetailDigest({
    note,
    card,
    run: { id: "R1", status: "running", total: 1 },
    shown,
    isEditing: true,
    saving: false,
  });
  const edit2 = noteDetailDigest({
    note,
    card,
    run: { id: "R1", status: "running", total: 5 },
    shown: { ...shown, said: "done" },
    isEditing: true,
    saving: false,
  });
  assert.equal(edit1, edit2, "streaming must not clobber an active note edit");

  const editSaving = noteDetailDigest({
    note,
    card,
    run: { id: "R1", status: "running", total: 5 },
    isEditing: true,
    saving: true,
  });
  assert.notEqual(edit2, editSaving);
});

test("autoPrVerdict, verdictMeta, and formatPrReviewFixInstructions handle findings and clean PRs", () => {
  assert.equal(autoPrVerdict("running", 2), "comment");
  assert.equal(autoPrVerdict("failed", 0), "comment");
  assert.equal(autoPrVerdict("stopped", 0), "comment");
  assert.equal(autoPrVerdict("completed", 2), "requestChanges");
  assert.equal(autoPrVerdict("completed", 0), "approve");

  assert.equal(verdictMeta("requestChanges").tone, "attention");
  assert.equal(verdictMeta("approve").tone, "done");
  assert.equal(verdictMeta("comment").tone, "muted");

  const instructions = formatPrReviewFixInstructions(
    { number: 42 },
    {
      findings: [{ id: "F1", path: "src/a.rs", line: 12, body: "Avoid unwrap here." }],
      manualComments: [{ path: "src/b.rs", line: 4, side: "LEFT", body: "Restore old guard." }],
      summary: "Please cover with a unit test.",
    },
  );
  assert.match(instructions, /PR #42/);
  assert.match(instructions, /1\. \[F1\] src\/a\.rs:12 — Avoid unwrap here\./);
  assert.match(
    instructions,
    /2\. \[Manual comment\] src\/b\.rs:4 \(Old line\) — Restore old guard\./,
  );
  assert.match(instructions, /Reviewer notes: Please cover with a unit test\./);

  // An item that leaves a block of code open keeps the next one out of it.
  const body = "Use:\n\n```js\nlock();";
  const open = formatPrReviewFixInstructions(
    { number: 42 },
    {
      findings: [
        { id: "F1", body },
        { id: "F2", body: "Next." },
      ],
    },
  );
  const list = markdownBlocks(open).find(({ type }) => type === "list");
  assert.equal(list.items.length, 2);

  // One that starts with its code, closed as it should be, does too.
  const code = { id: "F1", body: "```js\nlock();\n```" };
  const both = formatPrReviewFixInstructions(
    { number: 42 },
    { findings: [code, { id: "F2", body: "Next." }] },
  );
  const [first] = markdownBlocks(both).find(({ type }) => type === "list").items;
  assert.equal(first.blocks[1].text, "lock();");
});

test("postedReviewLine says what a posted review went to GitHub as, and why by what was asked", () => {
  assert.equal(postedReviewLine(null), null);
  assert.equal(
    postedReviewLine({ verdict: "comment", requested: "approve", commentsCount: 0 }),
    "Posted as a comment (GitHub does not let you approve your own pull request) · no line comments",
  );
  // Asked to request changes, even with no line comments (a summary or general findings).
  assert.equal(
    postedReviewLine({ verdict: "comment", requested: "requestChanges", commentsCount: 0 }),
    "Posted as a comment (GitHub does not let you request changes on your own pull request) · no line comments",
  );
  // Asked as a comment (a review that had not ended), or a record from before `requested`.
  assert.equal(
    postedReviewLine({ verdict: "comment", requested: "comment", commentsCount: 2 }),
    "Posted as a comment · 2 line comments",
  );
  assert.equal(
    postedReviewLine({ verdict: "comment", commentsCount: 1 }),
    "Posted as a comment · 1 line comment",
  );
  assert.equal(
    postedReviewLine({ verdict: "approve", requested: "approve", commentsCount: 0 }),
    "Posted as an approval · no line comments",
  );
  assert.equal(
    postedReviewLine({ verdict: "requestChanges", commentsCount: 3 }),
    "Posted as a request for changes · 3 line comments",
  );
});

test("noFindingsText waits only while the review still runs", () => {
  assert.equal(noFindingsText("running"), "No findings yet.");
  assert.equal(noFindingsText("completed"), "The reviewers found nothing to raise.");
  assert.match(noFindingsText("failed"), /failed before/);
  assert.match(noFindingsText("stopped"), /stopped before/);
});

test("prReviewDock has one lead for a review that did not run to its end", () => {
  const lead = (standing) => {
    const { post, ready, retry, next } = prReviewDock({ canRetry: true, ...standing });

    return { post, ready, retry, next };
  };

  // Nothing to post: Retry leads, and Post, which would be off, stands by.
  assert.deepEqual(lead({ empty: true }), {
    post: "aside",
    ready: null,
    retry: "main",
    next: false,
  });
  // Something found or written: posting it leads.
  assert.deepEqual(lead({ drafted: true }), {
    post: "main",
    ready: null,
    retry: "aside",
    next: false,
  });
  // Posted: posting again is no step forward, running it again is.
  assert.deepEqual(lead({ posted: true, drafted: true }), {
    post: "more",
    ready: null,
    retry: "main",
    next: false,
  });
  assert.deepEqual(lead({ empty: true, ready: { next: "ready" } }), {
    post: "aside",
    ready: "main",
    retry: "aside",
    next: false,
  });
  // Posted, though the server could not record it: Post says so, off, and does not lead.
  assert.equal(lead({ unrecorded: true, drafted: true }).retry, "main");
  // A run of it still being stopped: its Stop leads, and Retry waits for its end.
  assert.deepEqual(lead({ empty: true, live: true, ready: { next: "ready" } }), {
    post: "aside",
    ready: "aside",
    retry: null,
    next: false,
  });
  // It cannot run again: nothing leads, so the way on is to what waits.
  assert.equal(prReviewDock({ empty: true }).next, true);
  // A fix still to start leads whatever else there is.
  assert.equal(lead({ posted: true, pendingFix: true, empty: true }).retry, "aside");
});

test("prReviewDock puts Mark ready first for a reviewed draft and never leads with posting again", () => {
  const done = { next: "ready" };
  // The stage says Mark ready, and nothing waits to be posted: it leads, Approve stands by.
  assert.deepEqual(prReviewDock({ ready: done }), {
    post: "aside",
    ready: "main",
    retry: null,
    next: false,
  });
  // Posted: posting again is in the drawer, Mark ready leads.
  assert.deepEqual(prReviewDock({ posted: true, ready: done }), {
    post: "more",
    ready: "main",
    retry: null,
    next: false,
  });
  // A review not posted yet, which the stage waits for: Post leads, Mark ready stands by.
  assert.deepEqual(prReviewDock({ ready: { next: "submit" } }), {
    post: "main",
    ready: "aside",
    retry: null,
    next: false,
  });
  // Something written waits to be posted: Post leads, Mark ready stands by.
  assert.deepEqual(prReviewDock({ drafted: true, ready: done }), {
    post: "main",
    ready: "aside",
    retry: null,
    next: false,
  });
  // Findings open: the stage says fix, so Post and fix leads.
  assert.deepEqual(prReviewDock({ drafted: true, canFix: true, ready: { next: "fix" } }), {
    post: "main",
    ready: "aside",
    retry: null,
    next: false,
  });
  // Posted, and the stage waits for something this dock does not do (a review of newer
  // commits, the checks, a fix it cannot start here): Mark ready stands by, asking, and the
  // dock's Next leads, so the dock is never left with no way on.
  for (const next of ["review", "fix-ci", "checks", "fix"]) {
    assert.deepEqual(prReviewDock({ posted: true, ready: { next } }), {
      post: "more",
      ready: "aside",
      retry: null,
      next: true,
    });
  }

  // A run to answer, commits to push or work to see: no Mark ready, as in the stage's dock.
  for (const next of ["respond", "work", "push"]) {
    assert.deepEqual(prReviewDock({ posted: true, ready: { next } }), {
      post: "more",
      ready: null,
      retry: null,
      next: true,
    });
    assert.deepEqual(prReviewDock({ ready: { next } }), {
      post: "main",
      ready: null,
      retry: null,
      next: false,
    });
  }

  // A ready pull request offers no Mark ready; once posted, nothing here leads but Next.
  assert.deepEqual(prReviewDock({}), { post: "main", ready: null, retry: null, next: false });
  assert.deepEqual(prReviewDock({ posted: true }), {
    post: "more",
    ready: null,
    retry: null,
    next: true,
  });
  // Posted with findings kept: Post starts their fix, which still leads.
  assert.deepEqual(prReviewDock({ posted: true, canFix: true }), {
    post: "main",
    ready: null,
    retry: null,
    next: false,
  });
  // Posted but not recorded: Post stays in view (it says Posted, disabled), Mark ready leads.
  assert.deepEqual(prReviewDock({ unrecorded: true, drafted: true, ready: done }), {
    post: "aside",
    ready: "main",
    retry: null,
    next: false,
  });
  assert.deepEqual(prReviewDock({ unrecorded: true, drafted: true }), {
    post: "main",
    ready: null,
    retry: null,
    next: false,
  });
  // A fix that failed to start after posting is retried first.
  assert.deepEqual(prReviewDock({ posted: true, pendingFix: true, ready: done }), {
    post: "main",
    ready: "aside",
    retry: null,
    next: false,
  });
});

test("a review given only a part of the diff names the files left out", () => {
  assert.equal(partlyRead(undefined), null);

  const one = partlyRead({ files: ["src/a.rs"], more: 0 });
  assert.match(one.text, /^Partial review: .* 1 file was cut or left out, .*: src\/a\.rs\.$/);

  const many = partlyRead({ files: ["a", "b", "c", "d", "e", "f"], more: 4 });
  assert.match(many.text, /10 files were cut or left out, .*: a, b, c, d, e and 5 more\.$/);
  assert.equal(many.all, "a\nb\nc\nd\ne\nf\nand 4 more");
});

test("a commenter's link to the repository is said, and only its own people count as ours", () => {
  for (const association of ["OWNER", "MEMBER", "COLLABORATOR"]) {
    assert.equal(commenterOf({ association }).ours, true, association);
  }
  for (const association of ["CONTRIBUTOR", "FIRST_TIME_CONTRIBUTOR", "FIRST_TIMER", "NONE"]) {
    assert.equal(commenterOf({ association }).ours, false, association);
  }

  assert.equal(commenterOf({ association: "NONE" }).says, "no link to the repository");
  for (const unknown of [{}, { association: "" }, { association: "MANNEQUIN" }]) {
    assert.deepEqual(commenterOf(unknown), { says: "link to the repository unknown", ours: false });
  }
});

test("a comment from outside is shown as it is sent, with what cannot be seen written out", () => {
  assert.equal(asSent("Fix it. <!-- and more -->\n[a]: b"), "Fix it. <!-- and more -->\n[a]: b");
  assert.equal(asSent("a\u200bb\u202ec\u{e0041}d\ufe01"), "a[U+200B]b[U+202E]c[U+E0041]d[U+FE01]");
  assert.equal(asSent("👩\u200d💻 ❤\ufe0f é"), "👩\u200d💻 ❤\ufe0f é");
});

test("a pull request's comments are read by conversation, the resolved ones apart", () => {
  const comment = (id, more) => ({ id, body: id, ...more });
  const { open, resolved } = commentThreads([
    comment("rc-1"),
    comment("rc-2", { resolved: true }),
    comment("rc-3", { replyTo: "rc-1" }),
    comment("rc-4", { replyTo: "rc-2", resolved: true }),
    comment("rc-5", { replyTo: "rc-gone" }),
    comment("rc-6", { replyTo: "rc-5" }),
    comment("IC_1"),
  ]);
  const ids = (comments) => comments.map(({ id }) => id);
  assert.deepEqual(ids(open), ["rc-1", "rc-3", "rc-5", "rc-6", "IC_1"]);
  assert.deepEqual(ids(resolved), ["rc-2", "rc-4"]);
});
