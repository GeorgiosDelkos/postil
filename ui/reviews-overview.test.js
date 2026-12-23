import assert from "node:assert/strict";
import test from "node:test";
import {
  REVIEWS_PANE_DEFAULTS,
  REVIEWS_PANE_LIMITS,
  autoPrVerdict,
  asSent,
  commenterOf,
  collectPrPipelines,
  collectReviewRuns,
  collectReviewSummary,
  dragReviewsPane,
  draftsLeftAfterPost,
  filterReviews,
  fitReviewsPanes,
  formatPrReviewFixInstructions,
  pruneStale,
  resetReviewsPane,
  stepReviewsPane,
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

const statusOf = (note) => {
  if (note.state === "resolved") return { kind: "resolved", label: "Resolved", tone: "done" };
  if (note.state === "working") return { kind: "working", label: "Working", tone: "busy" };
  if (note.state === "done") return { kind: "addressed", label: "Addressed in R1", tone: "done" };

  return { kind: "open", label: "Open", tone: "idle" };
};

test("fitReviewsPanes, dragReviewsPane, stepReviewsPane, and resetReviewsPane stay within bounds", () => {
  assert.deepEqual(fitReviewsPanes({ list: 100 }, 1200), { list: REVIEWS_PANE_LIMITS.list[0] });
  assert.deepEqual(fitReviewsPanes({ list: 900 }, 1200), { list: REVIEWS_PANE_LIMITS.list[1] });
  // 760 less the 10 px gap and the detail's least 420.
  assert.deepEqual(fitReviewsPanes({ list: 500 }, 760), { list: 330 });

  // The pointer holds the gap's centre, 5 px right of the list.
  const dragged = dragReviewsPane({ list: 360 }, 405, 1200);
  assert.equal(dragged.list, 400);
  assert.equal(stepReviewsPane(dragged, 20, 1200).list, 420);
  assert.deepEqual(resetReviewsPane(), REVIEWS_PANE_DEFAULTS);
});

test("collectReviewRuns finds root runs that have peer reviews, newest first", () => {
  const r1 = { id: "R1", agent: "Claude", status: "ended", notes: ["N1"], entries: [] };
  const r2 = {
    id: "R2",
    agent: "Codex",
    status: "ended",
    review: { of: "R1", reviewer: 1, reviewers: 1 },
    entries: [
      {
        kind: "findings",
        findings: [{ id: "F1", path: "src/a.rs", line: 5, text: "Bug" }],
      },
      { kind: "ended", reason: "end_turn" },
    ],
  };
  const r3 = { id: "R3", agent: "Claude", status: "ended", notes: ["N2"], entries: [] };

  const items = collectReviewRuns({ knownViews: [r1, r2, r3] });
  assert.equal(items.length, 1);
  assert.equal(items[0].id, "R1");
  assert.equal(items[0].findingsCount, 1);
});

test("collectPrPipelines, collectReviewSummary, and filterReviews filter accurately", () => {
  const notes = [
    makeNote("N1", { state: "open", path: "src/auth.rs", body: "Validate JWT expiry" }),
    makeNote("N2", { state: "working", path: "src/db.rs", body: "Pool timeout" }),
    makeNote("N3", { state: "done", path: "src/ui.rs", body: "Align button" }),
    makeNote("N4", { state: "resolved", path: "README.md", body: "Fix typo" }),
  ];
  const pipelines = [
    {
      id: "P1",
      kind: "pullRequest",
      number: 99,
      title: "Hub UX overhaul",
      lane: "middle",
      status: "completed",
      findings: [{ id: "F1", path: "ui/hub.js", line: 12, text: "Check null" }],
    },
    { id: "P2", kind: "issue", number: 80, title: "Bug fix", lane: "easy", status: "running" },
  ];
  const prPipelines = collectPrPipelines(pipelines);
  assert.equal(prPipelines.length, 1);

  const summary = collectReviewSummary({ notes, statusOf, reviewRuns: [], prPipelines });
  assert.equal(summary.openCount, 1);
  assert.equal(summary.inRunCount, 1);
  assert.equal(summary.doneCount, 1);
  assert.equal(summary.resolvedCount, 1);
  assert.equal(summary.findingsCount, 1);
  // A pull request's findings are not the agent reviews' (the Agent Reviews pill counts those).
  assert.equal(summary.runFindingsCount, 0);
  assert.equal(summary.pendingPrCount, 1);

  const openOnly = filterReviews({
    notes,
    statusOf,
    reviewRuns: [],
    prPipelines,
    category: "notes",
    noteFilter: "open",
  });
  assert.equal(openOnly.notes.length, 1);
  assert.equal(openOnly.notes[0].id, "N1");
  assert.equal(openOnly.prPipelines.length, 0);

  const queryAuth = filterReviews({
    notes,
    statusOf,
    reviewRuns: [],
    prPipelines,
    query: "jwt",
  });
  assert.equal(queryAuth.notes.length, 1);
  assert.equal(queryAuth.notes[0].id, "N1");

  const prsOnly = filterReviews({
    notes,
    statusOf,
    reviewRuns: [],
    prPipelines,
    category: "prs",
    query: "overhaul",
  });
  assert.equal(prsOnly.prPipelines.length, 1);
  assert.equal(prsOnly.notes.length, 0);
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
  assert.doesNotMatch(noFindingsText("failed"), /yet/);
});

test("prReviewDock puts Mark ready first for a reviewed draft and never leads with posting again", () => {
  const done = { next: "ready" };
  // The stage says Mark ready, and nothing waits to be posted: it leads, Approve stands by.
  assert.deepEqual(prReviewDock({ ready: done }), { post: "aside", ready: "main", next: false });
  // Posted: posting again is in the drawer, Mark ready leads.
  assert.deepEqual(prReviewDock({ posted: true, ready: done }), {
    post: "more",
    ready: "main",
    next: false,
  });
  // A review not posted yet, which the stage waits for: Post leads, Mark ready stands by.
  assert.deepEqual(prReviewDock({ ready: { next: "submit" } }), {
    post: "main",
    ready: "aside",
    next: false,
  });
  // Something written waits to be posted: Post leads, Mark ready stands by.
  assert.deepEqual(prReviewDock({ drafted: true, ready: done }), {
    post: "main",
    ready: "aside",
    next: false,
  });
  // Findings open: the stage says fix, so Post and fix leads.
  assert.deepEqual(prReviewDock({ drafted: true, canFix: true, ready: { next: "fix" } }), {
    post: "main",
    ready: "aside",
    next: false,
  });
  // Posted, and the stage waits for something this dock does not do (a review of newer
  // commits, the checks, a fix it cannot start here): Mark ready stands by, asking, and the
  // dock's Next leads, so the dock is never left with no way on.
  for (const next of ["review", "fix-ci", "checks", "fix"]) {
    assert.deepEqual(prReviewDock({ posted: true, ready: { next } }), {
      post: "more",
      ready: "aside",
      next: true,
    });
  }

  // A run to answer, commits to push or work to see: no Mark ready, as in the stage's dock.
  for (const next of ["respond", "work", "push"]) {
    assert.deepEqual(prReviewDock({ posted: true, ready: { next } }), {
      post: "more",
      ready: null,
      next: true,
    });
    assert.deepEqual(prReviewDock({ ready: { next } }), { post: "main", ready: null, next: false });
  }

  // A ready pull request offers no Mark ready; once posted, nothing here leads but Next.
  assert.deepEqual(prReviewDock({}), { post: "main", ready: null, next: false });
  assert.deepEqual(prReviewDock({ posted: true }), { post: "more", ready: null, next: true });
  // Posted with findings kept: Post starts their fix, which still leads.
  assert.deepEqual(prReviewDock({ posted: true, canFix: true }), {
    post: "main",
    ready: null,
    next: false,
  });
  // Posted but not recorded: Post stays in view (it says Posted, disabled), Mark ready leads.
  assert.deepEqual(prReviewDock({ unrecorded: true, drafted: true, ready: done }), {
    post: "aside",
    ready: "main",
    next: false,
  });
  assert.deepEqual(prReviewDock({ unrecorded: true, drafted: true }), {
    post: "main",
    ready: null,
    next: false,
  });
  // A fix that failed to start after posting is retried first.
  assert.deepEqual(prReviewDock({ posted: true, pendingFix: true, ready: done }), {
    post: "main",
    ready: "aside",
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
