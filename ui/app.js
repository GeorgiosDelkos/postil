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
import {
  getDictationContext,
  isBoxDictating,
  setDictationContext,
  startDictationFor,
  stopActiveDictation,
} from "./dictation.js";
import { dividers } from "./dividers.js";
import { $, backButton, el, isComposing, keepClicksAcrossRedraws } from "./dom.js";
import { showError, showToast, toastOverDialogs } from "./toast.js";
import { loadIcons } from "./ui-icons.js";
import { armIn } from "./confirm-keys.js";
import { fileHistory } from "./file-history.js";
import { fileList } from "./file-list.js";
import { rank as rankFiles } from "./fuzzy.js";
import {
  backgroundStartSays,
  laneRoute,
  memoryBackendSummary,
  repoNameOf,
  repoRoute,
  startedLaneSays,
  startedWorkOf,
  switchedToShowSays,
} from "./hub.js";
import { hints } from "./hints.js";
import { hubView } from "./hub-view.js";
import { planView } from "./plan-view.js";
import { inboxView } from "./inbox.js";
import { fileIndex } from "./markdown-targets.js";
import { memoryDialog } from "./memory-dialog.js";
import { memoryTab } from "./memory-tab.js";
import { noteDialog } from "./note-dialog.js";
import {
  asksStill,
  findingDrafts,
  fullPlace,
  lineText,
  noteMarks,
  onRepo,
  openNoteLike,
} from "./note-place.js";
import { notesTray } from "./notes-tray.js";
import { pathNoteDialog } from "./path-note-dialog.js";
import { planGateView } from "./plan-gate.js";
import { rememberDialog } from "./remember-dialog.js";
import { runPanel } from "./run-panel.js";
import { runsView } from "./runs-view.js";
import { foldRun } from "./run-fold.js";
import {
  escapeAction,
  hasBeforeSnapshot,
  isAsk,
  isOpen,
  isResolved,
  sentIn,
  workDeletedWith,
} from "./run.js";
import { settingsDialog } from "./settings-dialog.js";
import { codeMetrics, formatSlot, settingsEffects } from "./settings.js";
import { followTip, threadTip } from "./run-threads.js";
import { reportOf } from "./run-reply.js";
import { reviewOf } from "./run-review.js";
import { buildTree } from "./tree.js";
import { usageBar } from "./usage-bar.js";
import { updateDialog } from "./update-dialog.js";
import { usageDialog } from "./usage-dialog.js";
import { command as voiceCommand, normalize as normalizeVoice } from "./voice.js";
import { welcomeScreen } from "./welcome.js";
import { wizardDialog } from "./wizard-dialog.js";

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
  // so it lands in this project and not the next (file-list.js, the open folders): run once
  // then, by the welcome screen.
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
  menu,
  files,
  indexNotes,
  indexMarks,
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
    hideViews();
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
    trayOpen &&
    !inFocus() &&
    !changes.isOpen() &&
    !isMapAlone(),
  onSendChange: () => dock.draw(),
  onTab: (tab) => (tab === "memory" ? memory.show() : memory.hide()),
});

// Team memory: the tray's Memory tab and a memory's dialog.
const memoryDetail = memoryDialog($("memory-dialog"));
const memory = memoryTab({
  panelEl: $("memory"),
  headerEl: $("memory-header"),
  currentFile: () => (state.file ? { path: state.file.path, node: map.selectedNodeLabel() } : null),
  openMemory: (id) => memoryDetail.open(id),
  openSettings: () => settings.open("memory"),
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
    void loadNotes();
  },
});

// Opens the Remember dialog on `note`, to draft a team memory from it.
function rememberNote(note) {
  remember.open({ note: note.id, where: `${note.id} · ${fullPlace(note)}`, body: note.body });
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

// What a run changed, over the open file; Esc, or opening a file, gives the pane back.
const changes = changesView({
  viewEl: $("changes-view"),
  setHeader: (title, meta, controls) => {
    holdHeader(
      title,
      backButton(() => changes.close(), "Back to the file", "changes-close"),
    );
    tray.render();
    $("file-meta").replaceChildren(...controls, el("span", "meta-counts", meta));
  },
  notes: () => state.notes,
  noteCard: (note) => tray.noteCard(tray.cardOf(note), () => noteDetail.open(note.id)),
  addNote: async (path, line, text = "") => {
    if (await code.openFile(path)) {
      code.openComposer({ start: line - 1, end: line - 1 }, text ? { text } : undefined);
    }
  },
  saveInlineNote: async ({ path, line, snippet, body }) => {
    const outcome = await noteChange(() =>
      fetch("api/notes", {
        method: "POST",
        body: JSON.stringify({ path, lines: { start: line, end: line }, snippet, body }),
      }),
    );
    if (!outcome.ok) return outcome.text;
    if (outcome.taken) redrawNotes();
    showToast(`Saved note on ${path}:${line}`);

    return null;
  },
  onError: showError,
  onDraftLetGo: followChangesThread,
  onClose: () => {
    restoreHeader();
    tray.render();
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
// `nothing` as a notice when it has no change.
let diffAsked = 0;
async function openDiff(url, title, nothing) {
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
    changes.showRawDiff(title, diff);
  } catch (error) {
    if (!isLate()) showError(error?.message ?? error);
  }
}

const openWorkingDiff = (path = null) =>
  openDiff(
    path ? `api/working-diff?path=${encodeURIComponent(path)}` : "api/working-diff",
    "Not committed yet",
    "All is committed.",
  );

const history = fileHistory({
  hostEl: $("file-history"),
  isChanged: (path) => Boolean(state.repo.fileStatus?.[path]),
  openUncommitted: (path) => openWorkingDiff(path),
  openCommit: (path, { id, subject }) =>
    openDiff(
      `api/file/commit?path=${encodeURIComponent(path)}&id=${id}`,
      subject,
      "This commit left the file's text as it was.",
    ),
  onError: showError,
});

const noteDetail = noteDialog($("note-dialog"), {
  find: (id) => {
    const note = state.notes.find((candidate) => candidate.id === id);
    return note ? { note, run: tray.runFor(note) } : null;
  },
  canSend: (note) =>
    tray.canSendAlone() && !isResolved(note) && !isAsk(note) && !tray.inLiveRun(note),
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
  makeNote,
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
  add: addPathNote,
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

// What Space presses or chooses where it has the focus: a list and its rows are no controls.
const PRESSED_BY_SPACE = 'button, a, summary, [role]:not([role="list"], [role="listitem"])';

// Whether the map shows (View > Map, Cmd-Shift-M), for this window's session, whether beside
// the code or alone, and which of the two shows while they do not share the window.
const MAP_BESIDE_KEY = "postil.mapBeside";
const mapMode = { open: false, shows: "map", beside: readStorage(MAP_BESIDE_KEY) === "true" };

// Whether the file list drawer shows beside the activity bar (View > Files, Cmd-B).
const MODE_STORAGE_KEY = "postil.appMode";
const READER_TRAY_STORAGE_KEY = "postil.readerTrayOpen";

function readStorage(key) {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function writeStorage(key, value) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Ignore storage quota or private-mode errors.
  }
}

let filesOpen = true;
let trayOpen = readStorage(READER_TRAY_STORAGE_KEY) !== "false";
let hubOpenCount = 0;
let planActivity = { active: false, attention: false };

const layout = dividers({ onNarrow: drawMapMode, mapBeside: mapMode.beside });

const map = diagramView({
  mapEl: $("map"),
  dialogEl: $("node-dialog"),
  runs,
  menu,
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

const welcome = welcomeScreen({
  state,
  welcomeEl,
  codeEl,
  guardDraft,
  leaveFocus,
  beforeSwitch: () => files.flushPendingSave(),
  onBeforeShow: () => hideViews({ persist: false }),
  onRecentRemoved: (path) => hub.recentRemoved(path),
  onToggle: () => pressViews(),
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
    // The Hub's items, of every repository it follows: never a bare "47 open" (#364).
    if (hubOpenCount === 0) return { tone: "work", text: "" };

    const items = hubOpenCount === 1 ? "issue or PR" : "issues and PRs";

    return { tone: "work", text: `${hubOpenCount} ${items}` };
  },
  // What the Hub asked to do once `path` opens waits on the run question; dropped with it.
  onQuestionDropped: (path) => {
    for (const key of [PENDING_PIPELINE_KEY, PENDING_VIEW_KEY]) {
      let pending = null;
      try {
        pending = JSON.parse(sessionStorage.getItem(key));
      } catch {
        // Not JSON: kept, and checked against the project as it opens.
      }
      if (sameRepoPath(pending?.repoPath, path)) sessionStorage.removeItem(key);
    }
  },
});

const PENDING_PIPELINE_KEY = "postil:pendingPipeline";
const PENDING_VIEW_KEY = "postil.hub.pendingView";

// Compares repository paths tolerating macOS `/private` canonicalization differences (e.g. `/var`
// vs `/private/var`) so pending Hub view/lane keys still match after `Repo::open`.
function sameRepoPath(a, b) {
  if (!a || !b) return false;
  if (a === b) return true;
  return a.replace(/^\/private(?=\/)/, "") === b.replace(/^\/private(?=\/)/, "");
}

const pipelineGate = planGateView();

async function startLaneInCurrentRepo(payload) {
  const { path, body } = laneRoute(payload);
  const response = await fetch(path, { method: "POST", body: JSON.stringify(body) });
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

function updateHubBadge(openCount) {
  const n = Number(openCount) || 0;
  hubOpenCount = n;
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
  const response = await fetch(repoRoute(route, repoPath), {
    method: "POST",
    body: JSON.stringify(body),
  });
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

  // A draft refuses the open before the question standing is dropped for it.
  if (guardDraft("opening another project")) return;

  welcome.dropQuestion();
  sessionStorage.setItem(
    PENDING_PIPELINE_KEY,
    JSON.stringify({ repoPath, pipelineId, runId, threadId }),
  );
  hideHub();
  const outcome = await welcome.requestProject("api/open", repoPath);
  if (outcome !== true && outcome !== "conflict") {
    sessionStorage.removeItem(PENDING_PIPELINE_KEY);
  }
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
  // A pull request marked ready, or back to draft, elsewhere than in its thread.
  onItems: (hub) => runs.followPullRequests(hub),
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

    hideHub({ persist: false });
    void welcome.requestProject("api/open", path);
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
  onNotice: showToast,
  onError: showError,
});

// The dock under Code and Map.
const dock = codeDock({
  view: () => ({
    send: Boolean(state.send),
    preview: Boolean(state.send?.preview),
    map: isMapAlone(),
    mapOpen: mapMode.open && !layout.isNarrow(),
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
  nextButton: () => hub.nextButton(),
  nextKey: () => hub.nextKey(),
});

// Find or do anything (Cmd-K): the Hub's work and actions, the views, and the open project's
// files, which show once something is typed.
const finder = palette({
  dialogEl: $("palette"),
  onError: showError,
  entries() {
    const go = [
      { id: "timeline", icon: "activity", label: "Timeline", key: "⌘1", run: goToTimeline },
      { id: "code", icon: "code", label: "Code", key: "⌘2", run: () => goToCode() },
      { id: "map", icon: "layers", label: "Map", key: "⌘3", run: () => goToMap() },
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
        run() {
          hideViews({ persist: false });
          welcome.show();
        },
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
          hideViews();
          welcome.hide();
          showCode();
          await code.openFile(path);
        },
        async atLine(line) {
          hideViews();
          welcome.hide();
          await openAtLine(path, line);
        },
      })),
    ];
  },
});

// The rail's Work Tree (inbox.js), made once the Work view it reads from is.
let inbox = null;

// The note each finding was saved as in this window, by the finding's place and text.
const findingNotes = new Map();

// Saves `finding` as a note: on its line as the file reads now, else on its file, and on the
// whole repository when it names no file. One saved before is used again while it still asks for
// the same on code that is there: a fix run that failed to start is asked for once more with the
// same findings.
async function saveNoteForFinding(finding) {
  const fix = finding.fix ? `\n\nSuggested fix: ${finding.fix}` : "";
  const body = `${finding.text}${fix}`;
  let snippet = null;
  if (finding.path && finding.line && finding.line >= 1) {
    try {
      const res = await fetch(`api/file?path=${encodeURIComponent(finding.path)}`);
      if (res.ok) {
        const tokens = (await res.json()).lines?.[finding.line - 1];
        if (tokens !== undefined) snippet = lineText(tokens);
      }
    } catch {
      // A note on the file below.
    }
  }

  const { onLine, onFile } = findingDrafts(finding, body);
  let draft;
  if (snippet !== null) {
    const lines = { start: finding.line, end: finding.line };
    draft = { ...onLine, lines, snippet };
  } else if (finding.path) {
    draft = onFile;
  } else {
    draft = { path: "", target: "folder", body };
  }

  // The file may have changed since, and moved the note with its lines, or have lost the finding's
  // line: known by its id then, on a line or on the file.
  const key = JSON.stringify([finding.path ?? null, finding.line ?? null, body]);
  const known = state.notes.filter((note) => note.id === findingNotes.get(key));
  const forms = finding.path ? [onLine, onFile] : [draft];
  const saved =
    known.find((note) => forms.some((form) => asksStill(note, form))) ??
    openNoteLike(state.notes, draft);
  if (saved) return { err: null, id: saved.id, place: fullPlace(saved), had: true };

  const before = new Set(state.notes.map((note) => note.id));
  try {
    const save = await noteChange(() =>
      fetch("api/notes", { method: "POST", body: JSON.stringify(draft) }),
    );
    if (!save.ok) return { err: save.text || "The note was not saved.", id: null };
    if (save.taken) redrawNotes();
  } catch (error) {
    return { err: `The note may not have been saved: ${error?.message ?? error}`, id: null };
  }

  const made = state.notes.findLast((note) => !before.has(note.id));
  if (made) findingNotes.set(key, made.id);

  return { err: null, id: made?.id ?? null, place: fullPlace({ target: "lines", ...draft }) };
}

async function createNoteFromFinding(finding) {
  const { err, place, had } = await saveNoteForFinding(finding);
  if (!err) showToast(had ? `Already a note on ${place}` : `Created note on ${place}`);
  return err;
}

async function fixFindingsWithNewRun(findings) {
  if (!findings?.length) return "No findings selected.";
  if (!state.projectOpen) return "Open the project to send findings for a fix.";
  if (runs.full()) return "All run slots are busy right now. Wait for a run to finish.";

  const createdIds = [];
  for (const finding of findings) {
    const { err, id } = await saveNoteForFinding(finding);
    if (err) return err;
    if (id && !createdIds.includes(id)) createdIds.push(id);
  }

  if (createdIds.length === 0) return "Could not create notes for the selected findings.";

  try {
    await runs.post("api/run", { notes: createdIds });
  } catch (error) {
    return String(error?.message ?? error);
  }

  showToast(
    createdIds.length === 1
      ? "Started fix run for 1 finding."
      : `Started fix run for ${createdIds.length} findings.`,
  );

  return null;
}

const runsMain = runsView({
  state,
  runs,
  tray,
  pipelineGate,
  noteOf: (id) => state.notes.find((note) => note.id === id) ?? null,
  openNoteInCode: (note) => {
    hideViews();
    showNoteInCode(note);
  },
  openFile: (path, line = null) => {
    hideViews();
    return openAtLine(path, line);
  },
  openMemory: (id) => memoryDetail.open(id),
  reviewers: reviewerNames,
  reviewerChoices,
  showChanges: (from, to) => {
    hideViews();
    showChangesAt(from, to, null);
  },
  changeMapState: () => map.changeMapState(),
  showChangeMap: (from, to) => {
    hideViews();
    showMap();
    map.showChangeMap(from, to);
  },
  editNote,
  resolveNote: (note) => changeNote("resolve", note),
  reopenNote: (note) => changeNote("reopen", note),
  deleteNote,
  workDeletedWith: workGoingWith,
  rememberNote,
  makeNoteFromAsk: makeNote,
  createNoteFromFinding,
  fixFindingsWithNewRun,
  sendNoteAlone: (note, { review }) => {
    if (review || !state.settings?.agent?.name) hideViews();
    return tray.sendAlone(note, { review });
  },
  openSendInWorkspace: () => {
    hideViews();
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
pipelineGate.onChange((_list, { removed = [] } = {}) => {
  if (removed.length > 0) {
    runs.markListStale();
    void runs.sync();
  }
  // Its cards name the stages.
  runs.drawTab();
  drawViews();
});

function syncModeNav(mode) {
  const isHub = mode === "hub";
  document.body.classList.toggle("mode-hub", isHub);
  document.body.classList.toggle("mode-reader", !isHub);
}

function saveMode(mode) {
  writeStorage(MODE_STORAGE_KEY, mode);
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
  const map = mapMode.open && (!layout.isNarrow() || mapMode.shows === "map");
  $("toggle-map").setAttribute("aria-pressed", String(there && map));
}

// Whether the map has the window to itself.
function isMapAlone() {
  return mapMode.open && !inFocus() && layout.isNarrow() && mapMode.shows === "map";
}

function showHub({ persist = true } = {}) {
  leaveFocus();
  welcome.hide();
  hub.show();
  syncModeNav("hub");
  pressRail("hub");
  if (persist) saveMode("hub");
}

function hideHub({ persist = true } = {}) {
  hub.hide();
  $("toggle-hub").setAttribute("aria-pressed", "false");
  pressWorkspace({ persist });
}

// The changes cover the code, and with it a note being written on it: an empty one is closed,
// and one with text holds them back. Returns whether it does.
function composerHolds(action) {
  if (!state.composer) return false;
  if (state.composer.text.trim()) return guardDraft(action, { views: false });

  void code.closeComposer({ save: false });

  return false;
}

// Hides the full-canvas Hub covering the Code workspace.
function hideViews({ persist = true } = {}) {
  hideHub({ persist });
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
    if (guardDraft("opening another project")) return;

    welcome.dropQuestion();
    const pending = openMap ? "map" : "code";
    sessionStorage.setItem(PENDING_VIEW_KEY, JSON.stringify({ repoPath, view: pending }));
    hideHub({ persist: false });
    const outcome = await welcome.requestProject("api/open", repoPath);
    if (outcome !== true && outcome !== "conflict") {
      sessionStorage.removeItem(PENDING_VIEW_KEY);
    }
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

// The reply to `api/notes`: { ok, body }, the body the notes or the reason they failed.
// Every read of the notes is numbered as it is asked for, and a change's reply as it arrives
// (`noteChange`); one older than a reply already shown is dropped: a run's updates read the
// notes again and again, and an older file must not be painted over a newer one.
let notesAsked = 0;
let notesShown = 0;

async function fetchNotes() {
  const number = ++notesAsked;
  const response = await fetch("api/notes");
  const body = response.ok ? (await response.json()).notes : await response.text();

  return { ok: response.ok, body, number };
}

// Takes a reply of `fetchNotes`. A failure (an unreadable review file) is kept in
// `state.notesError`, which the tray shows until a read succeeds; `state.notes` stays.
function applyNotes(reply) {
  if (reply.number < notesShown) return false;

  notesShown = reply.number;
  if (reply.ok) state.notes = reply.body;
  state.notesError = reply.ok ? null : reply.body;

  return reply.ok;
}

async function loadNotes() {
  if (applyNotes(await fetchNotes())) redrawNotes();
  else tray.render();
}

// Sends a change whose reply holds every note (`send` makes the request), and draws them.
// Numbered as its reply arrives, not as it is sent: a read asked meanwhile may be answered
// first, by another of the page's workers, from before the change was written, and numbered
// later it would drop the change's own reply, the note shown as it was. A read answered after
// this reply that held something newer is dropped instead; the next read shows it. Resolves
// to `{ ok: true, taken }`, `taken` whether its notes were drawn, or to `{ ok: false, text }`
// with the refusal.
async function noteChange(send) {
  const response = await send();
  if (!response.ok) return { ok: false, text: await response.text() };

  const { notes } = await response.json();
  const number = ++notesAsked;

  return { ok: true, taken: applyNotes({ ok: true, body: notes, number }) };
}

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

// Rebuilds the lookups derived from `state.notes`. Lost notes are counted but not drawn on the
// code: their lines no longer hold their text.
function indexNotes() {
  state.noteCountByPath = new Map();
  for (const note of state.notes) {
    state.noteCountByPath.set(note.path, (state.noteCountByPath.get(note.path) ?? 0) + 1);
  }

  state.noteMarkByLine = noteMarks(state.notes, state.file?.path, code.lineCount());
  state.noteByLine = new Map();
  for (const [line, mark] of state.noteMarkByLine) {
    state.noteByLine.set(line, mark.note);
  }
}

// Rebuilds `markByLine` for the open file from the map's analysis, with the step numbers of
// the flow the map shows.
function indexMarks() {
  const lineCount = code.lineCount();
  const openDiagramId = map.openDiagramId();
  state.markByLine = fileMarks(map.analysis(), state.file?.path, lineCount, { openDiagramId });
}

// Stores a note on the whole file or folder at `path` (`target` "file" or "folder") and draws
// the notes the reply holds. Resolves to null when stored, or the reason it was refused.
async function addPathNote(path, target, body) {
  const outcome = await noteChange(() =>
    fetch("api/notes", { method: "POST", body: JSON.stringify({ path, target, body }) }),
  );
  if (!outcome.ok) return outcome.text;
  if (outcome.taken) redrawNotes();

  return null;
}

// Asks `body` about the whole file or folder at `path` (`target` "file" or "folder") of the
// default agent (src/run.rs, `Runner::ask`), and draws the notes the reply holds, the ask
// among them. Resolves to null when asked, or the reason it was refused: nothing is saved then.
async function askAboutPath(path, target, body) {
  const outcome = await noteChange(() =>
    fetch("api/run/ask", {
      method: "POST",
      body: JSON.stringify({ note: { path, target, body } }),
    }),
  );
  if (!outcome.ok) return outcome.text;
  if (outcome.taken) redrawNotes();
  await runs.sync();

  return null;
}

// Makes a change note of the ask `ask`, on what it asks about, with its text, from its
// answer's dialog: the ask stays as it is (docs/review-assist.md, "Ask without changing").
// Lines no longer in the file make a note on the whole file. Resolves to null when made, or the
// reason it was refused.
async function makeNote(ask) {
  const onLines = ask.target === "lines" && ask.anchor === "found";
  const note = onLines
    ? { path: ask.path, lines: ask.lines, snippet: ask.snippet, body: ask.body }
    : { path: ask.path, target: ask.target === "folder" ? "folder" : "file", body: ask.body };
  const outcome = await noteChange(() =>
    fetch("api/notes", { method: "POST", body: JSON.stringify(note) }),
  );
  if (!outcome.ok) return outcome.text;
  if (outcome.taken) redrawNotes();

  return null;
}

// The work that goes with `note` when it is deleted (run.js, `workDeletedWith`), by the threads
// read so far: asking for each here would read one per card drawn.
function workGoingWith(note) {
  const run = sentIn(note);

  return workDeletedWith(note, state.notes, {
    thread: runs.knownThreads()[run],
    sent: runs.knownViews().find((view) => view.id === run)?.notes,
    live: runs.threadLive(run),
  });
}

// Deletes the note, and with it every run none of whose notes is left (src/run.rs,
// `delete_runs_without_notes`): the runs read before are dropped and the latest is fetched again.
async function deleteNote(note, withWork) {
  const work = withWork ? "&work=1" : "";
  const outcome = await noteChange(() =>
    fetch(`api/notes?id=${encodeURIComponent(note.id)}${work}`, { method: "DELETE" }),
  );
  if (!outcome.ok) {
    // A run log that could not be removed: the note may be gone all the same.
    showError(outcome.text);
    await loadNotes();
  } else if (outcome.taken) {
    redrawNotes();
  }
  await runs.reload();
}

// Saves a note's new text, and draws the notes the reply holds. Resolves to whether it was
// saved; a refusal is shown, and the editor stays open with the text.
async function editNote(note, body) {
  const outcome = await noteChange(() =>
    fetch(`api/notes?id=${encodeURIComponent(note.id)}`, {
      method: "PATCH",
      body: JSON.stringify({ body }),
    }),
  );
  if (!outcome.ok) {
    showError(outcome.text);

    return false;
  }

  if (outcome.taken) redrawNotes();

  return true;
}

// Resolves or reopens a note (`action` is the route's last part, src/site.rs), and draws
// the notes the reply holds.
async function changeNote(action, note) {
  const outcome = await noteChange(() =>
    fetch(`api/notes/${action}?id=${encodeURIComponent(note.id)}`, { method: "POST" }),
  );
  if (!outcome.ok) {
    showError(outcome.text);
    await loadNotes();

    return;
  }

  if (outcome.taken) redrawNotes();
  // Resolving an ask ended its thread (src/run.rs, `Runner::end_ask`): the thread the run
  // dialog holds is read again, or it would offer Discard on a thread already ended.
  if (action === "resolve" && isAsk(note)) {
    runs.forget();
    await runs.sync();
  }
}

// ---- Send and run -------------------------------------------------------------------------

// Clears the way for the send step (notes-tray.js, `openSend`). Returns false when it cannot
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
  state,
  openFile: (path) => openAtLine(path),
  beforeOpen: () => {
    hideViews();
    welcome.hide();
    showCode();
  },
});

toastOverDialogs();
hints({ root: document.body, hintEl: $("hover-hint") });

// ---- Input --------------------------------------------------------------------------------

window.addEventListener("keydown", (event) => {
  // A key that picks or cancels an input method's candidate (Japanese, Chinese) is the input
  // method's: as a command, Escape would throw away the draft it was typed in.
  if (isComposing(event)) return;
  // Cmd-Q, Cmd-W, Cmd-O, Cmd-Shift-O, Cmd-P, Cmd-B, Cmd-Shift-M, Cmd-Shift-U, Cmd-, and Cmd-\
  // belong to the menu bar (src/menu.rs), which calls `window.postil.menu`. The page leaves them
  // alone, so each shortcut is defined once. A dialog and the welcome screen cover the panes: their
  // keys must not act on what cannot be seen. Each dialog handles its own keys (Escape closes it).
  if (document.querySelector("dialog[open]")) return;

  if (event.metaKey && event.key === "1") {
    event.preventDefault();
    goToTimeline();

    return;
  }

  if (event.metaKey && event.key === "2") {
    event.preventDefault();
    goToCode();

    return;
  }

  if (event.metaKey && event.key === "3") {
    event.preventDefault();
    goToMap();

    return;
  }

  if (event.metaKey && !event.shiftKey && event.key?.toLowerCase() === "k") {
    event.preventDefault();
    finder.open();

    return;
  }

  if (event.metaKey && event.shiftKey && event.key.toLowerCase() === "f" && state.projectOpen) {
    event.preventDefault();
    hideViews();
    welcome.hide();
    showFiles();
    files.openSearch();

    return;
  }

  if (event.metaKey && !event.shiftKey && event.key?.toLowerCase() === "e" && state.projectOpen) {
    event.preventDefault();
    mru.open();

    return;
  }

  if (welcome.isShown()) {
    if (event.key === "Escape" && state.projectOpen) welcome.hide();
    else welcome.key(event);

    return;
  }

  if (event.metaKey && event.altKey && event.code === "KeyB") {
    event.preventDefault();
    if (inWorkspace() && state.projectOpen) {
      leaveFocus();
      setTrayOpen(!trayOpen);
    }

    return;
  }

  if (hub.isShown()) {
    const typing = event.target.matches("input, textarea, select, [contenteditable]");
    if (typing) {
      // Out of the box first; what is typed in it stays.
      if (event.key === "Escape") event.target.blur();

      return;
    }

    if (runsMain.isEmbedded() && runs.keydown(event)) return;

    if (event.key === "Escape" && (plan.closeDrawer() || runsMain.closeDrawer() || hub.back())) {
      event.preventDefault();
    } else if (
      event.key === " " &&
      (!event.target.closest(PRESSED_BY_SPACE) || hub.leavesSpace(event.target))
    ) {
      event.preventDefault();
      hub.openNext();
    }

    return;
  }

  // Cmd-F finds in the open file (or open diff, or the map alone), and Cmd-G goes to a line.
  // A `keydown` a script made, not a key, has no `key`: it is no command, and must not throw.
  const find = { f: "", g: ":" }[event.key?.toLowerCase()];
  const prompting = Boolean(state.send?.preview);
  if (event.metaKey && !event.shiftKey && find !== undefined && isMapAlone()) {
    event.preventDefault();
    if (find === "") map.openFind();

    return;
  }

  if (event.metaKey && !event.shiftKey && find === "" && changes.isOpen() && !prompting) {
    event.preventDefault();
    changes.openFind();

    return;
  }

  if (
    event.metaKey &&
    !event.shiftKey &&
    find !== undefined &&
    state.file &&
    !changes.isOpen() &&
    !prompting
  ) {
    event.preventDefault();
    code.openFind(find);

    return;
  }

  if (event.key === "Enter" && event.metaKey && event.shiftKey) {
    event.preventDefault();
    if (state.send) tray.sendNotes();
    else if (state.projectOpen) {
      setTrayOpen(true, { animate: false });
      tray.openSend();
    }

    return;
  }

  // A dropdown too: its letters jump to an option.
  const typing = event.target.matches("input, textarea, select, [contenteditable]");
  // Cmd-[ and Cmd-] go back and forward through the places jumped from and to (code-view.js).
  // Claimed even when they do nothing, so WebKit never takes them for page history.
  if (event.metaKey && (event.key === "[" || event.key === "]")) {
    event.preventDefault();
    if (!typing && !prompting && !changes.isOpen() && !isMapAlone())
      code.stepHistory(event.key === "[" ? -1 : 1);

    return;
  }

  // `a`, Shift-`a` and `r` answer a permission request only while the Run tab is visible.
  const runShown = state.tab === "run" && !inFocus() && trayOpen && !isMapAlone();
  if (runShown && !typing && !state.composer && runs.keydown(event)) return;

  if (event.key === "Escape") {
    if (code.closeFind() || changes.closeFind()) {
      event.preventDefault();

      return;
    }

    // A jump still waiting for the index is not wanted any more.
    code.cancelJump();

    // Behind the map alone, a note being written or a diff is not closed unseen: it comes back.
    if (isMapAlone() && !typing && !map.showsChangeMap() && (state.composer || changes.isOpen())) {
      event.preventDefault();
      showCode();
      if (state.composer) state.composer.node.querySelector("textarea").focus();
      else codeEl.focus();

      return;
    }

    // In another text box (the map's search) Escape is that box's: a note being written is
    // not thrown away by it. An empty composer may close from anywhere.
    const composerHeld =
      Boolean(state.composer) &&
      (!typing || state.composer.node.contains(event.target) || !state.composer.text.trim());
    const action = escapeAction({
      focusMode: inFocus(),
      composer: composerHeld,
      send: Boolean(state.send),
      changes: changes.isOpen(),
      changeMap: map.showsChangeMap(),
      selection: Boolean(state.selection),
      // Only a run on screen: one that goes on behind the notes is not stopped unseen.
      live: runShown && runs.live(),
      // A box of the changes view's own (its inline composer) is the view's: Escape there
      // closes it, as anywhere in it.
      typing: typing && !event.target.closest("#changes-view"),
    });
    if (action === "leave-focus") leaveFocus();
    else if (action === "close-composer") code.closeComposer({ save: false });
    else if (action === "close-send") tray.closeSend();
    else if (action === "close-changes") changes.close();
    else if (action === "leave-change-map") map.leaveChangeMap();
    else if (action === "clear-selection") code.clearSelection();
    // Stop asks once more: Escape held down presses it once, never twice (issue #364).
    else if (action === "stop" && !event.repeat) runs.stop();
  } else if (prompting || isMapAlone()) {
    // The prompt, or the map, covers the code: no key acts on what is behind it.
  } else if (
    event.key === "c" &&
    event.metaKey &&
    !typing &&
    state.file &&
    state.selection &&
    !changes.isOpen()
  ) {
    // With the changes view over the code, Cmd-C copies what is selected in the view, as
    // the page would.
    if (code.copyLines()) event.preventDefault();
  } else if (
    (event.key === "c" || event.key === "q") &&
    !typing &&
    !event.metaKey &&
    !event.ctrlKey
  ) {
    const intent = event.key === "q" ? "ask" : "note";
    // On a row of the file list, which the changes view leaves in sight, a note on (or a
    // question about) that whole file or folder; else on the selected lines, unless the
    // changes view covers them.
    const row = files.focusedRow();
    if (row) {
      event.preventDefault();
      pathNote.open(row.path, row.target, intent === "ask" ? { intent } : undefined);
    } else if (!changes.isOpen()) {
      event.preventDefault();
      if (code.isRendered() && state.file) {
        pathNote.open(state.file.path, "file", intent === "ask" ? { intent } : undefined);
      } else if (intent === "ask") {
        code.askOnSelection();
      } else {
        code.openComposer();
      }
    }
  }
});

// ---- Hold-to-talk voice commands (docs/review-assist.md, "Voice commands") ----------------
//
// Right Option (`AltRight`), confirmed by the owner on 2026-11-27: starts after held 200 ms
// with no other key, so typing an accented character with Option is never mistaken for a
// command. Inside a text box it dictates there (10.2); anywhere else what is said is matched
// against the fixed grammar in `ui/voice.js`.

const HOLD_TO_TALK_CODE = "AltRight";
const HOLD_DELAY_MS = 200;

let holdTimer = null;
let holdMode = null; // "box" | "command" | null
let voiceUnsub = null;
let voiceSessionId = 0;
let voiceTranscript = "";
let voiceHandled = false;

function currentVoiceContext() {
  const projectOpen = state.projectOpen && !welcome.isShown() && inWorkspace();
  const dialogOpen = Boolean(document.querySelector("dialog[open]"));
  const latestRun = projectOpen ? runs.run() : null;
  const canSend = projectOpen && state.notes.some((note) => isOpen(note) && !isAsk(note));
  const changesOpen = projectOpen && changes.isOpen();
  const hasTarget = projectOpen
    ? changesOpen
      ? Boolean(changes.currentTarget())
      : Boolean(state.selection && !state.composer)
    : false;

  return {
    projectOpen,
    dialogOpen,
    changesOpen,
    hasChanges: hasBeforeSnapshot(latestRun),
    hasTarget,
    composerOpen: projectOpen && Boolean(state.composer),
    noteDialogOpen: noteDetail.canResolve(),
    sendOpen: projectOpen && Boolean(state.send),
    canSend,
    liveRun: projectOpen && runs.live(),
  };
}

async function runVoiceCommand(transcript) {
  const trimmed = transcript.trim();
  if (!trimmed) return;

  const cmd = voiceCommand(trimmed, currentVoiceContext());
  if (!cmd) {
    showToast(`Not a command: "${trimmed}"`);

    return;
  }

  if (cmd.type === "noop") {
    showToast(cmd.reason);

    return;
  }

  showToast(cmd.label);
  switch (cmd.type) {
    case "next":
      if (!changes.step(1)) showToast("Already at the last step.");
      break;
    case "previous":
      if (!changes.step(-1)) showToast("Already at the first step.");
      break;
    case "note":
    case "ask": {
      const intent = cmd.type === "ask" ? "ask" : "change";
      if (changes.isOpen()) {
        const target = changes.currentTarget();
        if (!target) {
          showToast("Nothing selected.");

          return;
        }

        if (!changes.close()) return;
        if (state.file?.path !== target.path && !(await code.openFile(target.path))) return;

        const line = Math.max(0, target.line - 1);
        code.openComposer({ start: line, end: line }, { intent, text: cmd.text });
      } else {
        code.openComposer(undefined, { intent, text: cmd.text });
      }
      break;
    }
    case "save":
      code.closeComposer({ save: true });
      break;
    case "open": {
      const matches = rankFiles(cmd.query, state.repo.files, 20);
      if (matches.length === 0) {
        showToast(`No file matching "${cmd.query}".`);
      } else if (matches.length === 1) {
        showCode();
        await code.openFile(matches[0].path);
      } else {
        leaveFocus();
        showFiles();
        files.findFiles(cmd.query);
      }
      break;
    }
    case "goto":
      if (!changes.close()) break;

      tray.closeSend();
      showCode();
      await code.jumpToName(cmd.name);
      break;
    case "show-map":
      showMap();
      break;
    case "show-code":
      if (!changes.close()) break;

      tray.closeSend();
      showCode();
      break;
    case "show-changes": {
      const run = runs.run();
      if (run) showChangesAt(run.id, run.id, null);
      break;
    }
    case "resolve":
      if (!noteDetail.resolveOpen()) showToast("Nothing to resolve.");
      break;
    case "send":
      if (cmd.confirm) tray.sendNotes();
      else tray.openSend();
      break;
    case "stop": {
      // Its button asks once more, in the Run tab, which may not be on screen.
      const asked = runs.stop();
      if (asked) showToast(`Say stop again to stop ${asked}.`);
      break;
    }
    default:
      break;
  }
}

function finishVoiceCommandSession({ execute = true } = {}) {
  if (voiceUnsub) {
    voiceUnsub();
    voiceUnsub = null;
  }

  if (holdMode === "command") holdMode = null;
  if (execute && !voiceHandled && voiceTranscript.trim()) {
    voiceHandled = true;
    void runVoiceCommand(voiceTranscript);
  }

  voiceTranscript = "";
}

function startVoiceCommandSession() {
  const bridge = window.postil?.dictation;
  if (!bridge) return;

  if (voiceUnsub) {
    // Cleanly cancel any previous stopping session before starting a new one so listeners never
    // leak.
    voiceUnsub();
    voiceUnsub = null;
    bridge.cancel();
  }

  voiceSessionId += 1;
  const session = voiceSessionId;
  voiceTranscript = "";
  voiceHandled = false;
  voiceUnsub = bridge.subscribe((event) => {
    if (session !== voiceSessionId) return;
    if (event.type === "transcript") {
      voiceTranscript = event.text ?? "";
      if (event.isFinal && !voiceHandled) {
        voiceHandled = true;
        const final = voiceTranscript;
        finishVoiceCommandSession();
        void runVoiceCommand(final);
      }
    } else if (event.type === "state") {
      if (event.state === "listening") {
        showToast("Listening…");
      } else if (event.state === "denied" || event.state === "restricted") {
        if (event.message) showError(event.message);
        finishVoiceCommandSession({ execute: false });
      } else if (event.state === "idle") {
        finishVoiceCommandSession();
      }
    } else if (event.type === "error") {
      if (event.message) showError(event.message);
      finishVoiceCommandSession({ execute: false });
    }
  });
  const context = getDictationContext();
  bridge.start(context.length > 0 ? { context } : undefined);
}

function endHoldToTalk() {
  if (holdTimer !== null) {
    clearTimeout(holdTimer);
    holdTimer = null;
  }

  if (!holdMode) return;

  const mode = holdMode;
  holdMode = null;
  if (mode === "box") {
    stopActiveDictation();
  } else if (mode === "command") {
    window.postil?.dictation?.stop();
  }
}

window.addEventListener("keydown", (event) => {
  if (event.code === HOLD_TO_TALK_CODE) {
    if (event.repeat || holdTimer !== null || holdMode !== null) return;
    holdTimer = setTimeout(() => {
      holdTimer = null;
      const focused = document.activeElement;
      const inTextInput = Boolean(
        focused?.matches("textarea, input[type='text'], input:not([type]), [contenteditable]"),
      );
      if (inTextInput) {
        const inComposer = Boolean(state.composer?.node?.contains(focused));
        const options = inComposer
          ? {
              onFinal: (text) => {
                if (normalizeVoice(text) !== "save") return false;

                showToast("Save");
                code.closeComposer({ save: true });

                return true;
              },
            }
          : undefined;
        if (startDictationFor(focused, options)) {
          holdMode = "box";
        }

        return;
      }

      if (!isBoxDictating()) {
        holdMode = "command";
        startVoiceCommandSession();
      }
    }, HOLD_DELAY_MS);
    return;
  }
  // Any other key while waiting for the 200 ms hold cancels it (e.g. Option + letter for accents).
  if (holdTimer !== null) {
    clearTimeout(holdTimer);
    holdTimer = null;
  }
});

window.addEventListener("keyup", (event) => {
  if (event.code === HOLD_TO_TALK_CODE) endHoldToTalk();
});

window.addEventListener("blur", () => {
  endHoldToTalk();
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
  hideViews();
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
const dictationListeners = new Set();
window.postil = {
  openFolder: (path) => {
    menu.close();
    if (welcome.refuseWhileOpening()) return;

    hideViews();
    welcome.requestProject("api/open", path);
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
    } else if (command === "switch-project") {
      hideViews({ persist: false });
      welcome.show();
    } else if (command === "go-to-file") goToFile();
    else if (command === "settings") {
      wizard.close();
      settings.open();
    } else if (command === "setup-wizard") {
      settings.close();
      wizard.open();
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
  dictation: {
    start(options) {
      const payload = options ? JSON.stringify(options) : "";
      window.ipc?.postMessage(payload ? `dictation:start:${payload}` : "dictation:start");
    },
    stop() {
      window.ipc?.postMessage("dictation:stop");
    },
    cancel() {
      window.ipc?.postMessage("dictation:cancel");
    },
    subscribe(listener) {
      dictationListeners.add(listener);
      return () => dictationListeners.delete(listener);
    },
    emit(event) {
      for (const listener of Array.from(dictationListeners)) {
        try {
          listener(event);
        } catch (error) {
          console.error(error);
        }
      }
    },
  },
};

// Focus mode (docs/design.md, "Look and feel"): Cmd-\ hides the file list and the tray, and
// the code column centers at a readable width. A pill in the corner keeps the open notes'
// count and Send, which leaves focus mode for the send step. Nothing to focus on the welcome
// screen.
// The pill shows only in focus mode, by CSS: no code path can leave it behind. Every way out
// goes through `leaveFocus`.
function toggleFocus() {
  if (welcome.isShown() || !inWorkspace() || !state.projectOpen) return;

  if (inFocus()) {
    leaveFocus();

    return;
  }

  // The send step's ticks live in the tray, which focus mode hides: it closes first.
  tray.closeSend();
  movePanes(() => document.body.classList.add("focus-mode"));
  drawMapMode();

  // A control in a hidden pane would keep the keys.
  codeEl.focus();
}

function leaveFocus() {
  if (!inFocus()) return;
  movePanes(() => document.body.classList.remove("focus-mode"));
  drawMapMode();
}

// Eases the side panes while `change` opens or closes them, and only then (app.css,
// `panes-moving`): a divider dragged by hand follows the pointer at once. The class goes 20 ms
// after the 160 ms easing, which starts at the next style update: a busier main thread only
// makes the panes snap to where they were going. The code pane redraws through its
// ResizeObserver as its width changes.
let panesSettle = null;
function movePanes(change) {
  document.body.classList.add("panes-moving");
  change();
  clearTimeout(panesSettle);
  panesSettle = setTimeout(() => document.body.classList.remove("panes-moving"), 180);
}

function inFocus() {
  return document.body.classList.contains("focus-mode");
}

// ---- Files drawer -------------------------------------------------------------------------

function setTrayOpen(open, { animate = true, persist = true } = {}) {
  const prev = trayOpen;
  trayOpen = open;
  if (!open) tray.closeSend();
  const apply = () => {
    document.body.classList.toggle("tray-collapsed", !open);
    const btn = $("toggle-tray");
    if (btn) {
      btn.setAttribute("aria-pressed", String(open));
      btn.setAttribute("aria-label", open ? "Hide review sidebar" : "Show review sidebar");
    }

    layout.setTrayOpen(open);
    tray.render();
  };
  if (animate && prev !== open) movePanes(apply);
  else apply();

  if (persist) writeStorage(READER_TRAY_STORAGE_KEY, String(open));
  if (!open && $("tray").contains(document.activeElement)) codeEl.focus();
}

$("toggle-tray")?.addEventListener("click", () => {
  if (!state.projectOpen || !inWorkspace()) return;
  leaveFocus();
  setTrayOpen(!trayOpen);
});

function setFilesOpen(open, { animate = true } = {}) {
  if (filesOpen === open) return;

  filesOpen = open;

  // The rail keeps its width: it shows the inbox in place of the file list.
  const apply = () => document.body.classList.toggle("files-collapsed", !open);
  if (animate) movePanes(apply);
  else apply();

  if (!open && $("sidebar").contains(document.activeElement)) codeEl.focus();
}

function showFiles() {
  leaveFocus();
  // The files are beside the code, not beside the map alone.
  if (isMapAlone()) showCode();
  setFilesOpen(true, { animate: false });
}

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

function toggleFiles() {
  if (backToWorkspace(false)) return;

  const hidden = inFocus();
  leaveFocus();

  // From the map alone, Code is where the code is.
  if (isMapAlone()) {
    showCode();
    codeEl.focus();

    return;
  }

  if (hidden) setFilesOpen(true);
  else setFilesOpen(!filesOpen);
}

$("toggle-files").addEventListener("click", toggleFiles);

// ---- The map ------------------------------------------------------------------------------

// Cmd-Shift-M: opens the map, or closes it; in a window too narrow for the map beside the code,
// switches between the two, and the sidebar's Map button closes it. Focus mode hides the map,
// so it gives way, and an open map shows again rather than closing unseen.
function toggleMap() {
  if (backToWorkspace(true)) return;

  const hidden = inFocus();
  // Out of focus mode onto the map, which is what was asked for, in a narrow window too.
  if (hidden) mapMode.shows = "map";
  leaveFocus();
  if (!mapMode.open) setMapOpen(true);
  else if (hidden) map.focus();
  else if (layout.isNarrow()) {
    mapMode.shows = mapMode.shows === "map" ? "code" : "map";
    drawMapMode();
    if (mapMode.shows === "map") map.focus();
    else codeEl.focus();
  } else setMapOpen(false);
}

function setMapOpen(open) {
  mapMode.open = open;
  mapMode.shows = "map";

  // The panes are fitted again for the map, and draw the mode through `drawMapMode`.
  layout.setMapOpen(open);
  if (open) map.focus();
}

$("toggle-map").addEventListener("click", () => {
  if (backToWorkspace(true)) return;
  leaveFocus();
  if (mapMode.open && layout.isNarrow() && mapMode.shows !== "map") showMap();
  else setMapOpen(!mapMode.open);
});

// Beside the code, with its own divider, or in a view of its own.
function setMapBeside(beside) {
  mapMode.beside = beside;
  mapMode.shows = "map";
  writeStorage(MAP_BESIDE_KEY, String(beside));
  layout.setMapBeside(beside);
}

// Cmd-2: the Code workspace, over whatever covers it.
function goToCode() {
  if (state.projectOpen) {
    hideViews();
    welcome.hide();
    if (isMapAlone()) showCode();
  } else {
    void openWorkspaceFromHub({ openMap: false });
  }
}

// Cmd-3: the map, over whatever covers it.
function goToMap() {
  if (state.projectOpen) {
    hideViews();
    welcome.hide();
    showMap();
    map.focus();
  } else {
    void openWorkspaceFromHub({ openMap: true });
  }
}

// Shows the map beside the code, or, in a narrow window, the one of them `mapMode.shows`.
// Focus mode shows the code alone, whatever the window: the map waits, open, for its end.
function drawMapMode(narrow = layout.isNarrow()) {
  // The notes to send go out of sight with the code.
  if (state.send && isMapAlone()) tray.closeSend();
  const open = mapMode.open && !inFocus();
  const shown = open && (!narrow || mapMode.shows === "map");
  $("map").hidden = !shown;
  $("code-pane").classList.toggle("map-full", open && narrow && mapMode.shows === "map");
  document.body.classList.toggle("map-alone", isMapAlone());
  pressViews();
  map.setShown(shown);
  syncCodeToMap();
  tray.render();
  dock.draw();
}

// Shows the map: out of focus mode, opened, and in a narrow window in place of the code.
function showMap() {
  leaveFocus();
  if (!mapMode.open) setMapOpen(true);
  else if (layout.isNarrow() && mapMode.shows !== "map") {
    mapMode.shows = "map";
    drawMapMode();
  }
}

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

// A narrow window showing the map alone gives the pane to the code, where a node's code shows.
function showCode() {
  if (!mapMode.open || !layout.isNarrow() || mapMode.shows === "code") return;
  mapMode.shows = "code";
  drawMapMode();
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

// Focuses the file filter, as Cmd-P does. Nothing to find on the welcome screen.
function goToFile() {
  if (welcome.isShown() || !state.projectOpen) return;
  if (hub.isShown()) hideHub();
  // The filter is in the file list, which focus mode or a collapsed drawer hides.
  showFiles();
  files.openFilter();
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
  warnDotEl: $("usage-warn-dot"),
  openUsage: () => usage.open(),
});

// Lights the settings button while team memory is set up and cannot work.
function showMemoryState(memoryView = settings?.view?.()?.memory) {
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
$("open-usage").addEventListener("click", () => {
  usage.open();
});

async function start() {
  // The icons load beside the repository, not before it: the tree can draw without them.
  loadIcons();

  // Fetch settings, layout, and repo info in parallel to eliminate the startup waterfall.
  const [settingsView, , response] = await Promise.all([
    settings.load().catch(() => null),
    layout.load().catch(() => {}),
    fetch("api/repo"),
  ]);
  showMemoryState(settingsView?.memory);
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
  setTrayOpen(trayOpen, { animate: false, persist: false });
  showRepo(repo);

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

  // The view the Hub asked for, only in the repository it was asked for: a key left by an open
  // that never happened must not land in another project.
  const pendingViewRaw = sessionStorage.getItem(PENDING_VIEW_KEY);
  let pendingView = null;
  if (pendingViewRaw) {
    sessionStorage.removeItem(PENDING_VIEW_KEY);
    try {
      const pending = JSON.parse(pendingViewRaw);
      if (sameRepoPath(pending?.repoPath, repo.root)) pendingView = pending.view;
    } catch {
      // Not JSON: dropped, as the repository it was for is unknown.
    }
  }

  if (pendingView) {
    if (pendingView === "map") {
      syncModeNav("reader");
      setMapOpen(true);
    } else if (pendingView === "hub" || pendingView === "runs" || pendingView === "reviews") {
      showHub();
    } else {
      syncModeNav("reader");
    }
  } else if (
    !settingsView?.firstRun &&
    !settingsView?.settings?.reopenLastProject &&
    !navigator.webdriver &&
    !sessionStorage.getItem("postil.greeted")
  ) {
    sessionStorage.setItem("postil.greeted", "1");
    syncModeNav("reader");
    welcome.show();
  } else if (readStorage(MODE_STORAGE_KEY) === "hub") {
    showHub({ persist: false });
  } else {
    syncModeNav("reader");
  }

  const pendingPipelineRaw = sessionStorage.getItem(PENDING_PIPELINE_KEY);
  if (pendingPipelineRaw) {
    sessionStorage.removeItem(PENDING_PIPELINE_KEY);
    try {
      const pending = JSON.parse(pendingPipelineRaw);
      const target = pending?.pipelineId || pending?.threadId;
      if (sameRepoPath(pending?.repoPath, repo.root) && target) {
        await focusPipelineInCurrentRepo(
          pending.pipelineId,
          pending.runId ?? null,
          pending.threadId ?? null,
        );
        // The project was switched to show it: said, never silent (#364).
        showToast(switchedToShowSays(repo.name, target));
      } else if (target) {
        showToast("Opened a different repository than the pending Hub run.");
      }
    } catch (error) {
      showError(error.message ?? error);
    }
  }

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
}

// A promise nobody awaits, such as an event handler's async call, would otherwise fail
// without a word: its error is shown as any other failure is. One listener rather than a
// `.catch` at each call site, so a call added later is covered too (review item JS7).
addEventListener("unhandledrejection", (event) => {
  showError(event.reason?.message ?? event.reason);
});

start();
