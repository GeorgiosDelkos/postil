import assert from "node:assert/strict";
import test from "node:test";

import { latestOfThreads, threadEnd, threadOf, threadTip, followTip } from "./run-threads.js";
import {
  agentSaid,
  closingText,
  pullTextOf,
  replyShown,
  reportNotice,
  withoutReport,
  replyText,
} from "./run-reply.js";
import { reviewKey, reviewOf, reviewOutcome, stageReason } from "./run-review.js";
import {
  changedFiles,
  fileStats,
  freshAgent,
  groupNotes,
  liveRunActivity,
  liveRunDoing,
  noteDialogKey,
  noteHistory,
  noteStatus,
  notStartedWarning,
  planProgress,
  prLiveRunKey,
  runSummary,
  runStatus,
  runOf,
  threadKey,
  turnLabel,
} from "./status.js";

const open = (id, path = "a.rs") => ({ id, path, state: { kind: "open" } });
const sent = (id, run, path = "a.rs") => ({ id, path, state: { kind: "sent", run } });
const resolved = (id, run) => ({ id, path: "a.rs", state: { kind: "resolved", run } });
const run = (id, status, entries = [], notes = []) => ({ id, status, entries, notes });
const said = (text) => ({ kind: "message", text, message: null });
const ended = (reason) => ({ kind: "ended", reason });
const tool = (id, kind, path, output = [], status = "completed") => ({
  kind: "tool",
  id,
  title: `${kind} ${path}`,
  tool: kind,
  status,
  places: [{ path, line: null }],
  output,
});
const diff = (path, oldText, newText) => ({ type: "diff", path, oldText, newText });

test("a note's run is the one it was sent in, or the live run carrying it", () => {
  const r1 = run("R1", "ended");
  const r2 = run("R2", "running", [], ["N2"]);
  const runs = new Map([["R1", r1]]);
  assert.equal(runOf(sent("N1", "R1"), runs, [r2]), r1);
  assert.equal(runOf(sent("N1", "R2"), runs, [r2]), r2, "the live view wins over the cache");
  assert.equal(runOf(open("N2"), runs, [r2]), r2, "not marked sent yet");
  assert.equal(runOf(open("N3"), runs, [r2]), null, "not in the run");
  assert.equal(runOf(open("N2"), runs, [run("R2", "ended", [], ["N2"])]), null, "a refused turn");
  assert.equal(runOf(sent("N1", "R9"), runs, [r2]), null, "not read yet");

  // Threads run side by side: a note of an older run under way shows that run, not the latest.
  const r3 = run("R3", "running", [], ["N3"]);
  assert.equal(runOf(open("N2"), runs, [r2, r3]), r2);
});

test("a thread is its run of notes and the follow-ups after it, in order", () => {
  const follow = (id, of, status = "ended") => ({
    ...run(id, status),
    followUp: { of, text: "more" },
  });
  const views = [
    follow("R5", "R3"),
    run("R1", "ended"),
    follow("R3", "R1"),
    { ...run("R4", "ended"), review: { of: "R3", reviewer: 1, reviewers: 1 } },
    run("R2", "ended"),
    follow("R7", "R6"),
  ];
  const ids = (id) => threadOf(id, views).map((view) => view.id);
  assert.deepEqual(ids("R1"), ["R1", "R3", "R5"]);
  assert.deepEqual(ids("R5"), ["R1", "R3", "R5"], "from any run of it");
  assert.deepEqual(ids("R2"), ["R2"]);
  assert.deepEqual(ids("R7"), ["R7"], "its earlier run not read yet");
  assert.deepEqual(ids("R9"), []);
  const latest = latestOfThreads(views);
  assert.deepEqual(
    Object.fromEntries([...latest].map(([root, view]) => [root, view.id])),
    { R1: "R5", R2: "R2", R7: "R7" },
    "each thread's latest run, reviews left out",
  );

  const live = follow("R3", "R1", "running");
  live.notes = ["N1"];
  assert.equal(
    runOf(sent("N1", "R1"), new Map(), [live]),
    live,
    "a follow-up under way shows on its notes",
  );
  assert.equal(runOf(sent("N2", "R1"), new Map(), [live]), null);
});

test("the changes view follows its thread to the latest turn, and once more as it ends", () => {
  const follow = (id, of, status = "ended") => ({
    ...run(id, status),
    followUp: { of, text: "more" },
  });
  const r7 = run("R7", "ended");
  assert.deepEqual(threadTip("R7", "R7", [r7]), { from: "R7", to: "R7", settled: true });
  assert.equal(threadTip("R7", "R7", [r7, follow("R8", "R7")]), null, "an earlier turn alone");
  assert.equal(threadTip("R9", "R9", [r7]), null, "a run not read");
  const followed = threadTip("R7", "R7", [r7]);
  assert.equal(followTip(followed, [r7]), null, "nothing new");

  // A follow-up starts: the view goes to it, and once more as it ends.
  const live = followTip(followed, [r7, follow("R8", "R7", "running")]);
  assert.deepEqual(live, { from: "R7", to: "R8", settled: false });
  assert.equal(followTip(live, [r7, follow("R8", "R7", "running")]), null, "still under way");
  assert.deepEqual(followTip(live, [r7, follow("R8", "R7")]), {
    from: "R7",
    to: "R8",
    settled: true,
  });
  // A follow-up that started and ended between two reads goes straight to its end.
  assert.deepEqual(followTip(followed, [r7, follow("R8", "R7")]), {
    from: "R7",
    to: "R8",
    settled: true,
  });

  // A review of the thread is no turn of it.
  const review = { ...run("R8", "running"), review: { of: "R7", reviewer: 1, reviewers: 1 } };
  assert.equal(followTip(followed, [r7, review]), null);
  // A range whose end the thread no longer holds (the cache let it go) stands.
  assert.equal(followTip({ from: "R7", to: "R6", settled: true }, [r7]), null);
});

test("a note's status follows its run", () => {
  const status = (note, r) => noteStatus(note, r).label;
  assert.equal(status(open("N1"), null), "Open");
  assert.equal(status(sent("N1", "R4"), null), "Sent in R4");
  assert.equal(status(open("N1"), run("R1", "starting")), "Starting");
  assert.equal(status(sent("N1", "R1"), run("R1", "running")), "Working");
  assert.equal(status(sent("N1", "R1"), run("R1", "cancelling")), "Stopping");
  assert.equal(status(sent("N1", "R1"), run("R1", "waiting")), "Needs you");
  assert.equal(status(sent("N1", "R1"), run("R1", "failed")), "Failed in R1");
  assert.equal(status(sent("N1", "R1"), run("R1", "unfinished")), "Unfinished in R1");
  const done = [said("All done.\nN1: fixed it"), ended("end_turn")];
  assert.equal(status(sent("N1", "R1"), run("R1", "ended", done)), "Addressed in R1");
  assert.equal(status(sent("N2", "R1"), run("R1", "ended", done)), "No word in R1");
  const stopped = [said("N1: half done"), ended("cancelled")];
  assert.equal(status(sent("N1", "R1"), run("R1", "ended", stopped)), "Stopped in R1");
  assert.equal(
    status(open("N1"), run("R1", "ended", [ended("refusal")])),
    "Open",
    "a note the agent never took is open again",
  );
  assert.equal(
    status(resolved("N1", "R1"), run("R1", "failed")),
    "Resolved",
    "the engineer's word wins",
  );
  assert.equal(status(resolved("N1"), null), "Resolved");
  assert.equal(
    runStatus(resolved("N1", "R1"), run("R1", "failed")).label,
    "Failed in R1",
    "its run's own status",
  );
  assert.equal(runOf(resolved("N1", "R1"), new Map([["R1", run("R1", "ended")]]), [])?.id, "R1");
});

test("the agent's line about a note is read in the forms agents write", () => {
  const line = (text, id = "N3") => agentSaid(run("R1", "ended", [said(text)]), id);
  assert.equal(line("N3: made it return Option"), "made it return Option");
  assert.equal(line("- N3 — made it return Option"), "made it return Option");
  assert.equal(line("* **N3**: made it return Option"), "made it return Option");
  assert.equal(line("**N3:** made it return Option"), "made it return Option");
  assert.equal(line("1. [N3] - made it return Option"), "made it return Option");
  assert.equal(line("2) `N3`: made it return Option"), "made it return Option");
  // Claude's own line, 2026-11-23: the place in brackets between the id and the colon.
  assert.equal(
    line("- **N1** (`src/acp.rs:36-37`): No change. These two lines declare.", "N1"),
    "No change. These two lines declare.",
  );
  assert.equal(line("N3 (src/math.rs:7) — returns Option now"), "returns Option now");
  assert.equal(line("N30: something else"), null, "N3 is not N30");
  assert.equal(line("See N3: it was hard"), null, "only at the start of a line");
  assert.equal(line("N3:"), null, "an empty line says nothing");
  assert.equal(line("N3: first\n\nSummary:\nN3: last"), "last", "the last line wins");
  assert.equal(line("__N3__: made it return Option"), "made it return Option");
  assert.equal(line("- __N1__ (src/a.rs:1): Fixed", "N1"), "Fixed");
  const parts = [said("Summary\n- N"), said("3: split across parts")];
  assert.equal(agentSaid(run("R1", "ended", parts), "N3"), "split across parts");
  let growing = run("R2", "running", [said("N1: initial")]);
  assert.equal(agentSaid(growing, "N1"), "initial");
  growing = { ...growing, entries: [...growing.entries, said("\nN1: updated")] };
  assert.equal(agentSaid(growing, "N1"), "updated");
});

test("plan progress counts the completed steps of the latest plan", () => {
  const steps = (...statuses) => statuses.map((status, i) => ({ content: `s${i}`, status }));
  const plan = { kind: "plan", steps: steps("completed", "in_progress", "pending") };
  assert.deepEqual(planProgress(run("R1", "running", [plan])), { done: 1, total: 3 });
  assert.equal(planProgress(run("R1", "running", [])), null);
});

test("a note's history is the run's tool calls on its file and the plan steps naming it", () => {
  const note = sent("N3", "R1", "src/math.rs");
  const entries = [
    tool("t1", "read", "src/math.rs"),
    tool("t2", "read", "src/other.rs"),
    tool("t3", "edit", "src/math.rs", [diff("src/math.rs", "a\nb\n", "a\nc\nd\n")]),
    {
      kind: "plan",
      steps: [
        { content: "Fix N3 in divide", status: "completed" },
        { content: "Fix N30", status: "pending" },
      ],
    },
  ];
  const r = run("R1", "ended", entries);
  assert.deepEqual(
    noteHistory(note, r).map((step) =>
      step.kind === "tool" ? `${step.verb} ${step.state}` : step.text,
    ),
    ["read done", "edit +2 -1", "Fix N3 in divide"],
  );
  assert.deepEqual(fileStats(note, r), { added: 2, removed: 1 });
  assert.equal(fileStats(sent("N4", "R1", "src/none.rs"), r), null);

  // A call that names the file only in its diff concerns it too.
  const moved = {
    ...tool("t4", "other", "x"),
    places: [],
    output: [diff("src/math.rs", null, "z\n")],
  };
  assert.equal(noteHistory(note, run("R1", "ended", [moved])).length, 1);
});

test("a folder note's history is the run's tool calls on any file below its folder", () => {
  const note = { ...sent("N1", "R1", "src/acp"), target: "folder" };
  const entries = [
    tool("t1", "read", "src/acp/wire.rs"),
    tool("t2", "edit", "src/acp.rs", [diff("src/acp.rs", "a\n", "b\n")]),
    tool("t3", "edit", "src/acp/deep/x.rs", [diff("src/acp/deep/x.rs", "a\n", "a\nb\n")]),
  ];
  const r = run("R1", "ended", entries);
  assert.deepEqual(
    noteHistory(note, r).map((step) => `${step.verb} ${step.target}`),
    ["read src/acp/wire.rs", "edit src/acp/deep/x.rs"],
  );
  assert.deepEqual(fileStats(note, r), { added: 1, removed: 0 });
});

test("a folder note's changed files are listed once each, in the order first changed", () => {
  const note = { ...sent("N1", "R1", "src"), target: "folder" };
  const entries = [
    tool("t1", "edit", "src/b.rs", [diff("src/b.rs", "a\n", "a\nb\n")]),
    tool("t2", "edit", "src/a.rs", [diff("src/a.rs", "a\nb\n", "c\n")]),
    tool("t3", "edit", "src/b.rs", [diff("src/b.rs", "a\nb\n", "a\nb\nc\n")]),
    tool("t4", "edit", "lib/x.rs", [diff("lib/x.rs", null, "x\n")]),
    // An edit that did not finish changed nothing yet.
    tool("t5", "edit", "src/c.rs", [diff("src/c.rs", null, "c\n")], "in_progress"),
  ];
  assert.deepEqual(changedFiles(note, run("R1", "ended", entries)), [
    { path: "src/b.rs", added: 2, removed: 0 },
    { path: "src/a.rs", added: 1, removed: 2 },
  ]);
});

test("notes are grouped as in the run, open, done newest run first, and resolved", () => {
  const notes = [
    sent("N1", "R1"),
    open("N2"),
    sent("N3", "R3"),
    sent("N4", "R2"),
    open("N5"),
    resolved("N6", "R3"),
  ];
  const kinds = {
    N1: "addressed",
    N2: "open",
    N3: "working",
    N4: "failed",
    N5: "open",
    N6: "resolved",
  };
  const groups = groupNotes(notes, (note) => ({ kind: kinds[note.id] }));
  const ids = (list) => list.map((note) => note.id);
  assert.deepEqual(ids(groups.inRun), ["N3"]);
  assert.deepEqual(ids(groups.open), ["N2", "N5"]);
  assert.deepEqual(ids(groups.done), ["N4", "N1"]);
  assert.deepEqual(ids(groups.resolved), ["N6"]);
});

test("a run's latest review: its stages, findings, and the judge's verdict on each", () => {
  const stage = (id, reviewer, reviewers, status, entries) => ({
    id,
    status,
    notes: ["N1"],
    entries,
    review: { of: "R1", reviewer, reviewers },
  });
  const found = (...findings) => ({ kind: "findings", findings, problem: null });
  const finding = (id, text) => ({ id, note: "N1", path: "a.rs", line: 1, text, fix: null });
  const old = stage("R2", 1, 1, "ended", [found(finding("F1", "an old review"))]);
  const proposer = stage("R4", 1, 2, "ended", [
    found(finding("F1", "too short"), finding("F2", "no test")),
  ]);
  const judging = stage("R5", 2, 2, "running", [said("F1: accepted - said more")]);
  const other = { id: "R3", status: "ended", notes: [], entries: [], review: null };

  assert.equal(reviewOf("R1", [other]), null, "never reviewed");
  const live = reviewOf("R1", [old, other, judging, proposer]);
  assert.deepEqual(
    live.stages.map((view) => view.id),
    ["R4", "R5"],
    "the latest chain only",
  );
  assert.deepEqual(
    live.findings.map((item) => [item.id, item.from, item.verdict.word]),
    [
      ["F1", "R4", "accepted"],
      ["F2", "R4", "judging"],
    ],
  );
  assert.equal(live.findings[0].verdict.text, "accepted - said more");
  const writing = { ...judging, entries: [said("F1: a")] };
  assert.equal(reviewOf("R1", [proposer, writing]).findings[0].verdict.word, "judging");

  const ended = reviewOf("R1", [
    proposer,
    { ...judging, status: "ended", entries: [said("F1: Rejected - fine as is\nF2: added one")] },
  ]);
  assert.deepEqual(
    ended.findings.map((item) => item.verdict.word),
    ["rejected", "answered"],
  );

  // As the server reads a judge (src/lane.rs, `parse_verdicts`), and "open" for one left.
  const ruled = (line) => {
    const entries = [said(line)];

    return reviewOf("R1", [proposer, { ...judging, status: "ended", entries }]).findings[0].verdict;
  };
  for (const line of [
    "F1: `accepted` - x",
    "- **F1:** _accepted_ - x",
    "1. F1 (a.rs:3): accepted - x",
    "> f01: Accepted - x",
    "`F1: accepted - x`",
    "F1 - accepted - x",
    "F1: accepted - x\nF1. see above",
  ]) {
    assert.equal(ruled(line).word, "accepted", line);
  }

  assert.deepEqual(ruled("### F1: open - it needs a migration"), {
    word: "open",
    text: "open - it needs a migration",
  });
  assert.equal(ruled("F1: accepted\nF1: rejected - no").word, "rejected");
  assert.equal(ruled("F12: accepted - x").word, "no word");
  assert.equal(ruled("F1x: accepted - x").word, "no word");
  const silent = reviewOf("R1", [proposer, { ...judging, status: "ended", entries: [] }]);
  assert.equal(silent.findings[0].verdict.word, "no word");
  assert.equal(
    reviewOf("R1", [proposer]).findings[0].verdict.word,
    "waiting",
    "the judge has not started",
  );
  const failed = { ...proposer, status: "failed" };
  assert.deepEqual(
    reviewOf("R1", [failed]).findings[0].verdict,
    { word: "not judged", text: "the review stopped after R4" },
    "a stage that failed ends the review before its judge",
  );
  assert.equal(reviewOf("R1", [old]).findings[0].verdict.word, "not judged", "a single reviewer");

  const unreadable = stage("R6", 1, 1, "ended", [
    { kind: "findings", findings: [], problem: "no block" },
  ]);
  assert.deepEqual(reviewOf("R1", [unreadable]).problems, ["R6: no block"]);
});

// `total` is set as the Rust process sets it (src/run/log.rs, `RunView`): a key that read it
// would change on every entry.
const streaming = (id, status, entries, extra = {}) => ({
  ...run(id, status, entries, ["N1"]),
  agent: "Claude",
  total: entries.length,
  ...extra,
});

test("an ask is answered when its run ends well, with no line naming it", () => {
  const ask = { ...sent("N1", "R1"), intent: "ask" };
  const status = (r) => runStatus(ask, r);
  const answer = [said("It returns early because the list is empty."), ended("end_turn")];
  assert.deepEqual(status(run("R1", "ended", answer)), {
    kind: "answered",
    label: "Answered in R1",
    tone: "done",
  });
  assert.equal(status(run("R1", "ended", [ended("cancelled")])).label, "Stopped in R1");
  assert.equal(status(run("R1", "failed")).label, "Failed in R1");
  assert.equal(status(run("R1", "running")).label, "Working");
  assert.equal(
    noteStatus({ ...ask, state: { kind: "resolved", run: "R1" } }, run("R1", "ended", answer))
      .label,
    "Resolved",
  );
  const groups = groupNotes([ask], () => status(run("R1", "ended", answer)));
  assert.deepEqual(groups.done, [ask], "an answered ask is done");
});

test("an ask's dialog is drawn again as its answer streams, and on an undone edit", () => {
  const ask = { ...sent("N1", "R1"), intent: "ask" };
  const shown = [false, "Claude", [], true];
  const key = (entries, problem = null) =>
    noteDialogKey(ask, { ...streaming("R1", "running", entries), problem }, null, shown);
  const start = [said("It returns")];
  const drawn = key(start);
  assert.notEqual(key([...start, said(" early.")]), drawn, "the answer it shows whole");
  assert.notEqual(
    key(start, "the agent changed files, though it may only read: its changes were undone"),
    drawn,
    "the notice above the answer",
  );

  // A change note's dialog shows only the agent's line about it, not the reply.
  const change = sent("N1", "R1");
  const changeKey = (entries) =>
    noteDialogKey(change, streaming("R1", "running", entries), null, shown);
  assert.equal(changeKey([...start, said(" early.")]), changeKey(start));
});

test("the note dialog keeps its key while its run streams what the dialog does not show", () => {
  const note = sent("N1", "R1");
  const shown = [true, "Claude", ["Codex"], true];
  const key = (entries, status = "running", review = null) =>
    noteDialogKey(note, streaming("R1", status, entries), review, shown);
  const start = [said("Looking at it")];
  const drawn = key(start);
  assert.equal(key([...start, said(" and more")]), drawn, "a token of the reply");
  assert.equal(key([...start, { kind: "thought", text: "hm" }]), drawn, "a thought");
  assert.equal(key([...start, tool("t1", "read", "b.rs")]), drawn, "a tool call on another file");
  assert.notEqual(key([...start, tool("t1", "edit", "a.rs")]), drawn, "its file's history grows");
  assert.notEqual(key([...start, said("\nN1: fixed")]), drawn, "the agent's line about it");
  assert.notEqual(key(start, "waiting"), drawn, "the run's status");

  const stage = (entries) =>
    streaming("R2", "running", entries, { review: { of: "R1", reviewer: 1, reviewers: 1 } });
  const reviewed = (entries) => key(start, "running", reviewOf("R1", [stage(entries)]));
  assert.equal(
    reviewed([said("reading")]),
    reviewed([said("reading"), said(" on")]),
    "a reviewer's token",
  );
});

test("a judge writing its line changes the verdict's word only for the run dialog", () => {
  const stage = (id, reviewer, entries) =>
    streaming(id, "running", entries, { review: { of: "R1", reviewer, reviewers: 2 } });
  const finding = { id: "F1", note: "N1", path: "a.rs", line: 1, text: "too short", fix: null };
  const proposer = {
    ...stage("R2", 1, [{ kind: "findings", findings: [finding], problem: null }]),
    status: "ended",
  };
  const review = (line) => reviewOf("R1", [proposer, stage("R3", 2, [said(line)])]);
  const writing = review("F1: accepted - bec");
  const more = review("F1: accepted - because it");
  assert.deepEqual(reviewKey(more), reviewKey(writing), "the run dialog shows only the word");
  assert.notDeepEqual(reviewKey(review("F1: rejected - no")), reviewKey(writing), "a new word");
  const noteKey = (judged) =>
    noteDialogKey(sent("N1", "R1"), streaming("R1", "ended", []), judged, []);
  assert.notEqual(noteKey(more), noteKey(writing), "the note dialog shows the judge's line");
});

test("a review keeps each finding's team memory and says once why it had none", () => {
  const finding = (id, memory) => ({
    id,
    note: null,
    path: null,
    line: null,
    text: id,
    fix: null,
    memory,
  });
  const stage = (id, reviewer, memoryNotice, findings) => ({
    ...streaming(id, "ended", [{ kind: "findings", findings, problem: null }], {
      review: { of: "R1", reviewer, reviewers: 3 },
    }),
    memoryNotice,
  });
  const notice = "team memory could not be checked: hippius-mem is not installed on PATH";
  const review = reviewOf("R1", [
    stage("R2", 1, notice, [finding("F1", "mem_01A")]),
    stage("R3", 2, notice, [finding("F2", undefined)]),
    stage("R4", 3, null, []),
  ]);
  assert.deepEqual(
    review.findings.map((item) => item.memory),
    ["mem_01A", undefined],
  );
  assert.deepEqual(review.notices, [notice], "each notice once");
  assert.deepEqual(reviewOf("R1", [stage("R2", 1, null, [])]).notices, []);

  // A memory that arrives, or a notice, draws the dialogs again.
  const without = reviewOf("R1", [stage("R2", 1, null, [finding("F1", undefined)])]);
  const named = reviewOf("R1", [stage("R2", 1, null, [finding("F1", "mem_01A")])]);
  const noticed = reviewOf("R1", [stage("R2", 1, notice, [finding("F1", undefined)])]);
  assert.notDeepEqual(reviewKey(named), reviewKey(without));
  assert.notDeepEqual(reviewKey(noticed), reviewKey(without));
});

test("the run dialog keeps its key while the agent streams its reply and thoughts", () => {
  const thought = (text) => ({ kind: "thought", text });
  const edit = tool("t1", "edit", "a.rs", [], "in_progress");
  const start = [thought("Reading"), edit, said("Done")];
  const key = (entries, status = "running") => threadKey([streaming("R1", status, entries)]);
  const drawn = key(start);
  assert.equal(key([...start, said(" with it")]), drawn, "a token of the reply");
  assert.equal(key([thought("Reading a.rs"), edit, said("Done")]), drawn, "a token of a thought");
  assert.notEqual(
    key([...start, { ...edit, status: "completed" }]),
    drawn,
    "a step's card changes",
  );
  assert.notEqual(key([...start, thought("Then")]), drawn, "a new step");
  assert.notEqual(key(start, "cancelling"), drawn, "the run's status");
  assert.notEqual(
    key([thought("Reading"), edit]),
    key([thought("Reading"), edit, said("Done")]),
    "the reply shows",
  );
  assert.equal(replyText(streaming("R1", "ended", start)), "Done");
});

test("a turn's part of the key is kept per view of the run, and a newer view has its own", () => {
  const edit = tool("t1", "edit", "a.rs", [], "in_progress");
  const first = streaming("R1", "running", [said("On it"), edit]);
  const before = streaming("R0", "ended", [said("Done")]);
  const drawn = threadKey([before, first]);
  assert.equal(threadKey([before, first]), drawn, "the same views, drawn again");
  assert.equal(JSON.parse(drawn).length, 2, "one part per turn");

  // The store makes a new view with each fetch (run-store.js); the one before it is not changed.
  const grown = { ...first, entries: [...first.entries, { ...edit, status: "completed" }] };
  assert.notEqual(threadKey([before, grown]), drawn, "more entries");
  assert.notEqual(threadKey([before, { ...first, status: "waiting" }]), drawn, "another status");
  assert.notEqual(threadKey([before, { ...first, problem: "undone" }]), drawn, "a problem");

  // Why a follow-up's earlier conversation was not reopened (src/run/resume.rs).
  const notice = "Sent to a new Fake with the thread so far: the earlier conversation could not be";
  assert.notEqual(
    threadKey([before, { ...first, sessionNotice: notice }]),
    drawn,
    "a session notice",
  );
  assert.equal(threadKey([before, { ...first }]), drawn, "a view that shows the same");
  assert.equal(threadKey([before, first]), drawn, "the first view still reads as it did");
});

test("a review reads a stage's log anew when the log grows", () => {
  const stage = (id, reviewer, status, entries) => ({
    ...streaming(id, status, entries, { review: { of: "R1", reviewer, reviewers: 2 } }),
  });
  const finding = { id: "F1", note: "N1", path: "a.rs", line: 1, text: "short", fix: null };
  const start = [said("Reading")];
  const proposer = stage("R2", 1, "running", start);
  assert.deepEqual(reviewOf("R1", [proposer]).findings, []);

  // A log that grows is a new list beginning with the old one's entries.
  const found = [...start, { kind: "findings", findings: [finding], problem: null }];
  const waiting = reviewOf("R1", [stage("R2", 1, "ended", found)]);
  assert.deepEqual(
    waiting.findings.map((item) => [item.id, item.verdict.word]),
    [["F1", "waiting"]],
  );
  assert.deepEqual(reviewOf("R1", [proposer]).findings, [], "the older view reads as it did");
  const stops = [...start, { kind: "findings", findings: [finding], problem: "it stops here" }];
  const stopped = reviewOf("R1", [stage("R2", 1, "ended", stops)]);
  assert.equal(stopped.findings[0].verdict.word, "not judged");
  assert.deepEqual(stopped.problems, ["R2: it stops here"]);
  const refused = reviewOf("R1", [stage("R2", 1, "ended", [...found, ended("refusal")])]);
  assert.equal(refused.findings[0].verdict.word, "not judged", "a stage that did not end its turn");
  // Asked twice of one log, as each draw does.
  assert.deepEqual(reviewOf("R1", [stage("R2", 1, "ended", found)]), waiting);
});

test("a run whose agent is not started in its repository warns its follow-up, unlike another failure", () => {
  // The server logs `agentNotStarted` just before `failed` (src/run/start.rs).
  const why = "OpenCode is not started in this repository: the repository's .opencode/plugin";
  const refused = {
    ...run("R1", "failed", [{ kind: "agentNotStarted" }, { kind: "failed", error: why }]),
    agent: "OpenCode",
  };
  const exited = run("R2", "failed", [{ kind: "failed", error: "the agent exited: bye" }]);
  assert.match(
    notStartedWarning(refused),
    /^OpenCode is not started in this repository: a follow-up is refused too until that is fixed\. Fix it and send again, or start a new run with another agent\.$/,
  );
  assert.equal(notStartedWarning(exited), null);
  assert.equal(notStartedWarning(run("R3", "ended")), null);
  // A thread's stand-in for a run not read yet has no entries.
  assert.equal(notStartedWarning({ id: "R4", agent: "OpenCode" }), null);
});

test("an undone edit redraws the run dialog with its notice", () => {
  // The server sets the run's problem from the `undone` entry (src/run/log.rs, `apply`), live
  // and after a restart; the dialog shows it under the reply.
  const start = [said("It returns early.")];
  const text = "the agent changed files, though it may only read: its changes were undone";
  const drawn = threadKey([streaming("R1", "running", start)]);
  const undone = threadKey([
    streaming("R1", "running", [...start, { kind: "undone", text }], { problem: text }),
  ]);
  assert.notEqual(undone, drawn);
});

test("a run that started without team memory redraws its dialogs with the notice", () => {
  // The server sets `memoryNotice` as the agent starts (src/run.rs, `Runner::start`), with no
  // entry of its own: only the key shows it changed.
  const notice = {
    memoryNotice: "team memory was not given: hippius-mem is not installed on PATH",
  };
  const start = [said("Done")];
  assert.notEqual(
    threadKey([streaming("R1", "running", start, notice)]),
    threadKey([streaming("R1", "running", start)]),
    "the run dialog",
  );
  const note = sent("N1", "R1");
  const shown = [false, "Claude", [], true];
  assert.notEqual(
    noteDialogKey(note, streaming("R1", "running", start, notice), null, shown),
    noteDialogKey(note, streaming("R1", "running", start), null, shown),
    "the note's dialog",
  );
});

test("an analysis run's dialog redraws for what it was asked and for why nothing was stored", () => {
  // The server sets the problem from the `noAnalysis` entry (src/run/log.rs, `apply`).
  const asked = { analysis: { kind: "analyze" } };
  const ended = threadKey([streaming("R1", "ended", [], asked)]);
  assert.notEqual(ended, threadKey([streaming("R1", "ended", [])]), "the run's kind");
  const empty = "the analysis was empty";
  const nothing = threadKey([
    streaming("R1", "ended", [{ kind: "noAnalysis", problem: empty }], {
      ...asked,
      problem: empty,
    }),
  ]);
  assert.notEqual(nothing, ended);
});

const fenced = (json) => "```json\n" + json + "\n```";
const reportEntry = (report, problem = null) =>
  report ? { kind: "report", report } : { kind: "noReport", problem };

// The block as src/report.rs keeps it, closed in whichever way the agent closed it.
const report = fenced('{"steps": [], "checks": []}');

test("the report block the server read is left out of the reply, and only it", () => {
  assert.equal(withoutReport(`N1: done\n\n${report}`, report), "N1: done", "block last");
  // Spike S2 saw Grok go on working after its report in 3 of 10 runs.
  assert.equal(
    withoutReport(`N1: done\n\n${report}\nThen I ran the linter.`, report),
    "N1: done\n\nThen I ran the linter.",
    "text after the block stays",
  );

  // An example the agent showed before its report stays, whatever its shape.
  const config = fenced('{"port": 80}');
  assert.equal(
    withoutReport(`Use this:\n\n${config}\n\n${report}`, report),
    `Use this:\n\n${config}`,
  );
  assert.equal(withoutReport(`${report}\nAgain:\n${report}`, report), `${report}\nAgain:`);
  // The server reads only a fence that starts a line: the same text repeated inside a line is
  // prose, and stays.
  assert.equal(
    withoutReport(`N1: done\n\n${report}\n\nRepeated inline: ${report} end.`, report),
    `N1: done\n\nRepeated inline: ${report} end.`,
  );
  const unclosed = '```json\n{"checks": []}';
  assert.equal(
    withoutReport(`Done.\n${unclosed}\nThen I ran ruff.`, unclosed),
    "Done.\n\nThen I ran ruff.",
    "a block never closed",
  );
  assert.equal(withoutReport("N1: done", report), "N1: done", "a reply that does not hold it");
});

test("the reply keeps its json block when the run has no report", () => {
  const text = `Here is the config:\n\n${fenced('{"port": 80}')}`;
  const ran = (entries) => streaming("R1", "ended", [said(text), ...entries]);
  assert.equal(replyShown(ran([])), text, "a run with no report entry");
  assert.equal(replyShown(ran([reportEntry(null, "no steps and no checks")])), text);
  const block = fenced('{"port": 80}');
  const found = reportEntry({ steps: [], checks: [], cut: 0, block });
  assert.equal(replyShown(ran([found])), "Here is the config:");
});

test("the pull request an agent wrote is drawn once, as its title and text, not as marks", () => {
  const block =
    "<pull-request>\n<title>Cap the fee</title>\n<body>\nIt was never capped.\n</body>\n</pull-request>";
  const report = fenced('{"steps": [], "checks": []}');
  const text = `Done.\n\n${block}\n\n${report}`;
  const ran = (entries) => streaming("R1", "ended", [said(text), ...entries]);
  const pull = { kind: "pullText", title: "Cap the fee", body: "It was never capped.", block };
  assert.equal(pullTextOf(ran([])), null);
  assert.equal(pullTextOf(ran([pull])), pull);
  // Without its entry the reply is as the agent wrote it.
  assert.equal(replyShown(ran([])), text);
  const drawn = "Done.\n\n**Pull request: Cap the fee**\n\nIt was never capped.";
  assert.equal(replyShown(ran([pull])), `${drawn}\n\n${report}`, "the report stays");
  const found = reportEntry({ steps: [], checks: [], cut: 0, block: report });
  assert.equal(replyShown(ran([pull, found])), drawn, "both blocks are gone");

  // A block the reply holds only inside a line is not the one read.
  const inline = streaming("R1", "ended", [said(`See ${block} there.`), pull]);
  assert.equal(replyShown(inline), `See ${block} there.`);
});

test("the marks of a pull request's text are not shown while the reply is written", () => {
  const shown = (text, status = "running") => replyShown(streaming("R1", status, [said(text)]));
  const whole = "Done.\n\n<pull-request>\n<title>Cap it</title>\n<body>\nNever capped.\n</body>\n";
  const drawn = "Done.\n\n**Pull request: Cap it**\n\nNever capped.";
  assert.equal(shown(`${whole}</pull-request>`), drawn);
  assert.equal(shown(`${whole}</pull-request>And more.`), `${drawn}\n\nAnd more.`);
  assert.equal(shown("Done.\n\n<pull-request>\n<title>Cap"), "Done.\n\n**Pull request: Cap**");
  assert.equal(shown("Done.\n\n<pull-request>"), "Done.");
  assert.equal(shown(`${whole}</pull-req`), drawn, "a closing mark half written");
  const html = "```html\n</body>\n```";
  const holds = `${html}\n\n<pull-request>\n<title>Cap it</title>\n<body>\n${html}\n</body>\n`;
  const kept = `${html}\n\n**Pull request: Cap it**\n\n${html}`;
  assert.equal(shown(`${holds}</pull-request>`), kept, "the text's own </body> stays");
  assert.equal(shown(holds), kept);
  assert.equal(shown("See <pull-request> there."), "See <pull-request> there.");
  assert.equal(
    shown(whole, "ended"),
    whole.trim(),
    "ended without its entry, as the agent wrote it",
  );
});

test("a run's closing words are its last message, without its report", () => {
  const report = fenced('{"steps": [], "checks": []}');
  const call = { kind: "tool", id: "t1", tool: "edit", title: "Edit", status: "completed" };
  const entries = [said("Let me look."), call, said(`Capped the fee.\n\n${report}`)];
  const found = reportEntry({ steps: [], checks: [], cut: 0, block: report });
  assert.equal(closingText(streaming("R1", "ended", [...entries, found])), "Capped the fee.");
  assert.equal(closingText(streaming("R1", "ended", [call])), "");
});

test("the run dialog says when the report is missing or partly left out", () => {
  const ran = (entries) => streaming("R1", "ended", entries);
  assert.equal(reportNotice(ran([])), null, "a run with no report entry");
  assert.equal(
    reportNotice(ran([reportEntry(null, "the reply has no ```json block")])),
    "No report from the agent: the reply has no ```json block",
  );
  assert.equal(reportNotice(ran([reportEntry({ steps: [], checks: [], cut: 0 })])), null);
  assert.match(reportNotice(ran([reportEntry({ steps: [], checks: [], cut: 2 })])), /^2 parts/);
});

test("a report arriving redraws the run dialog, and note lines before it still count", () => {
  const start = [said("N1: renamed it")];
  const key = (entries) => threadKey([streaming("R1", "ended", entries)]);
  const report = reportEntry({ steps: [], checks: [], cut: 0 });
  assert.notEqual(key([...start, report]), key(start), "the report arrives");
  const withBlock = [said(`N1: renamed it\n\n${fenced('{"steps": [{"why": "N1: not this"}]}')}`)];
  assert.equal(agentSaid(streaming("R1", "ended", withBlock), "N1"), "renamed it");
});

test("a command that arrives after its call started redraws the run's Checks", () => {
  // Claude's adapter names the command on an update, after the call (src/run/log.rs).
  const report = reportEntry({
    steps: [],
    checks: [{ command: "cargo test", result: "passed" }],
    cut: 0,
    block: "",
  });
  const call = tool("c1", "execute", "Terminal");
  const key = (entries) => threadKey([streaming("R1", "ended", [call, ...entries, report])]);
  const named = { kind: "toolUpdate", id: "c1", command: "cargo test" };
  assert.notEqual(key([named]), key([]), "the claim now matches the call");
});

test("a follow-up went to a fresh agent only when its prompt told the thread first", () => {
  const turn = (prompt) => ({ prompt, followUp: { of: "R1", text: "and more" } });
  assert.equal(freshAgent(turn("and more")), false, "the words alone");
  assert.equal(freshAgent(turn("and more\n\nWhen you finish, end your reply…")), false);
  assert.equal(
    freshAgent(turn("You are continuing work another coding agent did…\n\nand more")),
    true,
  );
  assert.equal(freshAgent(turn("and more, and then")), true, "words that only start alike");
});

test("a run's summary says how it stands, how far it got, and what came of it", () => {
  const plan = (...statuses) => ({
    kind: "plan",
    steps: statuses.map((status, i) => ({ content: `step ${i}`, status })),
  });
  const execute = (id, command, exit, status = "completed") => ({
    ...tool(id, "execute", command, [], status),
    title: command,
    places: [],
    command,
    exit,
  });

  // Live with a plan: the bar fills by the plan.
  const working = runSummary(
    run("R1", "running", [
      plan("completed", "in_progress", "pending", "pending"),
      tool("t1", "read", "a.rs"),
    ]),
  );
  assert.equal(working.tone, "busy");
  assert.equal(working.text, "Working");
  assert.equal(working.progress, 0.25);
  assert.deepEqual(working.facts, [
    { label: "Plan 1 of 4", tone: "busy" },
    { label: "1 step", tone: "idle" },
  ]);

  // Live with no plan: nothing to measure by, so the bar runs on.
  assert.equal(runSummary(run("R1", "running", [tool("t1", "read", "a.rs")])).progress, null);

  // Ended: the bar is full; a failed command and the checks the report claimed are counted.
  const report = {
    kind: "report",
    report: {
      steps: [],
      checks: [
        { command: "cargo test", result: "passed" },
        { command: "cargo clippy", result: "passed" },
      ],
      cut: 0,
      block: "",
    },
  };
  const finished = runSummary(
    run("R1", "ended", [
      execute("c1", "cargo test", 0),
      execute("c2", "cargo clippy", 101),
      ended("end_turn"),
      report,
    ]),
  );
  assert.equal(finished.tone, "done");
  assert.equal(finished.progress, 1);
  assert.deepEqual(finished.facts, [
    { label: "2 steps · 1 failed", tone: "idle" },
    { label: "Checks · 1 failed, 1 passed", tone: "failed" },
  ]);

  // A check claimed but not in the log is unbacked, not failed.
  const unbacked = runSummary(
    run("R1", "ended", [
      ended("end_turn"),
      { ...report, report: { ...report.report, checks: [{ command: "make", result: "passed" }] } },
    ]),
  );
  assert.deepEqual(unbacked.facts.at(-1), {
    label: "Checks · 1 not found in the log",
    tone: "attention",
  });

  // A failed run says why, from its log's `failed` entry; any other run has no failure.
  const error = "the agent refused session/prompt: Internal error (-32603)";
  assert.equal(runSummary(run("R1", "failed", [{ kind: "failed", error }])).failure, error);
  assert.equal(finished.failure, null);

  // With no claimed check, the commands it ran are counted instead.
  const ran = runSummary(run("R1", "ended", [execute("c1", "ls", 0), ended("end_turn")]));
  assert.deepEqual(ran.facts.at(-1), { label: "Commands · 1 passed", tone: "done" });

  // The thread's review: its findings and verdicts, or that it is under way.
  const finding = (word) => ({ verdict: { word } });
  const reviewed = runSummary(run("R1", "ended", [ended("end_turn")]), {
    stages: [run("R2", "ended")],
    findings: [finding("accepted"), finding("rejected"), finding("no word")],
  });
  assert.deepEqual(reviewed.facts, [
    { label: "Review · 3 findings, 1 accepted, 1 rejected", tone: "attention" },
  ]);
  const reviewing = runSummary(run("R1", "ended", [ended("end_turn")]), {
    stages: [run("R2", "running")],
    findings: [],
  });
  assert.deepEqual(reviewing.facts, [{ label: "Review under way", tone: "busy" }]);

  const asking = { stages: [run("R2", "ended"), run("R3", "waiting")], findings: [] };
  assert.equal(reviewOutcome(asking).label, "Waiting for your answer…");
  assert.deepEqual(runSummary(run("R1", "ended", [ended("end_turn")]), asking).facts, [
    { label: "Review · waits for you", tone: "attention" },
  ]);
  const judged = { ...asking, findings: [finding("judging")] };
  assert.deepEqual(runSummary(run("R1", "ended", [ended("end_turn")]), judged).facts, [
    { label: "Review · 1 finding, waits for you", tone: "attention" },
  ]);
});

test("a thread's summary counts the steps of every turn, as Steps does, and says in how many", () => {
  const first = run("R1", "ended", [
    tool("t1", "read", "a.rs"),
    tool("t2", "edit", "a.rs"),
    { kind: "message", text: "Done.", message: null },
    ended("end_turn"),
  ]);
  const second = {
    ...run("R2", "ended", [tool("t3", "read", "b.rs"), ended("end_turn")]),
    followUp: { of: "R1", text: "More." },
  };
  assert.deepEqual(runSummary(second, null, [second]).facts, [{ label: "1 step", tone: "idle" }]);
  assert.deepEqual(runSummary(second, null, [first, second]).facts, [
    { label: "3 steps in 2 turns", tone: "idle" },
  ]);

  // A request still open shows above the tabs, and one answered in Steps: neither is a
  // step, nor is a thought or a failure, in the dialog or in the Runs view.
  const asked = { kind: "permission", request: 1, title: "Edit a.rs", options: [] };
  const waiting = run("R3", "waiting", [asked]);
  assert.deepEqual(runSummary(waiting, null, [waiting]).facts, []);
  const answered = run("R3", "running", [asked, { kind: "answer", request: 1, option: "once" }]);
  assert.deepEqual(runSummary(answered, null, [answered]).facts, []);
  assert.deepEqual(runSummary(answered).facts, []);
  const broke = run("R4", "failed", [{ kind: "failed", error: "It broke." }]);
  assert.deepEqual(runSummary(broke, null, [broke]).facts, []);
  assert.deepEqual(runSummary(broke).facts, []);
  assert.deepEqual(runSummary(second).facts, [{ label: "1 step", tone: "idle" }], "tools alone");
});

test("each turn of a thread of several says who asked it, and in which run", () => {
  assert.equal(turnLabel({ id: "R2", followUp: { of: "R1", text: "More." } }), "You · R2");
  assert.equal(turnLabel({ id: "R1", notes: ["N1", "N3"] }), "Notes N1 N3 · R1");
  assert.equal(turnLabel({ id: "R1", notes: ["N1"] }), "Note N1 · R1");
  assert.equal(turnLabel({ id: "R1", notes: [], prompt: "Do it." }), "Prompt · R1");
  assert.equal(turnLabel({ id: "R1", notes: [] }), null);
});

test("stageReason and reviewOutcome explain stopped and failed reviews instead of calling them Clean", () => {
  const rejected = {
    id: "R5",
    agent: "Grok",
    status: "ended",
    review: { of: "R2", reviewer: 1, reviewers: 1 },
    entries: [
      {
        kind: "permission",
        request: 0,
        title: "hippius-mem__recall",
        options: [{ id: "reject-once", kind: "reject_once" }],
      },
      { kind: "answer", request: 0, option: "reject-once" },
      ended("cancelled"),
    ],
  };
  assert.equal(
    stageReason(rejected),
    "Stopped after rejecting permission for hippius-mem__recall.",
  );

  const stoppedReview = reviewOf("R2", [rejected]);
  assert.equal(stoppedReview.stopped, true);
  assert.equal(reviewOutcome(stoppedReview).label, "Stopped");
  assert.equal(reviewOutcome(stoppedReview).tone, "attention");
  assert.deepEqual(runSummary(run("R2", "ended", [ended("end_turn")]), stoppedReview).facts, [
    { label: "Review · stopped", tone: "attention" },
  ]);

  const byUser = {
    id: "R6",
    agent: "Grok",
    status: "ended",
    review: { of: "R2", reviewer: 1, reviewers: 1 },
    entries: [
      {
        kind: "permission",
        request: 0,
        title: "bash",
        options: [{ id: "reject-once", kind: "reject_once" }],
      },
      { kind: "answer", request: 0, option: "reject-once" },
      { kind: "cancelRequested" },
      ended("cancelled"),
    ],
  };
  assert.equal(stageReason(byUser), "Stopped by you.");

  const failedStage = {
    id: "R7",
    agent: "Grok",
    status: "failed",
    review: { of: "R2", reviewer: 1, reviewers: 1 },
    entries: [{ kind: "failed", error: "grok exited with status 1" }],
  };
  assert.equal(stageReason(failedStage), "grok exited with status 1");
  assert.equal(reviewOutcome(reviewOf("R2", [failedStage])).label, "Failed");

  const cleanStage = {
    id: "R8",
    agent: "Grok",
    status: "ended",
    review: { of: "R2", reviewer: 1, reviewers: 1 },
    entries: [ended("end_turn")],
  };
  assert.equal(stageReason(cleanStage), null);
  assert.equal(reviewOutcome(reviewOf("R2", [cleanStage])).label, "Clean");

  const judged = (...words) => {
    const findings = words.map((word, at) => ({ id: `F${at + 1}`, verdict: { word } }));
    const { label, tone } = reviewOutcome({ stages: [cleanStage], findings });

    return [label, tone];
  };
  assert.deepEqual(judged("accepted"), ["1 finding dealt with", "done"]);
  assert.deepEqual(judged("accepted", "rejected"), ["2 findings dealt with", "done"]);
  assert.deepEqual(judged("accepted", "no word"), ["1 of 2 findings open", "attention"]);
  assert.deepEqual(judged("no word", "not judged"), ["2 findings", "attention"]);
});

test("liveRunActivity extracts active tool title, step counts, reasoning, and startup text", () => {
  assert.equal(liveRunActivity(null), "Starting agent…");
  assert.equal(
    liveRunActivity({
      status: "running",
      entries: [
        { kind: "tool", id: "t1", tool: "execute", title: "cargo test", status: "in_progress" },
      ],
    }),
    "cargo test",
  );
  assert.equal(
    liveRunActivity({
      status: "running",
      entries: [
        { kind: "tool", id: "t1", tool: "edit", title: "src/run.rs", status: "completed" },
        { kind: "tool", id: "t2", tool: "execute", title: "cargo check", status: "completed" },
      ],
    }),
    "2 steps · 1 edit · 1 command",
  );
  assert.equal(
    liveRunActivity({
      status: "running",
      entries: [{ kind: "thought", text: "Checking lock ordering across runners" }],
    }),
    "Reasoning…",
  );
});

test("liveRunDoing says what kind of step a run is at, never the command", () => {
  const at = (kind, status = "in_progress") =>
    liveRunDoing(run("R1", "running", [tool("t1", kind, "git log | head", [], status)]));

  assert.equal(at("execute"), "Running a command…");
  assert.equal(at("edit"), "Editing files…");
  assert.equal(at("other"), "Working…", "a kind it has no word for");
  assert.equal(at("execute", "completed"), "1 step · 1 command", "between two steps");

  const waiting = run("R1", "waiting", [tool("t1", "execute", "rm a", [], "pending")]);
  assert.equal(liveRunDoing(waiting), "Waiting for your answer…");
});

test("prLiveRunKey ignores streaming chunks on Review tab and reacts to stop/attention/audit", () => {
  assert.equal(prLiveRunKey(null), null);

  const base = {
    id: "R9",
    status: "running",
    entries: [{ kind: "thought", text: "Reading diff…", at: 1 }],
  };
  const withToolsAndText = {
    id: "R9",
    status: "running",
    entries: [
      { kind: "thought", text: "Reading diff…", at: 1 },
      {
        kind: "tool",
        id: "t1",
        title: "Read src/a.rs",
        tool: "read",
        status: "in_progress",
        places: [],
        output: [],
        at: 2,
      },
      { kind: "toolUpdate", id: "t1", status: "completed", at: 3 },
      { kind: "message", text: "Checking edge cases…", at: 4 },
      { kind: "plan", steps: [{ content: "Inspect patch", status: "in_progress" }], at: 5 },
    ],
  };

  // Review & Diff tab (`includeActivity: false`) stays stable across streaming chunks/tools/plans.
  assert.deepEqual(
    prLiveRunKey(base, { includeActivity: false }),
    prLiveRunKey(withToolsAndText, { includeActivity: false }),
  );

  // Audit Log tab (`includeActivity: true`) updates when the active tool/step summary changes.
  assert.notDeepEqual(
    prLiveRunKey(base, { includeActivity: true }),
    prLiveRunKey(withToolsAndText, { includeActivity: true }),
  );

  // Stopping state updates on Review tab, ignoring millisecond forceIn countdown ticks until 0.
  const cancelling = { ...withToolsAndText, status: "cancelling", forceIn: 3000 };
  const cancellingLater = { ...withToolsAndText, status: "cancelling", forceIn: 1200 };
  const cancellingForceReady = { ...withToolsAndText, status: "cancelling", forceIn: 0 };
  assert.notDeepEqual(prLiveRunKey(withToolsAndText), prLiveRunKey(cancelling));
  assert.deepEqual(prLiveRunKey(cancelling), prLiveRunKey(cancellingLater));
  assert.notDeepEqual(prLiveRunKey(cancelling), prLiveRunKey(cancellingForceReady));

  // Open permission and question cards invalidate the Review tab immediately.
  const withPerm = {
    ...withToolsAndText,
    entries: [
      ...withToolsAndText.entries,
      { kind: "permission", request: 1, toolCall: "t1", title: "Run git diff", options: [], at: 6 },
    ],
  };
  assert.notDeepEqual(prLiveRunKey(withToolsAndText), prLiveRunKey(withPerm));

  const permAnswered = {
    ...withPerm,
    entries: [...withPerm.entries, { kind: "answer", request: 1, option: "allow", at: 7 }],
  };
  assert.deepEqual(prLiveRunKey(withToolsAndText), prLiveRunKey(permAnswered));

  const withQuestion = {
    ...withToolsAndText,
    entries: [
      ...withToolsAndText.entries,
      { kind: "question", request: 2, message: "Focus on perf?", fields: [], at: 8 },
    ],
  };
  assert.notDeepEqual(prLiveRunKey(withToolsAndText), prLiveRunKey(withQuestion));

  const questionReplied = {
    ...withQuestion,
    entries: [...withQuestion.entries, { kind: "reply", request: 2, content: "Yes", at: 9 }],
  };
  assert.deepEqual(prLiveRunKey(withToolsAndText), prLiveRunKey(questionReplied));
});

test("a thread's latest run is known from the list of runs, reviews and other threads apart", () => {
  const run = (id, followUpOf = null, more = {}) => ({ id, followUpOf, review: null, ...more });
  const list = [
    run("R10", "R9"),
    run("R12", "R11"),
    run("R11"),
    run("R9", "R1"),
    run("R13", "R10", { review: { of: "R10" } }),
  ];
  assert.equal(threadEnd("R1", list), "R10", "R1 itself need not be listed");
  assert.equal(threadEnd("R9", list), "R10");
  assert.equal(threadEnd("R11", list), "R12");
  assert.equal(threadEnd("R7", list), "R7");
});
