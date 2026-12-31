// The page of the Postil app. It draws what the Rust process serves under `api/` and has no
// build step and no dependencies: its modules in ui/ are compiled into the binary as they are.
// This module holds the page's state, builds the views over it, and wires them together.
//
// The Rust process owns the notes (`api/notes`, stored in the git directory). The page keeps
// a copy only to draw it, and fetches it again whenever it may have changed: at start, after
// saving, and when the window regains focus.

import { createMruSwitcher } from "./app-mru.js";
import { runBench } from "./bench.js";
import { NEW_FILES_LEFT_OUT, changesView } from "./changes-view.js";
import { codeDock } from "./code-dock.js";
import { codeView } from "./code-view.js";
import { contextMenu } from "./context-menu.js";
import { palette } from "./palette.js";
import { diagramView } from "./diagram-view.js";
import { fileMarks } from "./diagram-marks.js";
import { fileLinksChanged, setFileLinks } from "./markdown-links.js";
import { setDictationContext } from "./dictation.js";
import { dictationBridge } from "./dictation-bridge.js";
import { $, backButton, countText, el, keepClicksAcrossRedraws } from "./dom.js";
import { followKept, keptSettled } from "./kept.js";
import { showError, showToast, toastOverDialogs } from "./toast.js";
import { loadIcons } from "./ui-icons.js";
import { armIn } from "./confirm-keys.js";
import { fileHistory } from "./file-history.js";
import { fileList } from "./file-list.js";
import { findingNotes } from "./finding-notes.js";
import { fetchFromCommit } from "./first-commit.js";
import { holdToTalk } from "./hold-to-talk.js";
import {
  backgroundStartSays,
  laneRoute,
  memoryBackendSummary,
  repoNameOf,
  repoRoute,
  sameRepoPath,
  startedLaneSays,
  startedWorkOf,
  switchedToShowSays,
} from "./hub.js";
import { hints } from "./hints.js";
import { pageKeys } from "./page-keys.js";
import {
  PENDING_PIPELINE,
  PENDING_VIEW,
  dropPending,
  dropPendingFor,
  keepPending,
  takePending,
} from "./pending-open.js";
import { readChoice, saveChoice } from "./storage.js";
import { pipelinesToRead } from "./hub-model-pipelines.js";
import { hubView } from "./hub-view.js";
import { planView } from "./plan-view.js";
import { inboxView } from "./inbox.js";
import { fileIndex } from "./markdown-targets.js";
import { isConfigured, memoryBar, showsLoading } from "./memory-bar.js";
import { memoryDialog } from "./memory-dialog.js";
import { fileMemories, memoryMarks } from "./memory-marks.js";
import { memoryTab } from "./memory-tab.js";
import { pointerLight, rolled, sheetsLeave, slideThumbs } from "./motion.js";
import { pollMemory, replyProblem, tiedPath } from "./memory.js";
import { noteDialog } from "./note-dialog.js";
import { fullPlace, onRepo } from "./note-place.js";
import { pageNotes } from "./page-notes.js";
import { notesTray } from "./notes-tray.js";
import { pathNoteDialog } from "./path-note-dialog.js";
import { planGateView } from "./plan-gate.js";
import { openPublishSheet } from "./publish-sheet.js";
import { rememberDialog } from "./remember-dialog.js";
import { runPanel } from "./run-panel.js";
import { runsView } from "./runs-view.js";
import { commentTarget, isLatestEdit, runComments } from "./run-comments.js";
import { foldRun } from "./run-fold.js";
import { isOpen, sentIn } from "./run.js";
import { settingsDialog } from "./settings-dialog.js";
import { codeMetrics, formatSlot, settingsEffects } from "./settings.js";
import { followTip, threadOf, threadTip } from "./run-threads.js";
import { reportOf } from "./run-reply.js";
import { reviewOf } from "./run-review.js";
import { buildTree } from "./tree.js";
import { usageBar } from "./usage-bar.js";
import { updateDialog } from "./update-dialog.js";
import { usageDialog } from "./usage-dialog.js";
import { normalize as normalizeVoice } from "./voice.js";
import { voiceCommands } from "./voice-commands.js";
import { welcomeScreen } from "./welcome.js";
import { wizardDialog } from "./wizard-dialog.js";
import { workspacePanes } from "./workspace.js";

const filesEl = $("files");
const filterEl = $("filter");
const codeEl = $("code");
const notesEl = $("notes");
const welcomeEl = $("welcome");

const state = {
  repo: { name: "", branch: "", files: [], memoryRepo: null },
  // The file shown in the code pane: { path, lines }, where a line is a list of
  // [cssClass, text] tokens.
  file: null,
  // The path most recently asked for, to drop replies that arrive out of order.
  wanted: null,
  // Selected lines as 0-based indexes, both inclusive: { anchor, head }.
  selection: null,
  // The open note composer: { start, end, intent, text, saving, node }, lines 0-based and
  // inclusive; `intent` "ask" when it asks a question instead (code-view.js, `openComposer`).
  // `node` is built once and moved, never rebuilt, when the rows re-render: a rebuilt
  // textarea would lose its focus, caret, and grown height while the engineer types.
  composer: null,
  // As `api/notes` returns them: { id, path, target, lines: { start, end }, snippet, body,
  // anchor, state, intent }, lines 1-based and inclusive, anchor "found" or "lost". `target`
  // is "lines", "file" or "folder", and only a note on lines has `lines` and `snippet`
  // (note-place.js). A lost note is shown as outdated. `intent` is "change", or "ask" for a
  // question, which is never sent with the notes (run.js, `isAsk`). `memory`, when there, is
  // the id of the team memory remembered from the note.
  notes: [],
  // Why the notes could not be read, shown in the tray in their place until a read succeeds.
  notesError: null,
  // Derived from `notes` by `indexNotes`: the winning note on each 0-based line of the open
  // file, its stripe and chip mark (note-place.js, `noteMarks`), and the count per path.
  noteByLine: new Map(),
  noteMarkByLine: new Map(),
  noteCountByPath: new Map(),
  // Derived from the map's analysis (diagram-view.js, read from `api/analysis` at start, so
  // they show before the map is first opened) by `indexMarks`: the stripe and chip on each
  // 0-based line of the open file (diagram-marks.js, `fileMarks`).
  markByLine: new Map(),
  // The team's memories tied to the open file, `{ id, noteType, summary, line, ... }` with `line`
  // 1-based or null, and the mark on each 0-based line (memory-marks.js), by `indexMemories`.
  memories: [],
  memoryMarkByLine: new Map(),
  // Whether the open file's memories have been loading long enough to say so.
  memoriesLoading: false,
  // Whether the open file was checked and has none: said, or it would look like one not checked.
  memoriesNone: false,
  // Whether the stripes and chips show (View > Map Markers), for this window's session.
  mapMarkers: true,
  // The repository's files as a tree (tree.js), rebuilt when the file list changes, and the
  // paths of the folders open in it.
  tree: buildTree([]),
  expanded: new Set(),
  // Whether the Rust process has a project open; without one, the welcome screen shows.
  projectOpen: false,
  // Set while a project is being opened, until the page reloads into it.
  switching: false,
  // What waits for an open that ends without a reload (a refused one) to send what it holds,
  // so it lands in this project and not the next (open-folders.js): run once then, by the
  // welcome screen.
  whenSettled: [],
  // The settings in effect (`applySettings`), for the agent notes are sent to.
  settings: null,
  // The send step while it is open: the ids of the notes ticked, and the agent chosen for
  // this send. The code pane then shows the prompt instead of the file.
  send: null,
  // Which of the tray's tabs shows: "notes", "run" or "memory".
  tab: "notes",
};

// ---- The views ----------------------------------------------------------------------------
//
// Each view is built once, here, from the state and the callbacks it needs. A callback that
// names a view built further down runs only after start, when every view exists.

const {
  fetchNotes,
  applyNotes,
  loadNotes,
  indexNotes,
  noteChange,
  saveNote,
  askAboutPath,
  noteFromAsk,
  workGoingWith,
  deleteNote,
  editNote,
  changeNote,
} = pageNotes({
  state,
  lineCount: () => code.lineCount(),
  runs: () => runs,
  redraw: redrawNotes,
  drawFailure: () => tray.render(),
});

const menu = contextMenu({ menuEl: $("context-menu"), codeEl });

const files = fileList({
  state,
  filesEl,
  filterEl,
  codeEl,
  openFile: (path) => code.openFile(path),
  openFileAtLine: openAtLine,
  menu,
  writeNote: (path, target, options) => pathNote.open(path, target, options),
  analyzeDeeper: (path) => {
    showMap();
    return map.analyzeDeeper(path);
  },
  isAnalyzing: () => map.isAnalyzing(),
});

const code = codeView({
  state,
  codeEl,
  rowsEl: $("code-rows"),
  markdownEl: $("code-markdown"),
  codeEmptyEl: $("code-empty"),
  railEl: $("memory-rail"),
  menu,
  files,
  indexNotes,
  indexMarks,
  indexMemories,
  openMemory: (id) => memoryDetail.open(id),
  openMapNode: openNodeInMap,
  openNote: (id) => noteDetail.open(id),
  traceFromHere: (path) => {
    showMap();
    map.traceFrom({ of: path, label: path });
  },
  onActiveLine: syncCodeToMap,
  deleteNote,
  workDeletedWith: workGoingWith,
  noteChange,
  beforeOpen: () => {
    if (!changes.close()) return false;
    tray.closeSend();
    return true;
  },
  headerHeld: () => changes.isOpen() || Boolean(state.send?.preview),
  marginBox: () => tray.marginBox(),
  onFileShown: () => {
    tied.ask(state.file?.path ?? null);
    void history.show(state.file?.path ?? null);
    dock.draw();
  },
  onComposerClosed: () => {
    tray.render();
    files.render();
    drawViews();
    if (refreshOwed) refresh().catch((error) => showError(error));
  },
  // The ask's card shows its run, as a note sent alone does.
  onAsked: () => runs.sync(),
  onFileOpened: () => {
    mru.record(state.file?.path);
    tray.render();
    memory.fileOpened();
  },
  onModeChanged: () => {
    tray.render();
    dock.draw();
  },
});

// The settings' reviewers, each as its dialogs name it.
function reviewerNames() {
  return (state.settings?.reviewers ?? []).map((slot) => formatSlot(slot));
}

// The settings' reviewer slots and the enabled agents, for the picker of a review's reviewers
// in a run's dialog and the Runs view.
function reviewerChoices() {
  return {
    reviewers: state.settings?.reviewers ?? [],
    enabled: state.settings?.enabledAgents ?? [],
  };
}

const runs = runPanel({
  panelEl: $("run"),
  headerEl: $("run-header"),
  tabEl: $("tab-run"),
  dotEl: $("run-dot"),
  detailEl: $("run-detail"),
  repo: () => state.repo?.root ?? null,
  onChange: followRun,
  // An older run was read: the notes sent in it show its status, and the map reads an
  // analysis run that ended before the list of runs saw it live.
  onLoaded: () => {
    tray.render();
    map.runChanged();
  },
  // Postil wrote the files, and the window did not lose the focus for it.
  onApplied: ({ conflicts = [], kept = [] }) => {
    refresh().catch((error) => showError(error));
    const say = [];
    if (conflicts.length) say.push(`Conflict markers to resolve in ${conflicts.join(", ")}.`);
    if (kept.length) say.push(`Your own was kept, as it cannot be merged: ${kept.join(", ")}.`);
    if (say.length) showToast(say.join(" "), "you");
  },
  onError: showError,
  noteOf: (id) => state.notes.find((note) => note.id === id) ?? null,
  openNote: (id) => noteDetail.open(id),
  openFile: (path) => openAtLine(path),
  reviewers: reviewerNames,
  reviewerChoices,
  openMemory: (id) => memoryDetail.open(id),
  showChanges: (from, to) => showChangesAt(from, to, null),
  changeMapState: () => map.changeMapState(),
  showChangeMap: (from, to) => {
    showMap();
    map.showChangeMap(from, to);
  },
  pipelines: () => pipelineGate.pipelines(),
  activePermissionRunId: () => runsMain?.activePermissionRunId?.(),
});

// Shows file `path` in the code pane, at 1-based line `line` when given, else at its top
// (or at heading `anchor` when opening a rendered Markdown file).
async function openAtLine(path, line, anchor = null) {
  showCode();
  if (line && line >= 1) {
    return code.showAnchor({ path, target: "lines", lines: { start: line, end: line } });
  }

  const opened = await code.openFile(path);
  if (opened && anchor) code.scrollToAnchor(anchor);

  return opened;
}

// The file of the open repository a path in an agent's text names, or null (markdown-targets.js,
// `fileIndex`): read again whenever the repository's files change (`showRepo`).
let fileNamed = null;

// A file named in an agent's text, clicked: the workspace comes back from whichever view or
// dialog showed the text, with the file in the code pane. A draft that leaving would lose (a
// note or a follow-up being written in a dialog, a note in the changes view) keeps its place
// instead (`guardDraft`), and then nothing opens. The Runs and Reviews views keep theirs
// while hidden, as when their own buttons open a file.
setFileLinks({
  resolve: (path) => (state.projectOpen ? (fileNamed?.(path) ?? null) : null),
  open: async (path, line, anchor) => {
    if (guardDraft("opening the file", { views: false })) return;

    closeDialogs();
    hideHub();
    await openAtLine(path, line, anchor);
  },
});

// Shows what runs `from` to `to` changed in the code pane, scrolled to the first hunk
// `match(file, hunk)` holds when given (changes-view.js, `show`).
function showChangesAt(from, to, match) {
  if (composerHolds("showing the changes")) return;

  tray.closeSend();

  // A window too narrow for both panes gives this one to the code, where the changes show.
  showCode();
  changes.show(from, to, walkOf(from, to), { match });
  // A note being written in the view keeps it, and what it follows, as they were.
  const range = changes.range();
  if (range?.from === from && range.to === to)
    changesThread = threadTip(from, to, runs.knownViews());
  dock.draw();
}

// The runs whose changes show, by the ids a lane of the Hub may know them by, or null: the run
// they begin with and the one its thread started from.
function runsOnScreen() {
  const range = changes.range();

  return range && [range.from, threadOf(range.from, runs.knownViews())[0]?.id ?? range.from];
}

// The thread the changes view shows up to its latest turn (run-threads.js, `threadTip`), or null:
// a follow-up of it brings the view to the new turn, retitled, and the turn's end reads it
// again (docs/design.md, "The changes view").
let changesThread = null;

// Follows `changesThread` as the runs change. A note being written in the view, even one with
// no text yet, holds it where it is until the note is saved or discarded.
function followChangesThread() {
  if (!changesThread) return;

  const range = changes.range();
  if (range?.from !== changesThread.from || range.to !== changesThread.to) {
    changesThread = null;

    return;
  }

  const next = followTip(changesThread, runs.knownViews());
  if (!next || changes.composing()) return;

  changesThread = next;
  void changes.show(next.from, next.to, walkOf(next.from, next.to), { focus: false });
}

// What a walkthrough of runs `from` to `to` needs, `{ report, findings }`, or null for a thread
// of several runs: a walkthrough belongs to one run (docs/review-assist.md, "Guided
// walkthrough and risk").
function walkOf(from, to) {
  const run = from === to ? runs.byId(from) : null;
  return (
    run && {
      report: reportOf(run)?.report ?? null,
      findings: reviewOf(run.id, runs.knownViews())?.findings ?? [],
    }
  );
}

const tray = notesTray({
  state,
  notesEl,
  runs,
  menu,
  quotaBadge: (name) => liveQuotas.inlineBadge(name),
  openNote: (id) => noteDetail.open(id),
  drawNoteDetail: () => noteDetail.draw(),
  deleteNote,
  workDeletedWith: workGoingWith,
  openSettings: (section) => settings.open(section),
  beforeSend,
  restoreHeader,
  holdHeader,
  code,
  codeEl,
  isCodeShown: () =>
    Boolean(state.file) &&
    !code.isRendered() &&
    isTrayOpen() &&
    !inFocus() &&
    !changes.isOpen() &&
    !isMapAlone(),
  onSendChange: () => dock.draw(),
  onTab: (tab) => (tab === "memory" ? memory.show() : memory.hide()),
});

// Team memory: the marks in the code, the tray's Memory tab and a memory's dialog.
const tied = fileMemories({
  onChange: () => {
    indexMemories();
    code.memoriesChanged();
  },
  onLoad: (load) => {
    memoryRing.setLoad(load);
    const isLoading = showsLoading(load);
    // Without hippius-mem there is no ring, and nothing was checked.
    const isNone = load?.state === "ready" && load.count === 0 && !$("memory-strip").hidden;
    if (isLoading === state.memoriesLoading && isNone === state.memoriesNone) return;

    state.memoriesLoading = isLoading;
    state.memoriesNone = isNone;
    code.memoriesLoadingChanged();
  },
});
const memoryRing = memoryBar({
  buttonEl: $("memory-strip"),
  openSettings: () => settings.open("memory"),
});
const memoryDetail = memoryDialog($("memory-dialog"));
const memory = memoryTab({
  panelEl: $("memory"),
  headerEl: $("memory-header"),
  codeEl,
  lineOf: (id) => {
    const line = state.memories.find((memory) => memory.id === id)?.line;

    return line ? line - 1 : null;
  },
  currentFile: () => (state.file ? { path: state.file.path, node: map.selectedNodeLabel() } : null),
  openMemory: (id) => memoryDetail.open(id),
  openSettings: () => settings.open("memory"),
  onRefreshed: () => tied.ask(state.file?.path ?? null, { now: true }),
});

// The Remember dialog: a team memory drafted from a note, edited and saved by the engineer.
const remember = rememberDialog($("remember-dialog"), {
  memoryRepo: () => state.repo.memoryRepo ?? null,
  openMemory: (id) => memoryDetail.open(id),
  onDraftStarted: () => runs.started(),
  onSaved: (reply) => {
    showToast(
      reply.noteError
        ? `Saved to team memory, but the note was not marked: ${reply.noteError}`
        : "Saved to team memory.",
    );
    memory.remembered();
    tied.ask(state.file?.path ?? null, { now: true });
    void loadNotes();
  },
});

// Opens the Remember dialog on `note`, to draft a team memory from it.
function rememberNote(note) {
  remember.open({
    note: note.id,
    where: `${note.id} · ${fullPlace(note)}`,
    path: tiedPath(note, state.repo),
    body: note.body,
  });
}

// Shows what `note` is on: a folder in the file list, a file or its lines in the code pane.
function showNoteInCode(note) {
  if (note.target === "folder") {
    showFiles();
    if (!onRepo(note)) files.showFolder(note.path);
  } else {
    showCode();
    code.showNote(note);
  }
}

const comments = runComments({ repo: () => state.repo?.root ?? null });

// What a run changed, over the open file; Esc, or opening a file, gives the pane back.
const changes = changesView({
  viewEl: $("changes-view"),
  setHeader: (title, meta, controls) => {
    holdHeader(
      title,
      backButton(() => changes.close(), "Back to the file", "changes-close"),
    );
    tray.render();
    const counts = rolled(el("span", "meta-counts", meta), "changes", title);
    $("file-meta").replaceChildren(...controls, counts);
  },
  notes: () => state.notes,
  noteCard: (note) => tray.noteCard(tray.cardOf(note), () => noteDetail.open(note.id)),
  addNote: async (path, line, text = "") => {
    if (await code.openFile(path)) {
      code.openComposer({ start: line - 1, end: line - 1 }, text ? { text } : undefined);
    }
  },
  saveInlineNote: async ({ path, line, snippet, body }) => {
    const refusal = await saveNote({ path, lines: { start: line, end: line }, snippet, body });
    if (refusal === null) showToast(`Saved note on ${path}:${line}`);

    return refusal;
  },
  onError: showError,
  onDraftLetGo: () => {
    followChangesThread();
    void readWorkingDiffAgain();
  },
  comments: {
    ...comments,
    targetOf: (from) =>
      commentTarget(from, {
        index: runs.index(),
        pipelines: pipelineGate.pipelines(),
        // One read again after a run changed keeps its end known meanwhile.
        recordOf: (id) => {
          const record = runs.thread(id);

          return record === undefined ? runs.knownThreads()[id] : record;
        },
        busyThread: runs.busyThread,
      }),
    isLatestEdit: (to) =>
      isLatestEdit(to, { index: runs.index(), pipelines: pipelineGate.pipelines() }),
    send: async ({ after, agent }, text) => {
      const body = JSON.stringify({ of: after, text });
      const response = await fetch("api/run/follow", { method: "POST", body });
      if (!response.ok) throw new Error(await response.text());

      // Not waited for: it goes on while the agent streams, and the comments are sent already.
      void runs.started();
      showToast(`Comments sent to ${agent}`);
    },
  },
  onClose: (unsent) => {
    restoreHeader();
    tray.render();
    dock.draw();
    if (unsent > 0) showToast(`${countText(unsent, "comment")} not sent yet, kept in Changes`);
  },
  openMemory: (id) => memoryDetail.open(id),
});

// The code pane's header names what covers the code, `back` being the way out of it, and has no
// history to show; `restoreHeader` gives it to the open file again.
function holdHeader(title, back = null) {
  $("file-history").hidden = true;
  $("crumbs").replaceChildren(...(back ? [back] : []), el("b", "", title));
}

function restoreHeader() {
  $("file-history").hidden = false;
  code.restoreHeader();
}

// Opens a diff that is not a run's over the code: the reply of `url`, titled `title`, or
// `nothing` as a notice when it has no change. `options` as `showRawDiff` takes them.
let diffAsked = 0;
async function openDiff(url, title, nothing, options) {
  if (guardDraft("showing other changes")) return;

  const mine = ++diffAsked;

  // Another file or view opened meanwhile: the diff is not wanted over it.
  const place = () => JSON.stringify([state.file?.path, inWorkspace(), isMapAlone()]);
  const from = place();
  const isLate = () => mine !== diffAsked || place() !== from;
  try {
    const response = await fetch(url);
    if (isLate()) return;
    if (!response.ok) throw new Error(await response.text());

    const diff = await response.json();
    if (isLate()) return;

    if (!diff.patch.trim()) {
      if (diff.newFilesLeftOut) showError(NEW_FILES_LEFT_OUT);
      else showToast(nothing);

      return;
    }

    if (guardDraft("showing other changes") || composerHolds("showing other changes")) return;

    tray.closeSend();
    showCode();
    // A reading of the one shown before is older than this.
    diffReads += 1;
    changes.showRawDiff(title, diff, options);
  } catch (error) {
    if (!isLate()) showError(error?.message ?? error);
  }
}

function openWorkingDiff(path = null) {
  const url = path ? `api/working-diff?path=${encodeURIComponent(path)}` : "api/working-diff";

  return openDiff(url, "Not committed yet", "All is committed.", { url });
}

// Reads what is not committed again while the view shows it: files are edited and committed
// outside Postil too. One that cannot be read, or that a later reading overtook, leaves what is
// shown.
let diffReads = 0;
async function readWorkingDiffAgain() {
  const url = changes.rawUrl();
  if (!url) return;

  const mine = ++diffReads;
  const diff = await fetch(url)
    .then((response) => (response.ok ? response.json() : null))
    .catch(() => null);
  if (diff && mine === diffReads) changes.updateRawDiff(url, diff);
}

const history = fileHistory({
  hostEl: $("file-history"),
  isChanged: (path) => Boolean(state.repo.fileStatus?.[path]),
  openUncommitted: (path) => openWorkingDiff(path),
  openCommit: (path, { id, subject }) =>
    openDiff(
      `api/file/commit?path=${encodeURIComponent(path)}&id=${id}`,
      subject,
      "This commit left the file's text as it was.",
      { side: null },
    ),
  onError: showError,
});

const noteDetail = noteDialog($("note-dialog"), {
  find: (id) => {
    const note = state.notes.find((candidate) => candidate.id === id);
    return note ? { note, run: tray.runFor(note) } : null;
  },
  canSend: (note) => tray.canSendAlone(note),
  agent: () => state.settings?.agent?.name ?? null,
  showInCode: showNoteInCode,
  send: (note, options) => tray.sendAlone(note, options),
  remove: deleteNote,
  workDeletedWith: workGoingWith,
  resolve: (note) => changeNote("resolve", note),
  editNote,
  reopen: (note) => changeNote("reopen", note),
  showRun: () => {
    leaveFocus();
    setTrayOpen(true);
    tray.showTab("run");
  },
  answerQuestion: (id, request, content) => runs.answerQuestion(id, request, content),
  reviewOf: (id) => reviewOf(id, runs.knownViews()),
  reviewers: reviewerNames,
  startReview: (id) => runs.startReview(id),
  busy: (id) => runs.busyThread(id),
  makeNote: noteFromAsk,
  openRun: (id) => runs.openRun(id),
  remember: rememberNote,
  // The thread a note was sent in starts with that run (src/run.rs, `Runner::thread_tip`).
  threadLive: (note) => {
    const root = sentIn(note);
    return root !== null && runs.threadLive(root);
  },
  openMemory: (id) => memoryDetail.open(id),
  createIssue: async (note) => {
    if (!state.repo?.root) return false;

    const loc =
      note.target === "lines" && note.lines
        ? `${note.path}:${note.lines.start}-${note.lines.end}`
        : note.path;
    // The note is what the issue is, and where it was written is where the agent starts.
    const on = onRepo(note) ? "on the whole repository" : `written on \`${loc}\``;
    const context = `${note.body}\n\nThis is a review note ${on}.`;
    try {
      await hub.writeIssue({ repo: state.repo.root, context });
      showToast("An agent is writing the issue. It opens on GitHub once written.");

      return true;
    } catch (error) {
      showError(error?.message ?? error);

      return false;
    }
  },
});

// A note on a whole file or folder, or a question about one, from the file list.
const pathNote = pathNoteDialog($("path-note-dialog"), {
  add: (path, target, body) => saveNote({ path, target, body }),
  ask: askAboutPath,
  uncommitted: async (path, target) => {
    const query = target === "file" ? `?file=${encodeURIComponent(path)}` : "";
    const response = await fetch(`api/run/uncommitted${query}`);
    return response.ok ? await response.json() : null;
  },
  openSend: () => {
    if (!state.projectOpen) return;
    setTrayOpen(true, { animate: false });
    tray.openSend();
  },
});

const MODE_STORAGE_KEY = "postil.appMode";
let hubItems = [];
let planActivity = { active: false, attention: false };

const {
  mapMode,
  isNarrow,
  loadLayout,
  isTrayOpen,
  isMapAlone,
  inFocus,
  leaveFocus,
  toggleFocus,
  setTrayOpen,
  setFilesOpen,
  toggleFiles,
  showFiles,
  toggleMap,
  setMapOpen,
  setMapBeside,
  showMap,
  showCode,
} = workspacePanes({
  state,
  codeEl,
  views: () => ({ tray, map, changes }),
  inWorkspace,
  isProjectInView,
  backToWorkspace,
  onDraw(shown) {
    pressViews();
    map.setShown(shown);
    syncCodeToMap();
    tray.render();
    dock.draw();
  },
});

const map = diagramView({
  mapEl: $("map"),
  dialogEl: $("node-dialog"),
  runs,
  menu,
  isAlone: () => isMapAlone(),
  settings: () => state.settings,
  notes: () => state.notes,
  noteCard: (note) => tray.noteCard(tray.cardOf(note), () => noteDetail.open(note.id)),
  showAnchor: (anchor) => {
    const alone = isMapAlone();
    showCode();

    // The map went, and the focus with it: the code has it next.
    if (alone) codeEl.focus();
    if (anchor.target === "folder") {
      showFiles();
      files.showFolder(anchor.path);
    } else {
      code.showAnchor(anchor);
    }
  },
  writeNote: writeOnAnchor,
  showChangesAt,
  // A new analysis, or a flow opened or closed, changes the stripes, chips and step numbers,
  // and whether a run's dialog offers Change map.
  onChange: () => {
    indexMarks();
    code.redecorate();
    runs.drawDialog();
    dock.draw();
  },
  onError: showError,
});

// Whether the projects on screen were asked for in the Hub, or an open begun there led to them:
// the way back then leads to it.
let isFromHub = false;

const welcome = welcomeScreen({
  state,
  welcomeEl,
  codeEl,
  guardDraft,
  leaveFocus,
  beforeSwitch: () => Promise.all([files.flushPendingSave(), keptSettled()]),
  onSwitch: showProjects,
  goBack: leaveProjects,
  canGoBack: () => isFromHub || state.projectOpen,
  onRecentRemoved: (path) => hub.recentRemoved(path),
  onToggle() {
    if (!welcome.isShown()) isFromHub = false;
    pressViews();
  },
  // A project chosen on the projects is asked for itself: it opens on its code, whatever view
  // the page was left in. What the Hub asked to go on with there is kept apart (pending-open.js).
  onPicked: () => saveMode("reader"),
  loadQuote: async ({ fresh = false } = {}) => {
    const res = await fetch(fresh ? "api/welcome/quote?fresh=1" : "api/welcome/quote");
    return res.ok ? res.json() : null;
  },
  projectState: () => {
    const { attentionCount, liveCount } = runsMain.badgeState();
    if (attentionCount > 0) return { tone: "you", text: `${attentionCount} for you` };
    if (planActivity.attention) return { tone: "you", text: "A plan for you" };
    if (liveCount > 0) return { tone: "work", text: `${liveCount} at work` };
    if (planActivity.active) return { tone: "work", text: "A plan at work" };
    // The Hub follows every repository, and this is said on the open one's tile: only its own
    // items, and never a bare "47 open" (#364).
    const open = hubItems.filter((item) => sameRepoPath(item.repoPath, state.repo?.root)).length;
    if (open === 0) return { tone: "work", text: "" };

    return { tone: "work", text: `${open} ${open === 1 ? "issue or PR" : "issues and PRs"}` };
  },
  // What the Hub asked to do once `path` opens waits on the run question; dropped with it.
  onQuestionDropped: dropPendingFor,
});

const pipelineGate = planGateView();

// Reads the project's pipelines and runs again when the Hub tells of one another window started
// or moved on: once for each such change, as the Hub's word may also be the older one.
let pipelinesAsked = "";
async function followPipelines(hub, root) {
  const had = pipelineGate.pipelines();
  const toRead = root ? pipelinesToRead(hub, root, had) : "";
  if (toRead === pipelinesAsked) return;

  pipelinesAsked = toRead;
  if (!toRead) return;

  await pipelineGate.sync();
  if (pipelineGate.pipelines() === had) return;

  // Their runs and their threads moved on with them.
  runs.forget();
  await runs.sync();
}

async function startLaneInCurrentRepo(payload) {
  const { path, body } = laneRoute(payload);
  const response = await fetchFromCommit(path, { method: "POST", body: JSON.stringify(body) });
  if (!response.ok) throw new Error(await response.text());

  const answer = await response.json();
  await Promise.all([runs.sync(), pipelineGate.sync()]);
  drawViews();
  showHub();
  if (path !== "api/lane/start") {
    // Conflicts: the thread that holds the pull request was asked, or one stage started.
    const thread = answer.followUp?.thread ?? answer.pipeline?.id;
    if (thread) hub.selectWorkKey(answer.followUp ? `thread:${thread}` : `pipeline:${thread}`);
    // Said of the merge, not of an agent: one that stops on nothing needs none, and is
    // committed as it is.
    showToast(`Merging the base branch into #${body.number}: an agent resolves what conflicts`);

    return;
  }

  const started = answer;
  hub.selectWorkKey(`pipeline:${started.id}`);
  showToast(startedLaneSays(started.lane, started.number));
}

async function focusPipelineInCurrentRepo(pipelineId, runId, threadId = null) {
  await Promise.all([runs.sync(), pipelineGate.sync()]);
  drawViews();
  showHub();
  const key = threadId ? `thread:${threadId}` : `pipeline:${pipelineId}`;
  hub.selectWorkKey(key, { runId: runId ?? null });
}

const hubBadgeDotEl = $("hub-badge-dot");

function updateHubBadge(items) {
  hubItems = items;
  welcome.refresh();
}

function updateHubActivityDot() {
  if (!hubBadgeDotEl) return;

  const { liveCount, attentionCount, openNotesCount } = runsMain.badgeState();
  const hasAttention = (state.projectOpen && attentionCount > 0) || planActivity.attention;
  const hasLive =
    (state.projectOpen && (liveCount > 0 || openNotesCount > 0)) || planActivity.active;
  hubBadgeDotEl.hidden = !hasAttention && !hasLive;
  hubBadgeDotEl.classList.toggle("attention", hasAttention);
  hubBadgeDotEl.classList.toggle("live", !hasAttention && hasLive);
}

// Starts a lane, or a conflict resolution, for an item of `repoPath`. In the open project it
// starts there and shows; in another repository it runs in that repository's background
// runner, and the open project, view and scroll stay as they are (issue #301, decided with the
// owner on 2026-12-20): a signal says so, with Open to switch and watch it.
async function launchLaneForRepo(payload) {
  const { repoPath, ...lanePayload } = payload;
  if (welcome.refuseWhileOpening()) return;

  if (state.projectOpen && sameRepoPath(state.repo?.root, repoPath)) {
    await startLaneInCurrentRepo(lanePayload);

    return;
  }

  const { path, body } = laneRoute(lanePayload);
  await startInBackground(repoPath, path, body);
}

// Posts `body` to `route` for the repository at `repoPath`, which is not the open one, and says
// it started there, with Open to switch to it (`openPipelineInRepo`). Throws what the server
// refused, for the caller to say.
async function startInBackground(repoPath, route, body) {
  const asked = { method: "POST", body: JSON.stringify(body) };
  const response = await fetchFromCommit(repoRoute(route, repoPath), asked, repoPath);
  if (!response.ok) throw new Error(await response.text());

  const answer = await response.json();
  hub.changed();
  const started = startedWorkOf(route, answer);
  const open = started
    ? { label: "Open", run: () => void openPipelineInRepo({ repoPath, ...started, runId: null }) }
    : null;
  showToast(backgroundStartSays(route, body, answer, repoNameOf(repoPath)), "work", open);

  return answer;
}

// Opens pipeline `pipelineId`, or thread `threadId` when given, of the repository at
// `repoPath`: in the open project at once, else once that repository is open, which the page
// reloads into.
async function openPipelineInRepo({ repoPath, pipelineId, runId, threadId = null }) {
  if (welcome.refuseWhileOpening()) return;

  if (state.projectOpen && sameRepoPath(state.repo?.root, repoPath)) {
    await focusPipelineInCurrentRepo(pipelineId, runId, threadId);

    return;
  }

  await openToGoOn(PENDING_PIPELINE, { repoPath, pipelineId, runId, threadId });
}

// Opens the project at `pending.repoPath`, where the page goes on with `pending` (pending-open.js)
// once it has reloaded into it. `persist` is `hideHub`'s.
async function openToGoOn(key, pending, { persist = true } = {}) {
  // A draft refuses the open before the question standing is dropped for it.
  if (guardDraft("opening another project")) return;

  welcome.dropQuestion();
  keepPending(key, pending);
  const outcome = await leaveForProject(pending.repoPath, { persist });
  if (outcome !== true && outcome !== "conflict") dropPending(key);
}

const plan = planView({
  createDialogEl: $("form-sheet"),
  getSettingsView: () => settings.view(),
  getMonitoredRepos: () => {
    const monitored = hub.monitoredRepos();
    if (monitored.length) return monitored;

    if (state.projectOpen && state.repo?.root) {
      return [{ path: state.repo.root, name: state.repo.name, exists: true }];
    }

    return [];
  },
  ensureMonitoredRepos: () => hub.ensureLoaded(),
  getCurrentRepoRoot: () => (state.projectOpen ? (state.repo?.root ?? null) : null),
  dockLinks: () => hub.dockLinks(),
  findButton: () => hub.findButton(),
  onActiveChange: (active) => {
    planActivity = { active: Boolean(active), attention: false };
    if (typeof runsMain !== "undefined") updateHubActivityDot();
    welcome.refresh();
    if (typeof hub !== "undefined") hub.onLiveWorkChange();
  },
  onPlanCreated: (created) => {
    if (!created?.id) return;
    showHub();
    hub.selectPlan(created.id);
  },
  newIssue: (typed) => hub.openCreateIssue(typed),
  // An issue is created in a repository of the timeline, where a plan may be of the project open.
  canCreateIssue: () => hub.monitoredRepos().some((repo) => repo.exists),
  onOpenHubIssue: (repoPath, number) => {
    showHub();
    hub.selectIssue(repoPath, number);
  },
  issueStanding: (...asked) => hub.issueStanding(...asked),
  onLaunchLane: launchLaneForRepo,
  onError: showError,
  onNotice: (msg) => showToast(msg),
});

const hub = hubView({
  hubEl: $("hub"),
  issueDialogEl: $("form-sheet"),
  reposDialogEl: $("hub-repos"),
  autopilotDialogEl: $("hub-autopilot"),
  eventsDialogEl: $("hub-events"),
  answerDialogEl: $("hub-answer"),
  activityEl: $("top-activity"),
  openMenu: (x, y, actions) => menu.open(x, y, actions),
  openPalette: () => finder.open(),
  showSelf: () => showHub(),
  clearDone: (id, label) => runsMain.deleteWorkItem(id, label),
  onBadgeChange: updateHubBadge,
  // A pull request marked ready, back to draft, closed or merged elsewhere than in its thread.
  onItems: (hub) => {
    const root = state.projectOpen ? (state.repo?.root ?? null) : null;
    runs.followPullRequests(hub, root);
    void followPipelines(hub, root);
  },
  onHiddenChange: () => dock.draw(),
  getSettingsView: () => settings.view(),
  setAutopilotEnabled: (enabled) => settings.setAutopilotEnabled(enabled),
  openSettings: (section) => settings.open(section),
  onPlanIssue: async (item) => {
    const opened = await plan.openForIssue(item);
    if (opened) {
      hub.onLiveWorkChange();
      hub.selectIssue(item.repoPath, item.number, "plan");
    }
  },
  findPlanForIssue: (repoPath, number) => plan.findForIssue(repoPath, number),
  getActiveRepoPath: () => (state.projectOpen ? (state.repo?.root ?? null) : null),
  getActiveRepo: () => (state.projectOpen ? (state.repo ?? null) : null),
  getPipelines: () => pipelineGate.pipelines(),
  // With no project open there is none to read them of.
  getPipelinesFailure: () => (state.projectOpen ? pipelineGate.failure() : null),
  getThreads: () => runs.knownThreads(),
  getRuns: () => runs.knownViews(),
  getRunIndex: () => runs.index(),
  requestRun: (id) => runs.byId(id),
  getPlans: () => plan.sessions(),
  getDraftPlanIds: () => plan.draftPlanIds(),
  getNotes: () => state.notes ?? [],
  requestThread: (id) => runs.thread(id),
  getRunsMain: () => runsMain,
  getPlanView: () => plan,
  onCreatePlan: (typed) => {
    void plan.openCreateDialog(typed);
  },
  openRepo: (path) => {
    if (welcome.refuseWhileOpening()) return;

    if (state.projectOpen && state.repo?.root === path) {
      hideHub();
      setFilesOpen(true);
      showCode();

      return;
    }

    if (guardDraft("opening another project")) return;

    void leaveForProject(path, { persist: false });
  },
  // Refused while a project opens, even for the open one: the server may have opened the
  // next by the time it reads the request.
  openPipeline: openPipelineInRepo,
  // Work on a pipeline of another repository, in its runner, the open project left as it is.
  startInRepo: startInBackground,
  chooseFolderForHub: () => {
    window.ipc?.postMessage("choose-folder:hub");
  },
  launchLane: launchLaneForRepo,
  publishProject: offerToPublish,
  onNotice: showToast,
  onError: showError,
});

// Offers to make a GitHub repository for the open project, which has no remote.
function offerToPublish() {
  openPublishSheet({ dialog: $("form-sheet"), repo: state.repo, publish: publishProject });
}

async function publishProject(asked) {
  const response = await fetch("api/hub/publish", { method: "POST", body: JSON.stringify(asked) });
  if (!response.ok) throw new Error(await response.text());

  const { url, pushError } = await response.json();
  // It has a remote now, whatever the refresh finds: the banner must not offer it again.
  state.repo.localOnly = null;
  hub.changed();
  if (pushError) {
    const push = asked.shown.branch
      ? ` Push it with: git push -u origin ${asked.shown.branch}`
      : "";
    showError(`${asked.name} is on GitHub, but its commits are not: ${pushError.trim()}.${push}`);
  } else {
    showToast(`${url ?? asked.name} is on GitHub, and on the Hub.`);
  }

  void refresh();
}

// Asks about a GitHub repository as a project without one opens, once for each project: the
// Hub's banner offers it from then on. Not over another dialog, a note begun meanwhile or the
// projects screen, nor as another project opens: it waits for the next open. Nor in a page a
// test drives, whose projects have none.
function offerToPublishOnce() {
  const key = `postil.publishAsked:${state.repo.root}`;
  if (!state.repo.localOnly || navigator.webdriver || readChoice(key)) return;
  if (state.composer || state.switching || welcome.isShown()) return;
  if (document.querySelector("dialog[open]")) return;

  saveChoice(key, "true");
  offerToPublish();
}

// The dock under Code and Map.
const dock = codeDock({
  view: () => ({
    send: Boolean(state.send),
    preview: Boolean(state.send?.preview),
    map: isMapAlone(),
    mapOpen: mapMode.open && !isNarrow(),
    beside: mapMode.beside,
    trace: map.canTrace(),
    refresh: map.refreshState(),
    changed: Object.keys(state.repo.fileStatus ?? {}).length > 0,
    file: Boolean(state.file) && !changes.isOpen(),
  }),
  actions: {
    cancel: () => tray.closeSend(),
    preview: () => tray.togglePreview(),
    note: () => code.noteHere("change", (path) => pathNote.open(path, "file")),
    ask: () => code.noteHere("ask", (path) => pathNote.open(path, "file", { intent: "ask" })),
    diff: () => openWorkingDiff(),
    trace: () => map.traceFrom(null),
    fit: () => map.fit(),
    refresh: () => map.refresh(),
    beside: () => setMapBeside(!mapMode.beside),
  },
  findButton: () => hub.findButton(),
  nextButton: () => hub.nextButton({ showing: runsOnScreen() }),
  nextKey: () => hub.nextKey({ showing: runsOnScreen() }),
});

// Find or do anything (Cmd-K): the Hub's work and actions, the views, and the open project's
// files, which show once something is typed.
const finder = palette({
  dialogEl: $("palette"),
  onError: showError,
  entries() {
    const go = [
      {
        id: "timeline",
        icon: "activity",
        kind: "timeline",
        label: "Timeline",
        key: "⌘1",
        run: goToTimeline,
      },
      { id: "code", icon: "code", label: "Code", key: "⌘2", run: () => goToCode() },
      { id: "map", icon: "map", kind: "map", label: "Map", key: "⌘3", run: () => goToMap() },
      { id: "settings", icon: "sliders", label: "Settings", key: "⌘,", run: () => settings.open() },
      { id: "usage", icon: "activity", label: "Usage", key: "⇧⌘U", run: () => usage.open() },
      { id: "setup", icon: "rocket", label: "Set up agents", run: () => wizard.open() },
      {
        id: "updates",
        icon: "arrowDown",
        label: "Check for updates",
        run: () => void updates.check(),
      },
      {
        id: "projects",
        icon: "grid",
        label: "Switch project",
        key: "⇧⌘O",
        run: showProjects,
      },
    ].map((entry) => ({ ...entry, quiet: entry.id !== "code" && entry.id !== "settings" }));
    const files = state.projectOpen ? state.repo.files : [];
    return [
      ...hub.paletteEntries(),
      ...go,
      ...files.map((path) => ({
        id: `file:${path}`,
        icon: "file",
        label: path,
        quiet: true,
        async run() {
          hideHub();
          welcome.hide();
          showCode();
          // As after "Go to File": the arrows and `c` are the code's from here on.
          if (await code.openFile(path)) codeEl.focus();
        },
        async atLine(line) {
          hideHub();
          welcome.hide();
          // A focus that scrolls would stop the code on its way to the line (file-list.js).
          if (await openAtLine(path, line)) codeEl.focus({ preventScroll: true });
        },
      })),
    ];
  },
});

// The rail's Work Tree (inbox.js), made once the Work view it reads from is.
let inbox = null;

const { createNoteFromFinding, fixFindingsWithNewRun } = findingNotes({ state, saveNote, runs });

const runsMain = runsView({
  state,
  runs,
  tray,
  pipelineGate,
  noteOf: (id) => state.notes.find((note) => note.id === id) ?? null,
  openNoteInCode: (note) => {
    hideHub();
    showNoteInCode(note);
  },
  openFile: (path, line = null) => {
    hideHub();
    return openAtLine(path, line);
  },
  openMemory: (id) => memoryDetail.open(id),
  reviewers: reviewerNames,
  reviewerChoices,
  showChanges: (from, to, match = null) => {
    hideHub();
    showChangesAt(from, to, match);
  },
  changeMapState: () => map.changeMapState(),
  showChangeMap: (from, to) => {
    hideHub();
    showMap();
    map.showChangeMap(from, to);
  },
  editNote,
  resolveNote: (note) => changeNote("resolve", note),
  reopenNote: (note) => changeNote("reopen", note),
  deleteNote,
  workDeletedWith: workGoingWith,
  rememberNote,
  makeNoteFromAsk: noteFromAsk,
  createNoteFromFinding,
  fixFindingsWithNewRun,
  sendNoteAlone: (note, { review }) => {
    if (review || !state.settings?.agent?.name) hideHub();
    return tray.sendAlone(note, { review });
  },
  openSendInWorkspace: () => {
    hideHub();
    setTrayOpen(true, { animate: false });
    tray.openSend();
  },
  onPrSubmitted: (message) => {
    showToast(message);
    void pipelineGate.sync();
    hub.changed();
  },
  onPostAndFixPr: async ({ pr, fixInstructions, headRef, baseRef }) => {
    const hubPr = state.repo?.root ? hub.findPrItem(state.repo.root, pr.number) : null;
    await startLaneInCurrentRepo({
      lane: "easy",
      kind: "pullRequest",
      number: pr.number,
      title: hubPr?.title || pr.title,
      body: hubPr?.body ?? pr.body ?? "",
      url: hubPr?.url ?? pr.url ?? "",
      labels: hubPr?.labels ?? pr.labels ?? [],
      baseBranch: baseRef || hubPr?.baseRef || pr.baseBranch || null,
      headBranch: headRef || hubPr?.headRef || pr.headBranch || null,
      headOid: hubPr?.headOid ?? pr.headOid ?? null,
      humanGate: false,
      memories: hubPr?.memories ?? [],
      writablePr: true,
      resolveConflicts: String(hubPr?.mergeable ?? "").toUpperCase() === "CONFLICTING",
      isDraft: hubPr ? Boolean(hubPr.isDraft) : null,
      extraInstructions: fixInstructions,
    });
  },
  repoRoot: () => state.repo?.root ?? null,
  dockLinks: () => hub.dockLinks(),
  findButton: () => hub.findButton(),
  nextButton: (options) => hub.nextButton(options),
  nextKey: (options) => hub.nextKey(options),
  hubPrOf: (prNumber) =>
    state.repo?.root && prNumber ? hub.findPrItem(state.repo.root, prNumber) : null,
  onMergeAsked: (pull) => hub.awaitMerge(pull),
  mergeQuestion: (pull) => hub.mergeQuestion(pull),
  draftReviewStepOf: (prNumber) =>
    state.repo?.root && prNumber ? hub.draftReviewStep(state.repo.root, prNumber) : null,
  onError: showError,
  onListChange: () => inbox?.render(),
  onWorkDeleted: () => hub.changed(),
  pickStage: (id) => hub.pickStage(id),
});

// Draws again the embedded workbench, Code Mode's Work Tree, and the Hub badge after runs,
// pipelines, or notes changed.
function drawViews() {
  runsMain.render({ notifyInbox: false });
  inbox?.render();
  updateHubActivityDot();
  hub.onLiveWorkChange();
  dock.draw();
}

inbox = inboxView({
  listEl: $("inbox"),
  data: () =>
    state.projectOpen
      ? runsMain.inboxData()
      : {
          tree: {
            openNotes: null,
            needsYou: [],
            working: [],
            openPrs: [],
            openPrsCount: 0,
            done: [],
            doneCount: 0,
          },
        },
  open(node) {
    showHub();
    if (node?.key) hub.selectWorkKey(node.key, { pin: true });
  },
  onDeleteItem: (id, label) => runsMain.deleteWorkItem(id, label),
  onClearDone: () => runsMain.clearDoneWork(),
});

runs.onRender(drawViews);
runs.onRender(followChangesThread);
runs.onRender(() => {
  comments.forgetEnded(runs.knownThreads(), runs.index());
  changes.runsChanged();
});
pipelineGate.onChange((_list, { removed = [] } = {}) => {
  if (removed.length > 0) {
    runs.markListStale();
    void runs.sync();
  }
  // Its cards name the stages.
  runs.drawTab();
  changes.runsChanged();
  drawViews();
});

function syncModeNav(mode) {
  const isHub = mode === "hub";
  document.body.classList.toggle("mode-hub", isHub);
  document.body.classList.toggle("mode-reader", !isHub);
}

function saveMode(mode) {
  saveChoice(MODE_STORAGE_KEY, mode);
}

// Presses the rail's button of `view` ("hub" or "files") and clears the other.
function pressRail(view) {
  for (const name of ["hub", "files", "map"]) {
    $(`toggle-${name}`)?.setAttribute("aria-pressed", String(name === view));
  }
}

// Whether the Code workspace (files, code, map, and tray) is in view rather than the Hub.
function inWorkspace() {
  return !hub.isShown();
}

// After Hub hid: with the Code workspace back in view, press Code (and Map while open).
function pressWorkspace({ persist = true } = {}) {
  if (!inWorkspace()) return;

  syncModeNav("reader");
  if (persist) saveMode("reader");
  if (!state.projectOpen) return;

  pressViews();
  dock.draw();
}

// Presses Code and Map for what of them is in sight.
function pressViews() {
  const projects = document.body.classList.contains("welcome-mode");
  const there = inWorkspace() && state.projectOpen && !projects;

  // With no project open there is no code and no map to go to from the projects.
  for (const id of ["toggle-files", "toggle-map"]) $(id).disabled = projects && !state.projectOpen;
  $("toggle-files").setAttribute("aria-pressed", String(there && !isMapAlone()));
  const map = mapMode.open && (!isNarrow() || mapMode.shows === "map");
  $("toggle-map").setAttribute("aria-pressed", String(there && map));
}

// Whether the open project's workspace is on screen, and not the Hub or the projects.
function isProjectInView() {
  return state.projectOpen && !welcome.isShown() && inWorkspace();
}

function showHub({ persist = true } = {}) {
  leaveFocus();
  welcome.hide();
  hub.show();
  syncModeNav("hub");
  pressRail("hub");
  if (persist) saveMode("hub");
}

// Hides the Hub, which covers the Code workspace.
function hideHub({ persist = true } = {}) {
  hub.hide();
  $("toggle-hub").setAttribute("aria-pressed", "false");
  pressWorkspace({ persist });
}

// Shows the projects to switch to, over the Hub or the workspace.
function showProjects() {
  // While an open is under way the Hub is hidden already, and `leaveForProject` knows of it.
  if (!welcome.isShown()) isFromHub = hub.isShown() || (state.switching && isFromHub);
  hideHub({ persist: false });
  welcome.show();
}

// Leaves the Hub or the workspace for the project at `path`. An open that is refused, or asks
// what becomes of a run, says so on the projects, whose way back leads to where it was asked for.
// `persist` is `hideHub`'s; resolves as `requestProject` does.
async function leaveForProject(path, { persist = true } = {}) {
  if (!welcome.isShown()) isFromHub = hub.isShown();
  hideHub({ persist });
  const outcome = await welcome.requestProject("api/open", path);
  if (!welcome.isShown()) isFromHub = false;

  return outcome;
}

// Escape on the projects, or a pick of the open one: back to what they were asked for over.
// Without a project open, only the Hub is there to go back to.
function leaveProjects() {
  if (isFromHub) showHub();
  else if (state.projectOpen) welcome.hide();
}

// The changes cover the code, and with it a note being written on it: an empty one is closed,
// and one with text holds them back. Returns whether it does.
function composerHolds(action) {
  if (!state.composer) return false;
  if (state.composer.text.trim()) return guardDraft(action, { views: false });

  void code.closeComposer({ save: false });

  return false;
}

async function openWorkspaceFromHub({ openMap = false } = {}) {
  // Refused while a project opens, as the Hub's other requests are: the views it shows read
  // from a server that may have opened the next project by then.
  if (welcome.refuseWhileOpening()) return;

  if (state.projectOpen) {
    hideHub({ persist: false });
    pressWorkspace({ persist: true });
    if (openMap) setMapOpen(true);
    else {
      setFilesOpen(true);
      showCode();
    }

    return;
  }

  let repoPath = hub.preferredRepoPath();
  if (!repoPath) {
    await hub.ensureLoaded();
    repoPath = hub.preferredRepoPath();
  }

  if (repoPath) {
    const pending = { repoPath, view: openMap ? "map" : "code" };
    await openToGoOn(PENDING_VIEW, pending, { persist: false });
  } else {
    hideHub({ persist: false });
    welcome.show();
  }
}

// The Timeline button, Cmd-1 and its palette entry. From Code the Hub is as it was left, a draft
// in an item included; in the Hub already, they leave the item for the timeline.
function goToTimeline() {
  if (hub.isShown()) hub.back();
  else showHub();
}

$("toggle-hub").addEventListener("click", goToTimeline);

// ---- Notes --------------------------------------------------------------------------------

// Draws again everything that shows the notes, after `state.notes` changed. The file list
// shows their counts alone, and is drawn again only when one changed: a run's updates read the
// notes again and again (`followRun`), each of which would rank the filter's matches anew, and
// a rebuild moves the tree's tab stop back to the open file.
function redrawNotes() {
  const counts = state.noteCountByPath;
  indexNotes();
  tray.render();
  if (!sameCounts(counts, state.noteCountByPath)) files.render();
  code.redecorate();
  changes.notesChanged();
  drawViews();
}

// Rebuilds `markByLine` for the open file from the map's analysis, with the step numbers of
// the flow the map shows.
function indexMarks() {
  const lineCount = code.lineCount();
  const openDiagramId = map.openDiagramId();
  state.markByLine = fileMarks(map.analysis(), state.file?.path, lineCount, { openDiagramId });
}

// Rebuilds `memories` and `memoryMarkByLine` for the open file from those known of it.
function indexMemories() {
  state.memories = tied.of(state.file?.path ?? null);
  state.memoryMarkByLine = memoryMarks(state.memories, code.lineCount());
}

// ---- Send and run -------------------------------------------------------------------------

// Clears the way for the send step (send-step.js, `open`). Returns false when it cannot
// open: as many runs as a repository may have are under way, or a draft note must be saved
// first.
function beforeSend() {
  // The send step lives in the tray, which focus mode or a collapsed tray hides.
  leaveFocus();
  setTrayOpen(true);
  if (runs.full()) {
    showToast("Three agents are already working: wait for one to end, or stop one.");

    return false;
  }

  // The notes to send are beside the code, which the map alone covers.
  showCode();

  // The prompt covers the code, and with it a note being written.
  if (guardDraft("sending", { views: false })) return false;
  if (state.composer) code.closeComposer({ save: false });
  menu.close();
  changes.close();

  return true;
}

// File edits the run has finished, to tell when the open file may have changed.
function editsDone(run) {
  return foldRun(run.entries).completedEdits;
}

// Coalesces edit-triggered refreshes and prevents overlapping `loadNotes` polls during streaming.
let editRefreshTimer = null;
let notesPolling = false;

// Called after every change to the run. `liveEnded` says another live run ended: an analysis,
// or a run whose end frees one of the 3 places a forced update waits for, so the page refreshes
// and checks HEAD again (`map.check`).
function followRun(run, previous, { liveEnded } = {}) {
  // An analysis is never the latest run: the map follows it.
  map.runChanged();
  $("tab-run").hidden = run === null;
  if (run === null) {
    clearTimeout(editRefreshTimer);
    editRefreshTimer = null;
    if (state.tab === "run") tray.showTab("notes");
    if (liveEnded) refresh().catch((error) => showError(error));

    return;
  }

  const fresh = previous?.id !== run.id;

  // A run that needs the engineer comes to the front. One that starts does not: the send
  // step shows it (`sendNotes`), and a note sent alone from its card is followed on the card.
  if (run.status === "waiting" && previous?.status !== "waiting") {
    // Focus mode or a collapsed tray hides the request: both give way.
    leaveFocus();
    setTrayOpen(true);
    tray.showTab("run");
  }

  // The agent edits files, and the notes are marked sent once it has the prompt: both are
  // read again when the run moves on and when an edit finishes. There is no file watcher
  // (docs/design.md, "Working with the repository").
  const statusChanged = !fresh && previous.status !== run.status;
  const edited = !fresh && !statusChanged && editsDone(previous) !== editsDone(run);
  if (statusChanged || liveEnded) {
    clearTimeout(editRefreshTimer);
    editRefreshTimer = null;
    refresh().catch((error) => showError(error));
    if (run.status === "ended" && previous?.status !== run.status) {
      liveQuotas.refresh({ force: true });
    }
  } else if (edited) {
    clearTimeout(editRefreshTimer);
    editRefreshTimer = setTimeout(() => {
      editRefreshTimer = null;
      refresh().catch((error) => showError(error));
    }, 150);
  } else if (
    !notesPolling &&
    !run.problem &&
    // A follow-up marks no note sent, so it is not waited for.
    !run.followUp &&
    run.notes.some((id) => state.notes.find((note) => note.id === id && isOpen(note)))
  ) {
    // Its notes are marked sent once the agent takes the turn, which is no status change and
    // no edit: read them until they show it. A run whose notes could not be marked says so
    // in `problem`, and they are not read on every update after that.
    notesPolling = true;
    loadNotes()
      .catch((error) => showError(error))
      .finally(() => {
        notesPolling = false;
      });
  }

  tray.render();
}

// ---- MRU Recent-Files Switcher (Cmd-E) ----------------------------------------------------
const mru = createMruSwitcher({
  dialogEl: $("mru-dialog"),
  offerEl: $("code-empty-recent"),
  state,
  openFile: (path) => openAtLine(path),
  beforeOpen: () => {
    hideHub();
    welcome.hide();
    showCode();
  },
});

toastOverDialogs();
hints({ root: document.body, hintEl: $("hover-hint") });
slideThumbs();
pointerLight();
sheetsLeave();

// ---- Input --------------------------------------------------------------------------------

pageKeys({
  state,
  codeEl,
  views: {
    code,
    changes,
    files,
    tray,
    runs,
    runsMain,
    map,
    hub,
    plan,
    welcome,
    finder,
    mru,
    pathNote,
  },
  go: {
    goToTimeline,
    goToCode,
    goToMap,
    hideHub,
    showFiles,
    showCode,
    leaveProjects,
    leaveFocus,
    setTrayOpen,
    inWorkspace,
    inFocus,
    isMapAlone,
    isTrayOpen,
  },
});

holdToTalk({
  // In the composer, "save" said alone saves the note.
  boxOptions(box) {
    if (!state.composer?.node?.contains(box)) return undefined;

    return {
      onFinal(text) {
        if (normalizeVoice(text) !== "save") return null;

        return () => {
          if (!state.composer?.text.trim()) {
            showToast("Nothing to save.");

            return;
          }

          showToast("Save");
          code.closeComposer({ save: true });
        };
      },
    };
  },
  runCommand: voiceCommands({
    state,
    isProjectInView,
    code,
    changes,
    files,
    tray,
    runs,
    noteDetail,
    showCode,
    showMap,
    showFiles,
    showChangesAt,
    leaveFocus,
  }),
});

// A draft note lives only in the page, so anything that would end the page (quitting,
// switching projects) first sends the engineer back to it. Returns whether there is one.
// `views: false` passes over the drafts the Runs and Reviews views keep, as the send step
// does: it covers the code, not those views, which keep their drafts while hidden.
function guardDraft(action, { views = true } = {}) {
  // A draft in an open dialog (a note's text being edited, a follow-up) keeps its dialog,
  // which says why.
  if ([noteDetail, pathNote, runs, remember].some((dialog) => dialog.holdDraft(action))) {
    return true;
  }

  if (views && plan.hasDraft()) {
    closeDialogs();
    welcome.hide({ keepQuestion: true });
    showHub();
    const draftPlanId = plan.draftTargetPlanId();
    if (draftPlanId) hub.selectPlan(draftPlanId);
    plan.revealDraft();
    showToast(`Save or clear your draft in Hub before ${action}.`, "you");

    return true;
  }

  if (views && runsMain.hasDraft()) {
    closeDialogs();
    welcome.hide({ keepQuestion: true });
    const holder = runsMain.draftHolderInfo();
    showHub();
    if (holder?.key) {
      hub.selectWorkKey(holder.key, { prViewTab: holder.prReviewTab ? "review" : null });
    }

    runsMain.revealDraft();
    showToast(`Save or clear your draft in Hub before ${action}.`, "you");

    return true;
  }

  if (views && hub.hasDraft()) {
    closeDialogs();
    welcome.hide({ keepQuestion: true });
    showHub();
    hub.revealDraft();
    showToast(`Save or clear your draft in Hub before ${action}.`, "you");

    return true;
  }

  // A flow's question in the map's box: the box must be in view to be asked or cleared. It
  // takes the focus last: `welcome.hide` gives it to the code, which would blur the box.
  if (map.hasDraft()) {
    uncoverWorkspace();
    showMap();
    map.holdDraft(action);

    return true;
  }

  // A note being written in the changes view: the view must be in view to save or discard it.
  if (changes.hasDraft()) {
    uncoverWorkspace();
    showCode();
    changes.holdDraft(action);

    return true;
  }

  if (!state.composer?.text.trim()) return false;

  // The note must be in view to be saved or discarded.
  uncoverWorkspace();
  showCode();
  const label = state.composer.node.querySelector(".composer-label");
  const draft =
    state.composer.intent === "ask" ? "Ask or discard this question" : "Save or discard this note";
  label.textContent = `${draft} before ${action}.`;
  label.classList.add("failed");
  state.composer.node.querySelector("textarea").focus();

  return true;
}

// Closes every open dialog: a draft must be in view, and a modal over it would make it inert.
function closeDialogs() {
  for (const dialog of document.querySelectorAll("dialog[open]")) dialog.close();
}

// Brings the workspace into view for a draft in it: no dialog, view or welcome screen over it.
// The welcome screen's question stands: the draft is why it waits.
function uncoverWorkspace() {
  closeDialogs();
  hideHub();
  welcome.hide({ keepQuestion: true });
}

function quit() {
  if (!guardDraft("quitting")) window.ipc.postMessage("quit");
}

// There is no file watcher (docs/design.md, "Working with the repository"): the file list,
// the open file, and the notes change while the engineer is in another app, so all three are
// read again on return and drawn once, so the notes never show on the old text. Not while
// the composer is open: reading the file again would move its lines under the text. The
// analysis is read again either way, and then compared with HEAD, which may start the forced
// update (`map.check`). A refresh the composer held back is made once it closes
// (`refreshOwed`): a run that ended meanwhile would otherwise leave its notes as they were
// until the window next took the focus.
let refreshes = 0;
let refreshOwed = false;
async function refresh() {
  // A project being opened replaces this page: what a refresh drew would be thrown away,
  // and its requests would already reach the new project.
  if (state.switching) return;

  runs.forget();

  // The welcome screen is what is on screen, whether or not a project is open behind it.
  if (welcome.isShown()) {
    await welcome.loadRecent();

    return;
  }

  if (!state.projectOpen) return;

  // Another window may have started a pipeline or moved one on.
  void pipelineGate.sync();

  // The definitions index looks at the files again on its own thread (src/definitions.rs);
  // nothing here waits for it. Even with the composer open: the index moves no line.
  void fetch("api/definitions/refresh", { method: "POST" });

  // Another window may have analyzed the repository, or the code under a node moved. With the
  // composer open the file is not read again, but the map is.
  if (state.composer) {
    refreshOwed = true;
    map
      .load()
      .then(() => map.check())
      .catch((error) => showError(error));

    return;
  }

  refreshOwed = false;
  const path = state.wanted;

  // A later refresh may answer first, as a run's edits come one after another: only the
  // latest refresh draws, or an older file would be painted over a newer one.
  const generation = ++refreshes;
  const [repo, notes, analysis, file] = await Promise.all([
    fetch("api/repo").then(async (response) => (response.ok ? response.json() : null)),
    fetchNotes(),
    map.fetchAnalysis(),
    path ? code.fetchFile(path) : null,
  ]);
  // Before the check below, and before the file, which indexes the stripes and chips with the
  // notes, so both are drawn on the new text. Even when the engineer moved on: a file opened
  // meanwhile is indexed against the analysis the map holds, and dropping this reply would
  // leave it without its stripes until the next focus. Its number keeps a newer reply's.
  void map
    .applyAnalysis(analysis)
    .then(() => map.check())
    .catch((error) => showError(error));

  // A later refresh draws what it read.
  if (generation !== refreshes) return;

  // A note begun while the replies were in flight: the refresh waits for it, as one asked for
  // with the composer open does.
  if (state.composer) {
    refreshOwed = true;

    return;
  }

  // Another file asked for meanwhile wins the pane: this one's text is dropped. The file list
  // and the notes are drawn all the same, or they would stay as they were until the next focus.
  const moved = state.wanted !== path;

  const prevFiles = state.repo?.files ?? null;
  const prevStatus = state.repo?.fileStatus ?? {};
  const prevCounts = state.noteCountByPath;

  // A file edited outside, though listed already, changes its git status: the Changed count,
  // the file's letter and the Diff button are drawn from it.
  const filesChanged = repo
    ? !sameStrings(prevFiles, repo.files) || !sameStatus(prevStatus, repo.fileStatus ?? {})
    : false;
  if (repo) showRepo(repo);
  applyNotes(notes);
  if (file && !moved) {
    code.showFile(path, file, { keepView: true });
  } else {
    indexNotes();
    code.redecorate();
  }

  const countsChanged = !sameCounts(prevCounts, state.noteCountByPath);
  tray.render();
  changes.notesChanged();
  void readWorkingDiffAgain();

  // The Runs view lists each thread's notes, with their text and state.
  drawViews();
  if (filesChanged || countsChanged) files.render();
}

function sameStrings(a, b) {
  if (!a || !b || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) if (a[i] !== b[i]) return false;
  return true;
}

function sameStatus(a, b) {
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every((key) => a[key] === b[key]);
}

function sameCounts(a, b) {
  if (a.size !== b.size) return false;
  for (const [k, v] of a) if (b.get(k) !== v) return false;
  return true;
}

window.addEventListener("focus", () => {
  // Before `refresh`, whose `forget` drops the threads read: the engineer may have merged a
  // pull request on GitHub while away.
  runs.checkPullRequests();
  liveQuotas.refresh();
  refresh().catch((error) => {
    state.notesError = String(error);
    tray.render();
  });
});

// A click that a redraw took the pressed node from still lands (dom.js).
keepClicksAcrossRedraws();

// The window has no title bar, so the page says where it can be dragged from.
window.addEventListener("mousedown", (event) => {
  if (event.button !== 0 || !event.target.closest("[data-drag]")) return;
  if (event.target.closest("button, input, textarea, a, .repo-pill")) return;
  window.ipc.postMessage("drag");
});

// Whether the last input was a key, for the focus rings of the scrolling panes (app.css,
// `keyboard-input`). `:focus-visible` alone is not enough: the page moves focus to the code
// pane by script, and WebKit then shows the ring whenever the element that had focus showed
// it, which a focused text area always does. Clicking Save in the composer would ring the
// whole code pane. Captured, so a handler that stops the event cannot hide it.
window.addEventListener("keydown", () => document.body.classList.add("keyboard-input"), true);
window.addEventListener(
  "pointerdown",
  () => document.body.classList.remove("keyboard-input"),
  true,
);

// ---- Start --------------------------------------------------------------------------------

function showRepo(repo) {
  const prevFiles = state.repo?.files ?? null;
  const prevRoot = state.repo?.root ?? null;
  state.repo = repo;

  // The buttons that act on a second click name it in what arms them (confirm-keys.js).
  armIn(repo.root);
  const filesChanged = !sameStrings(prevFiles, repo.files);
  if (filesChanged) state.tree = buildTree(repo.files);
  if (filesChanged || prevRoot !== repo.root) {
    fileNamed = fileIndex(repo.files, repo.root);
    fileLinksChanged();
  }

  const repoTitle = `${repo.root}\nSwitch project (⇧⌘O)`;
  $("repo-name").textContent = repo.name;
  $("repo-name").title = repoTitle;
  const repoPill = document.querySelector(".repo-pill");
  if (repoPill) repoPill.title = repoTitle;
  $("repo-branch").textContent = repo.branch || "detached HEAD";

  // Set once by the Rust process when the recent projects could not be updated. It does
  // not stop anything, so it is a line under the branch, not a dialog.
  const warning = $("repo-warning");
  warning.hidden = !repo.warning;
  if (repo.warning) warning.textContent = repo.warning;
  mru.offer();
}

// What the Rust process calls into the page:
// - `openFolder`, with the folder from the Open Folder dialog, or one dropped on the window;
// - `menu`, with the id of a menu bar command (src/menu.rs, `Command::id`). The page runs
//   them, so they share its guards, such as a draft note blocking Quit.
// - `dictation`, the bridge to native on-device speech recognition (`src/dictation.rs`).
setDictationContext(() => {
  const words = new Set();
  if (state.file?.path) {
    words.add(state.file.path);
    const base = state.file.path.split("/").at(-1);
    if (base) words.add(base);
  }

  for (const label of map.nodeLabels()) {
    if (label) words.add(label);
  }

  return [...words];
});
window.postil = {
  openFolder: (path) => {
    menu.close();
    if (welcome.refuseWhileOpening()) return;

    void leaveForProject(path);
  },
  addHubFolder: (path) => {
    menu.close();
    void hub.addMonitoredRepo(path);
  },
  menu: (command) => {
    // A click in the menu bar reaches the page as no event at all, so nothing else closes
    // the right-click menu: it would stay drawn over the welcome screen or the filter.
    menu.close();
    if (command === "open-folder") {
      welcome.chooseFolder();
    } else if (command === "switch-project") showProjects();
    else if (command === "go-to-file") goToFile();
    else if (command === "settings") {
      wizard.close();
      settings.open();
    } else if (command === "setup-wizard") {
      if (settings.close()) wizard.open();
    } else if (command === "usage") usage.open();
    else if (command === "check-for-updates") void updates.check();
    else if (command === "focus-mode") toggleFocus();
    else if (command === "files") toggleFiles();
    else if (command === "map") toggleMap();
    else if (command === "map-markers") toggleMapMarkers();
    else if (command === "close-window" || command === "quit") quit();
  },
  // The run changed (src/run.rs); fetch what is new.
  runChanged: () => {
    void runs.sync();
    // Told of by a project in the background too: with none open there are none to read.
    if (state.projectOpen) void pipelineGate.sync();
  },
  // The Hub changed (src/hub.rs): a sync ended, an event was raised or read, Autopilot launched
  // or was paused. Not told by `runChanged`, which comes with a run's every chunk.
  hubChanged: () => {
    hub.changed();
    plan.changed();
    if (runsMain.isEmbedded()) runsMain.render();
  },
  dictation: dictationBridge(),
};

// ---- The way back to the workspace --------------------------------------------------------

// What the rail's Code and Map buttons do while the workspace is not in view: nothing on the
// welcome screen, else they bring the workspace back, with the map (`openMap`) or the file
// list; with no project open, the welcome screen. Returns whether that was the case, and so
// the button's click is done.
function backToWorkspace(openMap) {
  if (welcome.isShown()) {
    if (!state.projectOpen) return true;
    if (openMap) goToMap();
    else goToCode();

    return true;
  }

  if (hub.isShown()) {
    void openWorkspaceFromHub({ openMap });

    return true;
  }

  if (!state.projectOpen) {
    welcome.show();

    return true;
  }

  return false;
}

// Cmd-2: the Code workspace, over whatever covers it.
function goToCode() {
  if (state.projectOpen) {
    hideHub();
    welcome.hide();
    if (isMapAlone()) showCode();
  } else {
    void openWorkspaceFromHub({ openMap: false });
  }
}

// Cmd-3: the map, over whatever covers it.
function goToMap() {
  if (state.projectOpen) {
    hideHub();
    welcome.hide();
    showMap();
    map.focus();
  } else {
    void openWorkspaceFromHub({ openMap: true });
  }
}

// Focuses the file filter, as Cmd-P does. Nothing to find on the welcome screen.
function goToFile() {
  if (welcome.isShown() || !state.projectOpen) return;
  if (hub.isShown()) hideHub();
  // The filter is in the file list, which focus mode or a collapsed drawer hides.
  showFiles();
  files.openFilter();
}

// ---- The map and the code ----------------------------------------------------------------

// Opens the map at node `nodeId` of diagram `diagramId`, a click on its stripe or chip in the
// code.
function openNodeInMap(diagramId, nodeId) {
  showMap();
  map.revealNode(diagramId, nodeId);
}

// The map follows the code pane's line while it shows.
function syncCodeToMap() {
  if (!map.isShown()) return;
  const active = code.activeLine();
  map.followCode(active?.path ?? null, active?.line ?? null);
}

// View > Map Markers: the stripes and chips go, or come back.
function toggleMapMarkers() {
  state.mapMarkers = !state.mapMarkers;
  code.redecorate();
}

// Writes a note on the code a map node's reference `anchor` points at, or asks about it
// (`intent` "ask"): on its lines in the composer, or on its whole file or folder.
async function writeOnAnchor(anchor, intent) {
  if (anchor.target !== "lines") {
    pathNote.open(anchor.path, anchor.target, { intent });

    return;
  }

  showCode();
  if (!(await code.bringFile(anchor.path))) return;

  const range = { start: anchor.lines.start - 1, end: anchor.lines.end - 1 };
  code.openComposer(range, { intent });
}

// ---- Settings -----------------------------------------------------------------------------
//
// The Rust process keeps them (src/settings.rs) and sets the window's theme at start; the
// page applies the rest, and sends a changed theme back to the window.

// The theme the window has, so only a change is sent.
let appliedTheme = null;

function applySettings(settings) {
  // A saved theme or font size changes neither the agents nor the workflow: only a change of
  // those redraws the send bar and the Hub's stages and checks the analysis again.
  const effects = settingsEffects(state.settings, settings);
  state.settings = settings;
  const metrics = codeMetrics(settings.codeFontSize);
  const root = document.documentElement.style;
  root.setProperty("--code-font-size", `${metrics.fontSize}px`);
  root.setProperty("--line-height", `${metrics.lineHeight}px`);
  root.setProperty("--tab-width", String(settings.tabWidth));
  code.setLineHeight(metrics.lineHeight);

  // The notes beside the lines go with them.
  tray.render();

  // The first settings are the ones the window started with.
  if (appliedTheme !== null && settings.theme !== appliedTheme) {
    window.ipc.postMessage(`theme:${settings.theme}`);
  }

  appliedTheme = settings.theme;
  liveQuotas.setSettings(settings);
  showMemoryState();
  if (effects.workflow) {
    tray.renderSendBar();
    hub.invalidateStages();
    plan.invalidateModels();
  }

  // Another Analyzer may start the forced update a missing one held back.
  if (effects.analyzer && state.projectOpen) {
    void map.check().catch((error) => showError(error));
  }
}

const liveQuotas = usageBar({
  stripEl: $("quota-strip"),
  openUsage: (agent) => usage.open(agent),
});

// Whether hippius-mem was ready, with no check or set up under way, when `showMemoryState` last
// looked.
let wasMemoryReady = false;
// Whether an answer to `connectMemory` is awaited.
let isMemoryAsked = false;

// Has hippius-mem start and answer in the open project, so its memories load at once when a file
// opens, and shows how that goes. Not in a benchmark, which measures the window and asks no one
// anything.
function connectMemory() {
  if (!state.projectOpen || state.repo?.bench || isMemoryAsked) return;

  isMemoryAsked = true;
  memoryRing.setLink({ state: "connecting" });
  pollMemory("api/memory/connect", {
    method: "POST",
    onReply(reply) {
      if (reply.state === "pending") return;

      isMemoryAsked = false;
      const problem = replyProblem(reply);
      memoryRing.setLink(problem === null ? { state: "ready" } : { state: "failed", problem });
    },
  });
}

// Shows where team memory stands in the top bar, and lights the settings button while it is set
// up and cannot work. Once it is found ready, it is asked again for what it could not answer
// before; not at every change of the settings, as each ask may hold it for its whole time limit.
function showMemoryState(memoryView = settings?.view?.()?.memory) {
  memoryRing.setMemory(memoryView, state.settings?.agentMemory ?? false);
  // Each check and set up that ends has hippius-mem asked again, the state the same or not: its
  // server may be another one, and what failed before may work.
  const isReady = memoryView?.state?.kind === "ready" && !memoryView.pending;
  if (isReady && !wasMemoryReady) {
    connectMemory();
    tied.askIfFailed();
  }

  wasMemoryReady = isReady;
  const mem = memoryBackendSummary(memoryView);
  const isBroken = mem.kind === "missing";
  $("memory-dot").hidden = !isBroken;
  $("open-settings").title = isBroken
    ? `Settings (⌘,). ${mem.title}: ${mem.detail}`
    : "Settings (⌘,)";
}

const settings = settingsDialog($("settings"), {
  apply: applySettings,
  openWizard: () => wizard.open(),
  quotaBadge: (name) => liveQuotas.inlineBadge(name),
  onMemoryChanged: () => {
    showMemoryState();
  },
});
const wizard = wizardDialog($("wizard"), {
  apply: applySettings,
  onSaved: (view) => {
    settings.sync(view);
    showMemoryState(view?.memory);
  },
  openFolder: () => {
    welcome.chooseFolder();
  },
  canOpenFolder: () => !state.projectOpen,
  openSettings: () => settings.open(),
  quotaBadge: (name) => liveQuotas.inlineBadge(name),
});
showMemoryState();
$("open-settings").addEventListener("click", () => {
  wizard.close();
  settings.open();
});

const usage = usageDialog($("usage"), {
  openSettings: () => {
    $("usage").close();
    settings.open();
  },
  onView: (view) => liveQuotas.syncView(view),
});
$("usage").addEventListener("close", () => liveQuotas.refresh());

const updates = updateDialog($("update-sheet"), {
  blocked: () => guardDraft("relaunching"),
  quit: () => window.ipc.postMessage("quit"),
});

// The view the Hub asked for, only in the repository it was asked for: a key left by an open
// that never happened must not land in another project.
function takePendingView(repo) {
  try {
    const pending = takePending(PENDING_VIEW);

    return sameRepoPath(pending?.repoPath, repo.root) ? pending.view : null;
  } catch {
    // Not JSON: dropped, as the repository it was for is unknown.
    return null;
  }
}

// Shows `pendingView`, or the projects as Postil starts, or the view the page was left in.
function showFirstView(settingsView, pendingView) {
  if (pendingView) {
    if (["hub", "runs", "reviews"].includes(pendingView)) {
      showHub();

      return;
    }

    syncModeNav("reader");
    if (pendingView === "map") setMapOpen(true);
  } else if (
    !settingsView?.firstRun &&
    !settingsView?.settings?.reopenLastProject &&
    !navigator.webdriver &&
    !sessionStorage.getItem("postil.greeted")
  ) {
    sessionStorage.setItem("postil.greeted", "1");
    syncModeNav("reader");
    welcome.show();
  } else if (readChoice(MODE_STORAGE_KEY) === "hub") {
    showHub({ persist: false });
  } else {
    syncModeNav("reader");
  }
}

// Shows the pipeline or thread this project was opened for, if it was for one.
async function goToPendingPipeline(repo) {
  try {
    const pending = takePending(PENDING_PIPELINE);
    const target = pending?.pipelineId || pending?.threadId;
    if (!target) return;

    if (!sameRepoPath(pending.repoPath, repo.root)) {
      showToast("Opened a different repository than the pending Hub run.");

      return;
    }

    const { pipelineId, runId = null, threadId = null } = pending;
    await focusPipelineInCurrentRepo(pipelineId, runId, threadId);
    // The project was switched to show it: said, never silent (#364).
    showToast(switchedToShowSays(repo.name, target));
  } catch (error) {
    showError(error.message ?? error);
  }
}

async function start() {
  // Not waited for: what is kept shows once it is here.
  void followKept({
    onChange() {
      hub.redraw();
      changes.runsChanged();
    },
    onError: showError,
  });

  // The icons load beside the repository, not before it: the tree can draw without them.
  loadIcons();

  // Fetch settings, layout, and repo info in parallel to eliminate the startup waterfall.
  const [settingsView, , response] = await Promise.all([
    settings.load().catch(() => null),
    loadLayout().catch(() => {}),
    fetch("api/repo"),
  ]);
  showMemoryState();
  if (!response.ok) {
    // In the part for it: the pane's hints stay for the file list to come.
    $("code-empty").classList.add("has-problem");
    $("code-empty").querySelector(".problem").textContent = await response.text();

    return;
  }

  const repo = await response.json();
  document.body.classList.toggle("no-project", repo === null);
  if (repo === null) {
    // Keep the repository pill populated for Hub mode before any project is open; welcome mode
    // hides it via `body.welcome-mode.no-project`.
    const emptyTitle = "Open or switch project (⇧⌘O)";
    $("repo-name").textContent = "Switch project…";
    $("repo-name").title = emptyTitle;
    const repoPill = document.querySelector(".repo-pill");
    if (repoPill) repoPill.title = emptyTitle;
    $("repo-branch").textContent = "";
    liveQuotas.start();
    hub.changed();
    plan.loadBackground();
    if (settingsView?.firstRun) {
      showHub({ persist: false });
      wizard.open({ firstRun: true, view: settingsView });
    } else if (navigator.webdriver) {
      showHub({ persist: false });
    } else {
      sessionStorage.setItem("postil.greeted", "1");
      welcome.show();
    }

    return;
  }

  state.projectOpen = true;
  setTrayOpen(isTrayOpen(), { animate: false, persist: false });
  showRepo(repo);

  // One that was set up is connected to at once: its check may take minutes.
  // As it is now: a poll may have told of its end since `settingsView`.
  const memoryView = settings.view()?.memory;
  if (memoryView?.state?.kind === "ready" || (!memoryView?.state && isConfigured(memoryView))) {
    connectMemory();
  }

  // Load open folders, notes, analysis, latest run, and pipeline gate in parallel, then render
  // `#files` once.
  const runsSync = runs.sync();
  const gateSync = pipelineGate.sync();
  const [, notes, analysis] = await Promise.all([
    files.loadFolders().catch(() => {}),
    fetchNotes().catch((error) => {
      state.notesError = String(error);
      return null;
    }),
    map.fetchAnalysis().catch((error) => {
      showError(error);
      return null;
    }),
  ]);
  if (notes) {
    applyNotes(notes);
    indexNotes();
  }

  files.render();
  tray.render();
  updateHubActivityDot();
  hub.changed();
  plan.loadBackground();
  if (analysis) {
    await map.applyAnalysis(analysis).catch((error) => showError(error));
  }

  // Finish awaiting the latest run and pipeline gate started in parallel above.
  await Promise.all([runsSync, gateSync]);

  showFirstView(settingsView, takePendingView(repo));
  await goToPendingPipeline(repo);

  if (state.repo.bench) {
    await runBench(state.repo.bench, { code, codeEl });

    return;
  }

  liveQuotas.start();

  // Not in a benchmark, above: it measures the window, and asks no one anything.
  updates.watch();

  // Commits made while Postil was closed are checked once it opens.
  void map.check().catch((error) => showError(error));
  if (settingsView?.firstRun) wizard.open({ firstRun: true, view: settingsView });
  offerToPublishOnce();
}

// A promise nobody awaits, such as an event handler's async call, would otherwise fail
// without a word: its error is shown as any other failure is. One listener rather than a
// `.catch` at each call site, so a call added later is covered too (review item JS7).
addEventListener("unhandledrejection", (event) => {
  showError(event.reason?.message ?? event.reason);
});

start();
