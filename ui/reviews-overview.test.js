import assert from "node:assert/strict";
import test from "node:test";
import {
  REVIEWS_PANE_DEFAULTS,
  REVIEWS_PANE_LIMITS,
  collectPrPipelines,
  collectReviewRuns,
  collectReviewSummary,
  dragReviewsPane,
  filterReviews,
  fitReviewsPanes,
  resetReviewsPane,
  stepReviewsPane,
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
  assert.deepEqual(fitReviewsPanes({ list: 500 }, 760), { list: 332 });
  const dragged = dragReviewsPane({ list: 360 }, 404, 1200);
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
