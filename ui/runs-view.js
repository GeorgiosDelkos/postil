// The unified Work view (⌘3): a full-canvas inline workspace driven by the left rail's
// hierarchical Work Tree. Handles pipelines (Plan & Gate, Run/Audit, Review, PR Review &
// Submit), note/ask threads (Turns, Follow-ups, Peer Reviews + reviewer stages), individual
// stage/turn run logs inline, and Open Margin Notes without a second sidebar or forced modals.

import {
  filterPill,
  keepPick,
  permissionCard,
  reviewButton,
  reviewPicker,
  searchBox,
  summaryBox,
  tabBar,
} from "./dialog-parts.js";
import {
  actOnSecondClick,
  agentLogoIcon,
  el,
  isComposing,
  keepFocus,
  postilCheckbox,
  showToast,
  statusIcon,
  uiIcon,
  webUrl,
} from "./dom.js";
import { laneLabel } from "./hub.js";
import {
  fillInlineMarkdown,
  fillMarkdown,
  labeledMarkdown,
  markdownView,
} from "./markdown-view.js";
import { shortPlace } from "./note-place.js";
import { notesPanel } from "./notes-panel.js";
import { prReviewPanel } from "./pr-review-panel.js";
import { keptQuestion } from "./question-form.js";
import { collectPrPipelines } from "./reviews-overview.js";
import { MAX_LIVE } from "./run-store.js";
import {
  CHECK_MARKS,
  CHECK_WORDS,
  elapsed,
  evidence,
  foldRun,
  hasBeforeSnapshot,
  iconKind,
  isLive,
  openPermission,
  statusLine,
  statusWord,
  stepKey,
  toolMark,
  toolRow,
} from "./run.js";
import {
  checkTone,
  findingPlace,
  pipelineStatusLabel,
  prNumberOf,
  pullWorkText,
} from "./runs-overview.js";
import { reviewCandidates } from "./settings.js";
import {
  noteStatus,
  pipelineSummary,
  planProgress,
  replyShown,
  reportOf,
  reviewKey,
  reviewOf,
  reviewOutcome,
  runSummary,
  stageReason,
  threadKey,
  threadOf,
} from "./status.js";
import { ancestorsOf, buildWorkTree, findTreeNode, workBadgeState } from "./work-tree.js";

const STAGE_TO_STATUS_ICON = {
  completed: "resolved",
  running: "working",
  failed: "failed",
  skipped: "silent",
  pending: "pending",
};

const FILTERS = [
  { id: "all", label: "All" },
  { id: "live", label: "Live" },
  { id: "attention", label: "Needs you" },
  { id: "pipelines", label: "Pipelines" },
  { id: "reviews", label: "Reviews" },
  { id: "completed", label: "Completed" },
];

function formatFreedBytes(bytes) {
  if (!Number.isFinite(bytes) || bytes <= 0) return "";
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${bytes} B`;
}

function formatClearDoneToast(report) {
  const items = (report?.removedPipelines ?? 0) + (report?.removedThreads ?? 0);
  const runsRemoved = report?.removedRuns ?? 0;
  const freed = formatFreedBytes(report?.freedBytes ?? 0);
  const kept = report?.keptUnapplied ?? 0;
  const keptSuffix = kept > 0 ? ` · ${kept} with unapplied changes kept` : "";
  if (items === 0 && runsRemoved === 0) {
    return kept > 0
      ? `No safe done items to clear · ${kept} with unapplied changes kept.`
      : "No done items to clear.";
  }
  const what =
    items > 0
      ? `${items} done ${items === 1 ? "item" : "items"}`
      : `${runsRemoved} finished ${runsRemoved === 1 ? "log" : "logs"}`;
  return `Cleared ${what}${freed ? ` (${freed} freed)` : ""}${keptSuffix}.`;
}

export function runsView({
  viewEl,
  state,
  runs,
  tray,
  pipelineGate,
  noteOf,
  openNoteInCode,
  openFile,
  openMemory,
  reviewers,
  reviewerChoices,
  showChanges,
  changeMapState,
  showChangeMap,
  editNote,
  resolveNote,
  reopenNote,
  deleteNote,
  rememberNote,
  makeNoteFromAsk,
  createNoteFromFinding,
  fixFindingsWithNewRun,
  sendNoteAlone,
  openSendInWorkspace,
  onPrSubmitted,
  openHub,
  openWorkspace,
  repoRoot,
  onError,
  onListChange = () => {},
}) {
  const ui = {
    shown: false,
    filter: "all",
    query: "",
    // Canonical tree key (`pipeline:R10`, `pipeline:R10:pr-review`, `thread:R12:review`,
    // `open-notes`, `note:N1`, etc.) or null.
    selectedKey: null,
    // Parent breadcrumb key when viewing a single margin note (`note:<id>`).
    noteParentKey: "open-notes",
    shownKey: null,
    streamed: [],
    dom: null,
    detailDigest: null,
    detailTab: { scope: null, key: "conversation" },
    reviewPick: { root: null, open: false, picked: new Set() },
    clock: null,
    asking: null,
    followBox: null,
    followDrafts: new Map(),
    followSending: new Set(),
    forceAtByRun: new Map(),
    gateState: new Map(),
    gateBusy: false,
    prExtras: new Map(),
    findingSelection: new Map(),
    fixingFindings: new Set(),
    cleaning: false,
  };

  async function deleteWorkItem(id, label = id) {
    if (!id || ui.cleaning) return;
    ui.cleaning = true;
    try {
      const response = await fetch("api/work/delete", {
        method: "POST",
        body: JSON.stringify({ id }),
      });
      if (!response.ok) throw new Error(await response.text());
      const report = await response.json();
      if (
        ui.selectedKey &&
        (ui.selectedKey === `pipeline:${id}` ||
          ui.selectedKey.startsWith(`pipeline:${id}:`) ||
          ui.selectedKey === `thread:${id}` ||
          ui.selectedKey.startsWith(`thread:${id}:`))
      ) {
        ui.selectedKey = null;
      }
      ui.detailDigest = null;
      await Promise.all([runs.reload(), pipelineGate.sync()]);
      onListChange();
      const freed = formatFreedBytes(report?.freedBytes ?? 0);
      showToast(`Deleted ${label || id}${freed ? ` (${freed} freed)` : ""}.`);
    } catch (error) {
      onError(String(error?.message ?? error));
    } finally {
      ui.cleaning = false;
    }
  }

  async function clearDoneWork() {
    if (ui.cleaning) return;
    ui.cleaning = true;
    try {
      const response = await fetch("api/work/clear-done", {
        method: "POST",
        body: "{}",
      });
      if (!response.ok) throw new Error(await response.text());
      const report = await response.json();
      ui.detailDigest = null;
      await Promise.all([runs.reload(), pipelineGate.sync()]);
      onListChange();
      showToast(formatClearDoneToast(report));
    } catch (error) {
      onError(String(error?.message ?? error));
    } finally {
      ui.cleaning = false;
    }
  }

  function makeDeleteActionButton(id, label) {
    const btn = el("button", "button runs-delete-btn", "Delete");
    btn.type = "button";
    btn.dataset.deleteWorkId = id;
    btn.title = "Delete this finished work item and its logs from disk";
    const reset = () => {
      btn.classList.remove("danger");
      btn.textContent = "Delete";
    };
    actOnSecondClick(btn, {
      arm: () => {
        btn.classList.add("danger");
        btn.textContent = "Confirm Delete";
      },
      disarm: reset,
      act: () => {
        reset();
        void deleteWorkItem(id, label);
      },
    });
    return btn;
  }

  function redrawDetail() {
    ui.detailDigest = null;
    render();
  }

  const prReview = prReviewPanel({
    state,
    openFileAtLine: openFile,
    onPrSubmitted,
    onRedraw: redrawDetail,
  });

  const notesView = notesPanel({
    state,
    runs,
    tray,
    openNoteInCode,
    openFileAtLine: openFile,
    selectRunNode: (runId) => selectRun(runId),
    selectNote: (noteId) =>
      selectNote(noteId, ui.selectedKey === "open-notes" ? "open-notes" : ui.noteParentKey),
    showChanges,
    openMemory,
    editNote,
    resolveNote,
    reopenNote,
    deleteNote,
    rememberNote,
    makeNoteFromAsk,
    sendNoteAlone,
    openSendInWorkspace,
    onError,
    onRedraw: redrawDetail,
  });

  function ensureShell() {
    if (ui.dom) return;

    const shell = el("div", "runs-shell");
    const filterBar = el("div", "runs-filter-bar");
    filterBar.setAttribute("data-drag", "");
    const filterTabs = el("div", "runs-filter-tabs");
    filterTabs.setAttribute("role", "group");
    filterTabs.setAttribute("aria-label", "Filter work tree");
    const filterButtons = new Map();
    for (const item of FILTERS) {
      const btn = filterPill(item.label);
      btn.dataset.filter = item.id;
      btn.addEventListener("click", () => {
        ui.filter = item.id;
        syncFilterButtons();
        render();
      });
      filterButtons.set(item.id, btn);
      filterTabs.append(btn);
    }

    const searchInput = searchBox({
      placeholder: "Filter work, runs, reviews, pipelines…",
      label: "Filter work tree",
      onQuery: (query) => {
        ui.query = query;
        render();
      },
    });
    const clearDoneBtn = el("button", "button runs-clear-done-btn", "Clear Done");
    clearDoneBtn.type = "button";
    clearDoneBtn.hidden = true;
    clearDoneBtn.title = "Clear safe done work items and reclaim disk space";
    const resetClearDone = () => {
      clearDoneBtn.classList.remove("danger");
      clearDoneBtn.textContent = "Clear Done";
    };
    actOnSecondClick(clearDoneBtn, {
      arm: () => {
        clearDoneBtn.classList.add("danger");
        clearDoneBtn.textContent = "Confirm Clear";
      },
      disarm: resetClearDone,
      act: () => {
        resetClearDone();
        void clearDoneWork();
      },
    });
    const refreshBtn = el("button", "icon-button");
    refreshBtn.type = "button";
    refreshBtn.title = "Refresh work, runs, and pipelines";
    refreshBtn.setAttribute("aria-label", "Refresh work, runs, and pipelines");
    refreshBtn.append(uiIcon("refresh"));
    refreshBtn.addEventListener("click", () => {
      void Promise.all([runs.sync(), pipelineGate.sync()]);
    });
    filterBar.append(filterTabs, searchInput, clearDoneBtn, refreshBtn);

    const detailPane = el("section", "pane runs-detail-pane");
    const breadcrumbs = el("nav", "work-breadcrumbs");
    breadcrumbs.setAttribute("aria-label", "Breadcrumb");
    breadcrumbs.hidden = true;
    const detailHeader = el("header", "pane-header runs-detail-header");
    detailHeader.setAttribute("data-drag", "");
    const detailBody = el("div", "runs-detail-body");
    const detailFooter = el("footer", "runs-detail-footer");
    detailFooter.hidden = true;
    detailPane.append(filterBar, breadcrumbs, detailHeader, detailFooter, detailBody);

    shell.append(detailPane);
    viewEl.replaceChildren(shell);

    ui.dom = {
      shell,
      filterButtons,
      searchInput,
      clearDoneBtn,
      breadcrumbs,
      detailHeader,
      detailBody,
      detailFooter,
    };
    syncFilterButtons();
  }

  function syncFilterButtons() {
    if (!ui.dom) return;
    for (const [id, btn] of ui.dom.filterButtons) {
      btn.classList.toggle("active", ui.filter === id);
      btn.setAttribute("aria-pressed", String(ui.filter === id));
    }
  }

  let cachedInboxSnapshot = null;
  let cachedBadgeSnapshot = null;

  function gatherData({ everything = false, filter = "all", query = "" } = {}) {
    const pipelines = pipelineGate.pipelines();
    const liveRuns = runs.liveRuns();
    const knownViews = runs.knownViews();
    const runIndex = runs.index?.() ?? [];
    const notes = state.notes ?? [];
    const tree = buildWorkTree({
      pipelines,
      runIndex,
      knownViews,
      liveRuns,
      notes,
      failure: runs.failure,
      filter,
      query,
      everything,
    });
    return { pipelines, liveRuns, knownViews, runIndex, notes, tree };
  }

  // Ensures any run views needed to display the currently selected node are requested from
  // `runStore` on demand (never eagerly loading every historical log). Walks descendants from
  // the root node so pipeline follow-ups and `thread-run` intermediate turns are always loaded.
  function loadRunsForSelection(tree, key) {
    if (!key) return;
    const node = findTreeNode(tree, key);
    if (!node) return;
    const want = (id) => {
      if (!id) return;
      runs.want(id);
      runs.byId(id);
    };
    const walkRuns = (n) => {
      if (!n) return;
      if (n.meta?.runId) want(n.meta.runId);
      if (n.meta?.threadId) want(n.meta.threadId);
      for (const t of n.meta?.turns ?? []) want(t.id);
      for (const s of n.meta?.review?.stages ?? []) want(s.id);
      for (const c of n.children ?? []) walkRuns(c);
    };
    const trail = ancestorsOf(tree, key);
    const scopeRoot = trail[0] ?? node;
    walkRuns(scopeRoot);
    if (scopeRoot.kind === "pipeline") {
      const p =
        scopeRoot.meta.pipeline ??
        pipelineGate.pipelines().find((x) => x.id === scopeRoot.meta.pipelineId);
      if (p) {
        want(p.id);
        for (const st of p.stages ?? []) if (st.runId) want(st.runId);
      }
    }
  }

  function resolveSelectedKey(tree, notes) {
    if (ui.selectedKey?.startsWith("note:")) {
      const noteId = ui.selectedKey.slice(5);
      if (notes.some((n) => n.id === noteId)) return ui.selectedKey;
      if (tree.openNotes) return "open-notes";
    }
    if (ui.selectedKey && findTreeNode(tree, ui.selectedKey)) {
      return ui.selectedKey;
    }
    if (tree.needsYou.length > 0) return tree.needsYou[0].key;
    if (tree.working.length > 0) return tree.working[0].key;
    if (tree.done.length > 0) return tree.done[0].key;
    if (tree.openNotes) return tree.openNotes.key;
    return null;
  }

  function render({ notifyInbox = true } = {}) {
    cachedInboxSnapshot = null;
    cachedBadgeSnapshot = null;
    if (!ui.shown) return;
    ensureShell();
    const { pipelines, liveRuns, knownViews, notes, tree } = gatherData({
      everything: true,
      filter: ui.filter,
      query: ui.query,
    });
    forgetGoneExtras(pipelines, tree);
    prReview.forgetGonePrs(collectPrPipelines(pipelines));

    ui.selectedKey = resolveSelectedKey(tree, notes);
    loadRunsForSelection(tree, ui.selectedKey);

    cachedInboxSnapshot = { tree, selectedKey: ui.selectedKey, everything: true };
    cachedBadgeSnapshot = workBadgeState({ pipelines, liveRuns, notes });

    renderFilterCounts(tree.counts);
    if (notifyInbox) onListChange();

    const moved = ui.selectedKey !== ui.shownKey;
    ui.shownKey = ui.selectedKey;
    keepFocus(viewEl, () => renderDetailPane(tree, pipelines, liveRuns, knownViews, notes));
    if (moved) ui.dom.detailBody.scrollTop = 0;
    syncClock(liveRuns.length > 0);
  }

  function syncClock(hasLive) {
    if (!hasLive || !ui.shown) {
      clearInterval(ui.clock);
      ui.clock = null;
      return;
    }
    if (!ui.clock) {
      ui.clock = setInterval(() => {
        if (!ui.shown || document.hidden) return;
        const timeEl = ui.dom?.detailHeader?.querySelector(".runs-live-elapsed");
        if (timeEl) {
          const startedAt = Number(timeEl.dataset.startedAt);
          if (Number.isFinite(startedAt)) {
            timeEl.textContent = elapsed(Date.now() / 1000 - startedAt);
          }
        }
        const stopBtn = ui.dom?.detailHeader?.querySelector("button.stop[data-run-id]");
        if (stopBtn) {
          const id = stopBtn.dataset.runId;
          const view = runs.byId(id);
          if (view?.status === "cancelling") {
            const forceAt = ui.forceAtByRun.get(id) ?? 0;
            const canForce = Date.now() >= forceAt;
            stopBtn.disabled = !canForce;
            stopBtn.textContent = canForce ? "Force stop" : "Stopping…";
          }
        }
      }, 1000);
    }
  }

  function renderFilterCounts(counts) {
    const count = (n) => (n > 0 ? String(n) : "");
    const labels = {
      all: "",
      live: `${counts.live}/${MAX_LIVE}`,
      attention: count(counts.attention),
      pipelines: count(counts.pipelines),
      reviews: count(counts.reviews),
      completed: count(counts.completed),
    };
    for (const [id, btn] of ui.dom.filterButtons) {
      btn.querySelector(".runs-filter-count").textContent = labels[id] ?? "";
      btn.classList.toggle("tone-attention", id === "attention" && counts.attention > 0);
    }
    if (ui.dom.clearDoneBtn) {
      ui.dom.clearDoneBtn.hidden = !(counts.completed > 0);
    }
  }

  function inboxData() {
    if (cachedInboxSnapshot) {
      const snap = cachedInboxSnapshot;
      cachedInboxSnapshot = null;
      return snap;
    }
    const { tree } = gatherData({
      everything: ui.shown,
      filter: ui.shown ? ui.filter : "all",
      query: ui.shown ? ui.query : "",
    });
    return { tree, selectedKey: ui.shown ? ui.selectedKey : null, everything: ui.shown };
  }

  function renderBreadcrumbs(tree, key) {
    const { breadcrumbs } = ui.dom;
    if (!key) {
      breadcrumbs.hidden = true;
      breadcrumbs.replaceChildren();
      return;
    }
    let trail = [];
    if (key.startsWith("note:")) {
      const noteId = key.slice(5);
      const parentTrail = ancestorsOf(tree, ui.noteParentKey);
      if (parentTrail.length > 0) {
        trail = [
          ...parentTrail.map((n) => ({ key: n.key, label: n.label })),
          { key, label: noteId },
        ];
      } else {
        trail = [
          { key: "open-notes", label: "Open Notes" },
          { key, label: noteId },
        ];
      }
    } else {
      const nodes = ancestorsOf(tree, key);
      if (nodes.length > 1) {
        trail = nodes.map((n) => ({ key: n.key, label: n.label }));
      }
    }
    if (trail.length <= 1) {
      breadcrumbs.hidden = true;
      breadcrumbs.replaceChildren();
      return;
    }
    breadcrumbs.hidden = false;
    const items = [];
    trail.forEach((crumb, idx) => {
      if (idx > 0) items.push(el("span", "work-crumb-sep", "›"));
      if (idx < trail.length - 1) {
        const btn = el("button", "work-crumb-btn", crumb.label);
        btn.type = "button";
        btn.addEventListener("click", () => selectKey(crumb.key));
        items.push(btn);
      } else {
        items.push(el("span", "work-crumb-current", crumb.label));
      }
    });
    breadcrumbs.replaceChildren(...items);
  }

  function hideFollowUpFooter() {
    ui.dom.detailFooter.hidden = true;
    ui.followBox = null;
    ui.dom.detailFooter.replaceChildren();
  }

  // ---- Detail Pane Dispatch ------------------------------------------------------------------

  function renderDetailPane(tree, pipelines, liveRuns, knownViews, notes) {
    const { detailHeader, detailBody } = ui.dom;
    const key = ui.selectedKey;
    renderBreadcrumbs(tree, key);

    if (!key) {
      const none = tree.allRoots.length === 0 && !tree.openNotes;
      const emptySig = none ? "none" : "empty";
      if (ui.detailDigest === emptySig) return;
      ui.detailDigest = emptySig;
      ui.streamed = [];
      detailHeader.replaceChildren(el("span", "hub-pane-title", "Work"));
      hideFollowUpFooter();
      const empty = el("div", "runs-detail-empty");
      if (none) {
        empty.append(
          el(
            "p",
            "",
            "No work in this repository yet. Write margin notes in Code or launch a lane from the Hub.",
          ),
        );
        const actions = el("div", "runs-empty-actions");
        const toCode = el("button", "button", "Go to Code");
        toCode.type = "button";
        toCode.addEventListener("click", openWorkspace);
        const toHub = el("button", "button primary", "Open Hub");
        toHub.type = "button";
        toHub.addEventListener("click", openHub);
        actions.append(toCode, toHub);
        empty.append(actions);
      } else {
        empty.append(el("p", "", "Select an item or sub-work node in the sidebar tree."));
      }
      detailBody.replaceChildren(empty);
      return;
    }

    // Inline margin note detail (`note:<id>`)
    if (key.startsWith("note:")) {
      const noteId = key.slice(5);
      const note = notes.find((n) => n.id === noteId);
      if (!note) return;
      hideFollowUpFooter();
      const info = notesView.noteSignature(note);
      if (info.sig === ui.detailDigest) {
        notesView.updateStream(note);
        return;
      }
      ui.detailDigest = info.sig;
      ui.streamed = [];
      const built = notesView.buildNote(note, info);
      detailHeader.replaceChildren(built.titleGroup, built.actions);
      detailBody.replaceChildren(...built.sections);
      return;
    }

    const node = findTreeNode(tree, key);
    if (!node) return;

    if (node.kind === "open-notes") {
      hideFollowUpFooter();
      const sig = notesView.listSignature();
      if (sig === ui.detailDigest) return;
      ui.detailDigest = sig;
      ui.streamed = [];
      const built = notesView.buildList();
      detailHeader.replaceChildren(built.titleGroup, built.actions);
      detailBody.replaceChildren(...built.sections);
      return;
    }

    const pipelineOf = (id) => pipelines.find((p) => p.id === id) ?? null;

    if (node.kind === "pipeline") {
      const pipeline = pipelineOf(node.meta.pipelineId);
      if (pipeline) renderPipelineDetail(pipeline, knownViews);
      return;
    }
    if (node.kind === "pipeline-plan") {
      const pipeline = pipelineOf(node.meta.pipelineId);
      if (pipeline) renderPipelinePlanDetail(pipeline);
      return;
    }
    if (node.kind === "pipeline-audit") {
      const pipeline = pipelineOf(node.meta.pipelineId);
      if (pipeline) renderPipelineAuditDetail(pipeline, knownViews);
      return;
    }
    if (node.kind === "pipeline-run") {
      const pipeline = pipelineOf(node.meta.pipelineId);
      if (pipeline) renderPipelineRunDetail(pipeline, knownViews);
      return;
    }
    if (node.kind === "pipeline-review") {
      const pipeline = pipelineOf(node.meta.pipelineId);
      if (pipeline) renderPipelineReviewDetail(pipeline, knownViews);
      return;
    }
    if (node.kind === "pr-review") {
      const pipeline = pipelineOf(node.meta.pipelineId);
      if (!pipeline) return;
      hideFollowUpFooter();
      const sig = prReview.signatureFor(pipeline);
      if (sig === ui.detailDigest) return;
      ui.detailDigest = sig;
      ui.streamed = [];
      const built = prReview.build(pipeline);
      detailHeader.replaceChildren(built.titleGroup, built.actions);
      detailBody.replaceChildren(...built.sections);
      return;
    }
    if (
      node.kind === "stage" ||
      node.kind === "pipeline-turn" ||
      node.kind === "turn" ||
      node.kind === "review-stage"
    ) {
      renderSingleRunDetail(node, liveRuns);
      return;
    }
    if (node.kind === "thread-review") {
      renderPeerReviewDetail(node.meta.threadId, knownViews);
      return;
    }
    if (node.kind === "thread" || node.kind === "thread-run") {
      const view = runs.byId(node.meta.threadId);
      if (!view) {
        renderLoadingRun(node.meta.threadId);
        return;
      }
      renderThreadDetail(view, liveRuns, knownViews, { turnsOnly: node.kind === "thread-run" });
    }
  }

  function renderLoadingRun(runId) {
    const { detailHeader, detailBody } = ui.dom;
    const failure = runs.failure(runId);
    const loadSig = `loading:${runId}:${failure ?? ""}`;
    if (ui.detailDigest === loadSig) return;
    ui.detailDigest = loadSig;
    ui.streamed = [];
    detailHeader.replaceChildren(el("span", "hub-pane-title", runId));
    hideFollowUpFooter();
    detailBody.replaceChildren(
      el("div", "empty", failure ? `Could not read the run: ${failure}` : "Loading run…"),
    );
  }

  // ---- Pipeline Inspectors -------------------------------------------------------------------

  function gateStateFor(pipeline) {
    const key = `${pipeline.id}:${pipeline.status}:${pipeline.stages?.find((s) => s.kind === "planJudge")?.runId ?? ""}`;
    let st = ui.gateState.get(pipeline.id);
    if (!st || st.key !== key) {
      st = {
        key,
        checked: new Set(pipeline.acceptedProposals ?? []),
        extra: pipeline.extraInstructions ?? "",
        feedback: "",
      };
      ui.gateState.set(pipeline.id, st);
    }
    return st;
  }

  async function postGate(route, body) {
    if (ui.gateBusy) return false;
    ui.gateBusy = true;
    ui.detailDigest = null;
    render();
    try {
      const response = await fetch(route, { method: "POST", body: JSON.stringify(body) });
      if (!response.ok) throw new Error(await response.text());
      await Promise.all([runs.sync(), pipelineGate.sync()]);
      return true;
    } catch (error) {
      onError(String(error?.message ?? error));
      return false;
    } finally {
      ui.gateBusy = false;
      ui.detailDigest = null;
      render();
    }
  }

  function buildStageCards(pipeline, stages, failed) {
    const grid = el("div", "runs-stage-grid");
    for (const stage of stages) {
      const row = el("button", `runs-stage-card stage-${stage.status}`);
      row.type = "button";
      row.disabled = !stage.runId;
      const top = el("div", "runs-stage-card-top");
      top.append(
        statusIcon(STAGE_TO_STATUS_ICON[stage.status] ?? "pending"),
        el("span", "runs-stage-label", `${stage.index + 1}. ${stage.label}`),
        el("span", "runs-stage-state", stage.status),
      );
      const who = el("div", "runs-stage-who");
      const logo = agentLogoIcon(stage.agent);
      if (logo) who.append(logo);
      who.append(el("span", "", `${stage.agent}${stage.model ? ` · ${stage.model}` : ""}`));
      if (stage.runId)
        who.append(el("span", "run-id", stage.runId), el("span", "run-chevron", "›"));
      row.append(top, who);
      if (stage.error && stage !== failed) {
        row.append(el("div", "hub-roster-error", stage.error));
      }
      if (stage.runId) {
        row.addEventListener("click", () =>
          selectKey(`pipeline:${pipeline.id}:stage:${stage.index}`),
        );
      }
      grid.append(row);
    }
    return grid;
  }

  function findingVerdictTone(word) {
    const lower = String(word ?? "").toLowerCase();
    if (lower.includes("fix") || lower.includes("resolv") || lower.includes("accept")) {
      return "done";
    }
    if (
      lower.includes("dismiss") ||
      lower.includes("reject") ||
      lower.includes("skip") ||
      lower.includes("false")
    ) {
      return "muted";
    }
    return "attention";
  }

  function findingSelectionFor(scopeKey, findings) {
    const ids = findings.map((f) => f.id);
    const actionable = findings
      .filter((f) => {
        if (!f.verdict?.word) return true;
        return findingVerdictTone(f.verdict.word) === "attention";
      })
      .map((f) => f.id);
    const defaultIds = actionable.length > 0 ? actionable : ids;
    let st = ui.findingSelection.get(scopeKey);
    if (!st) {
      st = { known: new Set(ids), selected: new Set(defaultIds) };
      ui.findingSelection.set(scopeKey, st);
      return st.selected;
    }
    const idSet = new Set(ids);
    for (const id of st.selected) {
      if (!idSet.has(id)) st.selected.delete(id);
    }
    for (const f of findings) {
      if (!st.known.has(f.id)) {
        st.known.add(f.id);
        if (!f.verdict?.word || findingVerdictTone(f.verdict.word) === "attention") {
          st.selected.add(f.id);
        }
      }
    }
    return st.selected;
  }

  function formatFindingsFixPrompt(findings) {
    const header =
      findings.length === 1
        ? "Please fix the following review finding:"
        : `Please fix the following ${findings.length} review findings:`;
    const blocks = findings.map((f) => {
      const where = findingPlace(f);
      const lines = [`### ${f.id} · \`${where}\``, f.text.trim()];
      if (f.fix?.trim()) {
        lines.push(`> [!TIP]\n> **Suggested fix:** ${f.fix.trim()}`);
      }
      return lines.join("\n\n");
    });
    return `${header}\n\n${blocks.join("\n\n---\n\n")}`;
  }

  async function sendFindingsForFix(scopeKey, findings, fixTarget) {
    if (!findings.length || ui.fixingFindings.has(scopeKey)) return;
    ui.fixingFindings.add(scopeKey);
    redrawDetail();
    try {
      if (fixTarget.canFollowUp && fixTarget.latestId) {
        await runs.post("api/run/follow", {
          of: fixTarget.latestId,
          text: formatFindingsFixPrompt(findings),
        });
        const countWord = findings.length === 1 ? "1 finding" : `${findings.length} findings`;
        const who = fixTarget.agentName ? ` to ${fixTarget.agentName}` : "";
        showToast(`Sent ${countWord}${who} for fix.`);
      } else if (fixFindingsWithNewRun) {
        const err = await fixFindingsWithNewRun(findings);
        if (err) onError(err);
      }
    } catch (error) {
      onError(String(error?.message ?? error));
    } finally {
      ui.fixingFindings.delete(scopeKey);
      redrawDetail();
    }
  }

  function buildFindingsSection(
    findings,
    { scopeKey = "findings", allowCreateNote = true, fixTarget = null } = {},
  ) {
    const findSec = el("section", "runs-detail-section work-findings-section");
    const secHead = el("div", "work-section-head");
    const titleWrap = el("div", "work-section-title-group");
    titleWrap.append(
      el("div", "hub-subhead", "Findings"),
      el("span", "work-count-pill", String(findings.length)),
    );
    secHead.append(titleWrap);

    const selected =
      fixTarget && findings.length > 0 ? findingSelectionFor(scopeKey, findings) : null;
    const fixing = ui.fixingFindings.has(scopeKey);
    const fixDisabled = Boolean(fixing || fixTarget?.busy);
    let toggleAllBtn = null;
    let fixAllBtn = null;

    const chosenFindings = () => (selected ? findings.filter((f) => selected.has(f.id)) : findings);

    const syncFixControls = () => {
      if (!selected) return;
      const n = chosenFindings().length;
      if (toggleAllBtn) {
        toggleAllBtn.textContent = n === findings.length ? "Deselect all" : "Select all";
      }
      if (fixAllBtn) {
        if (fixing) {
          fixAllBtn.textContent = "Sending…";
        } else if (n === findings.length) {
          fixAllBtn.textContent =
            findings.length === 1 ? "Fix Finding" : `Fix All Findings (${findings.length})`;
        } else {
          fixAllBtn.textContent = `Fix Selected (${n})`;
        }
        fixAllBtn.disabled = fixDisabled || n === 0;
      }
    };

    if (findings.length > 0) {
      const stats = el("div", "work-findings-stats");
      const counts = new Map();
      for (const f of findings) {
        const w = f.verdict?.word;
        if (w) counts.set(w, (counts.get(w) ?? 0) + 1);
      }
      for (const [word, count] of counts) {
        stats.append(
          el(
            "span",
            `work-verdict-pill tone-${findingVerdictTone(word)}`,
            `${count} ${word.toLowerCase()}`,
          ),
        );
      }
      if (fixTarget && selected) {
        if (findings.length > 1) {
          toggleAllBtn = el("button", "button work-finding-btn");
          toggleAllBtn.type = "button";
          toggleAllBtn.disabled = fixDisabled;
          toggleAllBtn.addEventListener("click", () => {
            const selectAll = chosenFindings().length < findings.length;
            for (const f of findings) {
              if (selectAll) selected.add(f.id);
              else selected.delete(f.id);
            }
            redrawDetail();
          });
          stats.append(toggleAllBtn);
        }
        fixAllBtn = el("button", "button primary work-finding-btn");
        fixAllBtn.type = "button";
        fixAllBtn.title = fixTarget.canFollowUp
          ? "Send selected findings to the agent on this branch to fix"
          : "Create notes for selected findings and start a fix run";
        fixAllBtn.addEventListener("click", () => {
          const chosen = chosenFindings();
          if (chosen.length > 0) void sendFindingsForFix(scopeKey, chosen, fixTarget);
        });
        stats.append(fixAllBtn);
        syncFixControls();
      }
      if (stats.childNodes.length > 0) secHead.append(stats);
    }
    findSec.append(secHead);

    if (findings.length === 0) {
      findSec.append(el("p", "empty work-empty-inline", "No issues raised."));
      return findSec;
    }
    const list = el("div", "runs-findings-list work-findings-list");
    for (const f of findings) {
      const verdictTone = f.verdict?.word ? findingVerdictTone(f.verdict.word) : "attention";
      const isSelected = !selected || selected.has(f.id);
      const card = el(
        "article",
        `runs-finding-card tone-${verdictTone}${isSelected ? "" : " is-excluded"}`,
      );

      const head = el("div", "runs-finding-head");
      const meta = el("div", "runs-finding-meta");
      if (selected) {
        const cb = postilCheckbox({
          checked: isSelected,
          disabled: fixDisabled,
          ariaLabel: `Select finding ${f.id} to fix`,
          onChange: (checked) => {
            if (checked) selected.add(f.id);
            else selected.delete(f.id);
            card.classList.toggle("is-excluded", !checked);
            syncFixControls();
          },
        });
        meta.append(cb);
      }
      meta.append(el("span", "run-id work-finding-id", f.id));

      const placeText = findingPlace(f);
      if (f.path) {
        const placeBtn = el("button", "runs-finding-where is-link", placeText);
        placeBtn.type = "button";
        placeBtn.title = `Open ${placeText} in Code`;
        placeBtn.addEventListener("click", () => openFile(f.path, f.line ?? null));
        meta.append(placeBtn);
      } else {
        meta.append(el("span", "runs-finding-where", placeText));
      }

      if (f.verdict?.word) {
        meta.append(el("span", `work-verdict-pill tone-${verdictTone}`, f.verdict.word));
      }

      const actions = el("div", "runs-finding-actions");
      if (f.memory) {
        const memBtn = el("button", "button work-finding-btn", `Memory ${f.memory}`);
        memBtn.type = "button";
        memBtn.addEventListener("click", () => openMemory(f.memory));
        actions.append(memBtn);
      }
      if (f.path) {
        const openBtn = el("button", "button work-finding-btn", "Open in Code");
        openBtn.type = "button";
        openBtn.addEventListener("click", () => openFile(f.path, f.line ?? null));
        actions.append(openBtn);
        if (allowCreateNote) {
          const noteBtn = el("button", "button work-finding-btn", "Create Note");
          noteBtn.type = "button";
          noteBtn.addEventListener("click", async () => {
            noteBtn.disabled = true;
            const err = await createNoteFromFinding(f);
            if (err) {
              onError(err);
              noteBtn.disabled = false;
            }
          });
          actions.append(noteBtn);
        }
      }

      head.append(meta);
      if (actions.childNodes.length > 0) head.append(actions);

      const body = el("div", "runs-finding-body");
      body.append(markdownView(f.text, "hub-prose"));

      card.append(head, body);
      if (f.fix) {
        const fixWrap = el("div", "work-finding-fix");
        fixWrap.append(labeledMarkdown("Suggested fix", f.fix, "hub-prose"));
        card.append(fixWrap);
      }
      if (f.verdict?.text) {
        const judgeFoot = el("div", "work-finding-judge");
        judgeFoot.append(
          el("span", "work-finding-judge-label", "Judge"),
          fillInlineMarkdown(el("span", "work-finding-judge-text"), f.verdict.text),
        );
        card.append(judgeFoot);
      }
      list.append(card);
    }
    findSec.append(list);
    return findSec;
  }

  function renderPipelineDetail(pipeline, knownViews = []) {
    const { detailHeader, detailBody, detailFooter } = ui.dom;
    const record = runs.thread(pipeline.id);
    const busyReason =
      runs.busyThread(pipeline.id) ||
      (pipeline.status === "running" ? "Pipeline is running…" : null);
    const busy = Boolean(busyReason);
    const lastStageWithRun = [...(pipeline.stages ?? [])].reverse().find((s) => s.runId);
    const tailId = lastStageWithRun?.runId ?? pipeline.id;
    const tailChain = knownViews.length ? threadOf(tailId, knownViews) : [];
    const followUpTurns = tailChain.slice(1);
    const root = runs.byId(pipeline.id) ?? {
      id: pipeline.id,
      agent: pipeline.stages?.[0]?.agent ?? "agent",
      readOnly: record?.mode === "read",
    };
    const latest = tailChain.at(-1) ?? runs.byId(tailId) ?? root;
    const sig = JSON.stringify([
      "pipeline",
      pipeline.id,
      pipeline.status,
      pipeline.stages,
      pipeline.plan,
      pipeline.planJudge,
      pipeline.findings,
      pipeline.prReviewSubmitted,
      ui.gateBusy,
      record,
      busyReason,
      latest?.id ?? null,
      followUpTurns.length ? threadKey(followUpTurns) : null,
      extrasSig(pipeline.id),
      ui.followSending.has(pipeline.id),
      ui.fixingFindings.has(`pipeline:${pipeline.id}`),
    ]);
    if (sig === ui.detailDigest) {
      for (const write of ui.streamed) write();
      return;
    }
    ui.detailDigest = sig;
    ui.streamed = [];

    const kindWord =
      pipeline.kind === "pullRequest" ? `PR #${pipeline.number}` : `Issue #${pipeline.number}`;
    const titleGroup = el("div", "runs-detail-title-group");
    titleGroup.append(
      el("span", `hub-lane-chip lane-${pipeline.lane}`, `${laneLabel(pipeline.lane)} Lane`),
      uiIcon(pipeline.kind === "pullRequest" ? "pr" : "issue", "hub-meta-icon"),
      el("span", "hub-pane-title", `${kindWord}: ${pipeline.title}`),
      el("span", `pipeline-status status-${pipeline.status}`, pipelineStatusLabel(pipeline.status)),
    );

    const actions = el("div", "runs-detail-actions");
    if (pipeline.status === "failed" || pipeline.status === "stopped") {
      const retryBtn = el("button", "button primary", "Retry Stage");
      retryBtn.type = "button";
      retryBtn.addEventListener("click", async () => {
        retryBtn.disabled = true;
        retryBtn.textContent = "Retrying…";
        try {
          await runs.post("api/lane/retry", { pipeline: pipeline.id });
          await pipelineGate.sync();
        } catch (error) {
          onError(String(error?.message ?? error));
        } finally {
          retryBtn.disabled = false;
          retryBtn.textContent = "Retry Stage";
        }
      });
      actions.append(retryBtn);
    }
    if ((pipeline.kind === "issue" || pipeline.writablePr) && pipeline.implementRunId) {
      const lastWritable = [...(pipeline.stages ?? [])]
        .reverse()
        .find((s) => s.runId && !s.readOnly);
      const toId = lastWritable?.runId ?? pipeline.implementRunId;
      const diffBtn = el("button", "button", "Walkthrough");
      diffBtn.type = "button";
      diffBtn.addEventListener("click", () => showChanges(pipeline.implementRunId, toId));
      actions.append(diffBtn);
    }
    if (pipeline.kind === "pullRequest" && !pipeline.writablePr) {
      const prBtn = el("button", "button primary", "PR Review & Submit");
      prBtn.type = "button";
      prBtn.addEventListener("click", () => selectKey(`pipeline:${pipeline.id}:pr-review`));
      actions.append(prBtn);
    }
    if (!busy && pipeline.status !== "running" && pipeline.status !== "awaitingGate") {
      actions.append(makeDeleteActionButton(pipeline.id, `${kindWord}: ${pipeline.title}`));
    }
    detailHeader.replaceChildren(titleGroup, actions);

    const canFollowUp =
      record &&
      record.mode !== "read" &&
      (record.state === "open" || record.state === "evicted") &&
      pipeline.status === "completed";
    if (canFollowUp) {
      detailFooter.hidden = false;
      renderFollowUpFooter(root, latest, busyReason);
    } else {
      hideFollowUpFooter();
      if (record) ui.followDrafts.delete(root.id);
    }

    const summary = summaryBox(pipelineSummary(pipeline));
    const failed = pipeline.stages?.find((stage) => stage.status === "failed");
    if (failed?.error) summary.append(el("div", "hub-roster-error", failed.error));
    const sections = [summary];

    if (record && record.mode !== "read") {
      sections.push(renderThreadBar(root, latest, record, busy));
    }

    const stagesSec = el("section", "runs-detail-section");
    stagesSec.append(
      el("div", "hub-subhead", `Pipeline Stages (${pipeline.stages?.length ?? 0})`),
      buildStageCards(pipeline, pipeline.stages ?? [], failed),
    );
    sections.push(stagesSec);

    if (pipeline.status === "awaitingGate") {
      sections.push(renderInlinePlanGate(pipeline));
    }

    if (pipeline.findings?.length) {
      const isReadOnlyPr = pipeline.kind === "pullRequest" && !pipeline.writablePr;
      sections.push(
        buildFindingsSection(pipeline.findings, {
          scopeKey: `pipeline:${pipeline.id}`,
          fixTarget: isReadOnlyPr
            ? null
            : {
                busy,
                canFollowUp: Boolean(canFollowUp),
                latestId: latest?.id ?? null,
                agentName: root.agent,
              },
        }),
      );
    }

    for (let i = 0; i < followUpTurns.length; i += 1) {
      sections.push(renderTurnSection(followUpTurns[i], i + 1, false, "conversation"));
    }

    detailBody.replaceChildren(...sections);
  }

  function renderPipelinePlanDetail(pipeline) {
    const { detailHeader, detailBody } = ui.dom;
    hideFollowUpFooter();
    const planStages = (pipeline.stages ?? []).filter(
      (s) => s.kind === "plan" || s.kind === "planJudge",
    );
    const sig = JSON.stringify([
      "pipeline-plan",
      pipeline.id,
      pipeline.status,
      planStages,
      pipeline.plan,
      pipeline.planReply ?? null,
      pipeline.planJudge,
      ui.gateBusy,
    ]);
    if (sig === ui.detailDigest) return;
    ui.detailDigest = sig;
    ui.streamed = [];

    const titleGroup = el("div", "runs-detail-title-group");
    titleGroup.append(
      statusIcon(pipeline.status === "awaitingGate" ? "needs" : "resolved"),
      el("span", "hub-pane-title", pipeline.status === "awaitingGate" ? "Plan Gate" : "Plan"),
      el("span", `pipeline-status status-${pipeline.status}`, pipelineStatusLabel(pipeline.status)),
    );
    detailHeader.replaceChildren(titleGroup, el("div", "runs-detail-actions"));

    const sections = [];
    if (pipeline.status === "awaitingGate") {
      sections.push(renderInlinePlanGate(pipeline));
    } else if (pipeline.plan || pipeline.planReply) {
      const planSec = el("section", "runs-detail-section");
      planSec.append(el("div", "hub-subhead", "Architect Plan"));
      planSec.append(buildArchitectPlanCard(pipeline));
      sections.push(planSec);
    }
    if (pipeline.status !== "awaitingGate" && pipeline.planJudge) {
      const judgeSec = el("section", "runs-detail-section");
      judgeSec.append(el("div", "hub-subhead", "Plan Judge"));
      const judgeCard = el("div", "work-prose-card hub-prose");
      judgeCard.append(
        el("div", "plan-verdict", `Verdict: ${(pipeline.planJudge.verdict ?? "").toUpperCase()}`),
      );
      if (pipeline.planJudge.critique) {
        const critiqueEl = el("div", "hub-prose");
        fillMarkdown(critiqueEl, pipeline.planJudge.critique);
        judgeCard.append(critiqueEl);
      }
      if (pipeline.planJudge.proposals?.length) {
        const ul = el("ul", "plan-steps");
        for (const prop of pipeline.planJudge.proposals) {
          const li = el("li");
          li.append(el("strong", "", `${prop.id} · ${prop.title} (${prop.priority})`));
          if (prop.detail) {
            const detailEl = el("div", "hub-prose");
            fillMarkdown(detailEl, prop.detail);
            li.append(detailEl);
          }
          ul.append(li);
        }
        judgeCard.append(ul);
      }
      judgeSec.append(judgeCard);
      sections.push(judgeSec);
    }
    const stagesSec = el("section", "runs-detail-section");
    stagesSec.append(
      el("div", "hub-subhead", `Planning Stages (${planStages.length})`),
      buildStageCards(pipeline, planStages, null),
    );
    sections.push(stagesSec);
    detailBody.replaceChildren(...sections);
  }

  function renderPipelineAuditDetail(pipeline, knownViews = []) {
    const { detailHeader, detailBody } = ui.dom;
    hideFollowUpFooter();
    const record = runs.thread(pipeline.id);
    const busy = Boolean(runs.busyThread(pipeline.id) || pipeline.status === "running");
    const lastStageWithRun = [...(pipeline.stages ?? [])].reverse().find((s) => s.runId);
    const tailId = lastStageWithRun?.runId ?? pipeline.id;
    const tailChain = knownViews.length ? threadOf(tailId, knownViews) : [];
    const latest = tailChain.at(-1) ?? runs.byId(tailId) ?? { id: pipeline.id };
    const sig = JSON.stringify([
      "pipeline-audit",
      pipeline.id,
      pipeline.status,
      pipeline.stages,
      pipeline.findings,
      record?.state ?? null,
      record?.mode ?? null,
      latest?.id ?? null,
      busy,
      ui.fixingFindings.has(`pipeline:${pipeline.id}`),
    ]);
    if (sig === ui.detailDigest) return;
    ui.detailDigest = sig;
    ui.streamed = [];

    const titleGroup = el("div", "runs-detail-title-group");
    titleGroup.append(
      uiIcon("pr", "hub-meta-icon"),
      el("span", "hub-pane-title", `PR #${pipeline.number} · Audit Runs`),
      el("span", `pipeline-status status-${pipeline.status}`, pipelineStatusLabel(pipeline.status)),
    );
    const actions = el("div", "runs-detail-actions");
    const submitBtn = el("button", "button primary", "PR Review & Submit");
    submitBtn.type = "button";
    submitBtn.addEventListener("click", () => selectKey(`pipeline:${pipeline.id}:pr-review`));
    actions.append(submitBtn);
    detailHeader.replaceChildren(titleGroup, actions);

    const sections = [];
    const stagesSec = el("section", "runs-detail-section");
    stagesSec.append(
      el("div", "hub-subhead", `Audit Stages (${pipeline.stages?.length ?? 0})`),
      buildStageCards(pipeline, pipeline.stages ?? [], null),
    );
    sections.push(stagesSec);
    if (pipeline.findings?.length) {
      const canFollowUp = Boolean(
        pipeline.writablePr &&
        record &&
        record.mode !== "read" &&
        (record.state === "open" || record.state === "evicted") &&
        pipeline.status === "completed",
      );
      sections.push(
        buildFindingsSection(pipeline.findings, {
          scopeKey: `pipeline:${pipeline.id}`,
          fixTarget: pipeline.writablePr
            ? {
                busy,
                canFollowUp,
                latestId: latest?.id ?? null,
                agentName: pipeline.stages?.[0]?.agent ?? null,
              }
            : null,
        }),
      );
    }
    detailBody.replaceChildren(...sections);
  }

  function renderPipelineRunDetail(pipeline, knownViews) {
    const { detailHeader, detailBody, detailFooter } = ui.dom;
    const record = runs.thread(pipeline.id);
    const busyReason =
      runs.busyThread(pipeline.id) ||
      (pipeline.status === "running" ? "Pipeline is running…" : null);
    const implStages = (pipeline.stages ?? []).filter((s) => s.kind === "implement");
    const lastStageWithRun = [...(pipeline.stages ?? [])].reverse().find((s) => s.runId);
    const tailId = lastStageWithRun?.runId ?? pipeline.id;
    const tailChain = knownViews.length ? threadOf(tailId, knownViews) : [];
    const followUps = tailChain.slice(1);
    const root = runs.byId(pipeline.id) ?? {
      id: pipeline.id,
      agent: implStages[0]?.agent ?? "agent",
    };
    const latest = tailChain.at(-1) ?? runs.byId(tailId) ?? root;

    const sig = JSON.stringify([
      "pipeline-run",
      pipeline.id,
      pipeline.status,
      pipeline.implementRunId ?? null,
      implStages,
      record?.state ?? null,
      record?.mode ?? null,
      latest?.id ?? null,
      followUps.length ? threadKey(followUps) : null,
      busyReason,
      ui.followSending.has(pipeline.id),
    ]);
    if (sig === ui.detailDigest) {
      for (const write of ui.streamed) write();
      return;
    }
    ui.detailDigest = sig;
    ui.streamed = [];

    const titleGroup = el("div", "runs-detail-title-group");
    titleGroup.append(
      el("span", "hub-pane-title", `Run · ${pipeline.title}`),
      el("span", `pipeline-status status-${pipeline.status}`, pipelineStatusLabel(pipeline.status)),
    );
    const actions = el("div", "runs-detail-actions");
    if (pipeline.implementRunId) {
      const diffBtn = el("button", "button", "Walkthrough");
      diffBtn.type = "button";
      diffBtn.addEventListener("click", () => showChanges(pipeline.implementRunId, latest.id));
      actions.append(diffBtn);
    }
    detailHeader.replaceChildren(titleGroup, actions);

    const canFollowUp =
      record &&
      record.mode !== "read" &&
      (record.state === "open" || record.state === "evicted") &&
      pipeline.status === "completed";
    if (canFollowUp) {
      detailFooter.hidden = false;
      renderFollowUpFooter(root, latest, busyReason);
    } else {
      hideFollowUpFooter();
    }

    const sections = [];
    if (implStages.length > 0) {
      const sec = el("section", "runs-detail-section");
      sec.append(
        el("div", "hub-subhead", "Implementation Stage"),
        buildStageCards(pipeline, implStages, null),
      );
      sections.push(sec);
    }
    for (let i = 0; i < followUps.length; i += 1) {
      sections.push(renderTurnSection(followUps[i], i + 1, false, "conversation"));
    }
    detailBody.replaceChildren(...sections);
  }

  function renderPipelineReviewDetail(pipeline, knownViews = []) {
    const { detailHeader, detailBody } = ui.dom;
    hideFollowUpFooter();
    const record = runs.thread(pipeline.id);
    const busy = Boolean(runs.busyThread(pipeline.id) || pipeline.status === "running");
    const lastStageWithRun = [...(pipeline.stages ?? [])].reverse().find((s) => s.runId);
    const tailId = lastStageWithRun?.runId ?? pipeline.id;
    const tailChain = knownViews.length ? threadOf(tailId, knownViews) : [];
    const latest = tailChain.at(-1) ?? runs.byId(tailId) ?? { id: pipeline.id };
    const revStages = (pipeline.stages ?? []).filter(
      (s) => s.kind === "reviewPropose" || s.kind === "reviewJudge",
    );
    const sig = JSON.stringify([
      "pipeline-review",
      pipeline.id,
      pipeline.status,
      pipeline.implementRunId ?? null,
      revStages,
      pipeline.findings,
      record?.state ?? null,
      record?.mode ?? null,
      latest?.id ?? null,
      busy,
      ui.fixingFindings.has(`pipeline:${pipeline.id}`),
    ]);
    if (sig === ui.detailDigest) return;
    ui.detailDigest = sig;
    ui.streamed = [];

    const titleGroup = el("div", "runs-detail-title-group");
    titleGroup.append(
      el("span", "hub-pane-title", `Review · ${pipeline.title}`),
      el(
        "span",
        "meta",
        `${revStages.length} stage${revStages.length === 1 ? "" : "s"} · ${pipeline.findings?.length ?? 0} findings`,
      ),
    );
    const actions = el("div", "runs-detail-actions");
    if (pipeline.implementRunId) {
      const lastWritable = [...(pipeline.stages ?? [])]
        .reverse()
        .find((s) => s.runId && !s.readOnly);
      const diffBtn = el("button", "button", "Walkthrough");
      diffBtn.type = "button";
      diffBtn.addEventListener("click", () =>
        showChanges(pipeline.implementRunId, lastWritable?.runId ?? pipeline.implementRunId),
      );
      actions.append(diffBtn);
    }
    detailHeader.replaceChildren(titleGroup, actions);

    const sections = [];
    const stagesSec = el("section", "runs-detail-section");
    stagesSec.append(
      el("div", "hub-subhead", `Reviewer Stages (${revStages.length})`),
      buildStageCards(pipeline, revStages, null),
    );
    sections.push(stagesSec);
    const isReadOnlyPr = pipeline.kind === "pullRequest" && !pipeline.writablePr;
    const canFollowUp = Boolean(
      !isReadOnlyPr &&
      record &&
      record.mode !== "read" &&
      (record.state === "open" || record.state === "evicted") &&
      pipeline.status === "completed",
    );
    sections.push(
      buildFindingsSection(pipeline.findings ?? [], {
        scopeKey: `pipeline:${pipeline.id}`,
        fixTarget: isReadOnlyPr
          ? null
          : {
              busy,
              canFollowUp,
              latestId: latest?.id ?? null,
              agentName: pipeline.stages?.[0]?.agent ?? null,
            },
      }),
    );
    detailBody.replaceChildren(...sections);
  }

  function buildArchitectPlanCard(pipeline) {
    const card = el("div", "hub-insp-desc hub-prose");
    if (!pipeline.plan) {
      fillMarkdown(card, pipeline.planReply || "No structured plan captured.");
      return card;
    }
    const plan = pipeline.plan;
    if (plan.summary) {
      card.append(fillInlineMarkdown(el("p", "plan-summary"), plan.summary));
    }
    if (plan.approach) {
      const approachEl = el("div", "hub-prose");
      fillMarkdown(approachEl, plan.approach);
      card.append(approachEl);
    }
    if (plan.steps?.length) {
      card.append(el("h4", "", "Steps"));
      const ol = el("ol", "plan-steps");
      for (const step of plan.steps) {
        const li = el("li");
        if (step.path) li.append(el("code", "plan-path", step.path), " — ");
        li.append(fillInlineMarkdown(el("span"), step.change));
        ol.append(li);
      }
      card.append(ol);
    }
    for (const [heading, items] of [
      ["Invariants", plan.invariants],
      ["Risks", plan.risks],
      ["Tests", plan.tests],
    ]) {
      if (!items?.length) continue;
      card.append(el("h4", "", heading));
      const ul = el("ul", "plan-steps");
      for (const entry of items) {
        ul.append(fillInlineMarkdown(el("li"), String(entry)));
      }
      card.append(ul);
    }
    return card;
  }

  function renderInlinePlanGate(pipeline) {
    const st = gateStateFor(pipeline);
    const wrap = el("section", "runs-detail-section plan-gate-card");
    const header = el("div", "plan-gate-header");
    header.append(
      el("h2", "plan-gate-title", `Plan Approval Gate · Issue #${pipeline.number}`),
      el("span", "hub-lane-chip lane-hard", "Awaiting Approval"),
    );

    const grid = el("div", "plan-gate-grid");
    const planBox = el("section", "plan-box");
    planBox.append(el("div", "hub-subhead", "Architect Plan"), buildArchitectPlanCard(pipeline));

    const judgeBox = el("section", "plan-box");
    judgeBox.append(el("div", "hub-subhead", "Plan Judge & Proposals"));
    if (pipeline.planJudge) {
      judgeBox.append(
        el("div", "plan-verdict", `Verdict: ${pipeline.planJudge.verdict.toUpperCase()}`),
      );
      if (pipeline.planJudge.critique) {
        judgeBox.append(markdownView(pipeline.planJudge.critique, "md-small"));
      }
      if (pipeline.planJudge.proposals?.length) {
        const list = el("div", "proposal-list");
        for (const prop of pipeline.planJudge.proposals) {
          const row = el("label", "proposal-item");
          const cb = postilCheckbox({
            checked: st.checked.has(prop.id),
            disabled: ui.gateBusy,
            ariaLabel: `Include proposal ${prop.id}: ${prop.title}`,
            onChange: (checked) => {
              if (checked) st.checked.add(prop.id);
              else st.checked.delete(prop.id);
            },
          });
          const text = el("div", "proposal-text");
          text.append(
            el("div", "proposal-title", `${prop.id} · ${prop.title} (${prop.priority})`),
            markdownView(prop.detail, "md-small md-soft"),
          );
          row.append(cb, text);
          list.append(row);
        }
        judgeBox.append(list);
      }
    } else {
      judgeBox.append(el("p", "hub-insp-hint", "Judge produced no structured proposals."));
    }
    grid.append(planBox, judgeBox);

    const inputs = el("div", "plan-gate-inputs");
    const extraLabel = el("label", "plan-gate-field");
    extraLabel.append(el("span", "hub-subhead", "Extra instructions for Implementer (optional)"));
    const extraBox = el("textarea", "field");
    extraBox.dataset.focusKey = `gate-extra:${pipeline.id}`;
    extraBox.rows = 2;
    extraBox.value = st.extra;
    extraBox.disabled = ui.gateBusy;
    extraBox.placeholder = "Any constraints, naming preferences, or scope limits…";
    extraBox.addEventListener("input", () => {
      st.extra = extraBox.value;
    });
    extraLabel.append(extraBox);

    const revLabel = el("label", "plan-gate-field");
    revLabel.append(el("span", "hub-subhead", "Or ask Planner to revise (optional)"));
    const revBox = el("input", "field");
    revBox.dataset.focusKey = `gate-feedback:${pipeline.id}`;
    revBox.type = "text";
    revBox.value = st.feedback;
    revBox.disabled = ui.gateBusy;
    revBox.placeholder = "Describe what the Planner should rethink…";
    revBox.addEventListener("input", () => {
      st.feedback = revBox.value;
    });
    revLabel.append(revBox);
    inputs.append(extraLabel, revLabel);

    const actions = el("div", "plan-gate-actions");
    const discardBtn = el("button", "button", "Discard Gate");
    discardBtn.type = "button";
    discardBtn.disabled = ui.gateBusy;
    actOnSecondClick(discardBtn, {
      arm: () => {
        discardBtn.textContent = "Confirm Discard";
      },
      disarm: () => {
        discardBtn.textContent = "Discard Gate";
      },
      act: () => {
        const root = repoRoot?.();
        if (!root) {
          onError("Open the project to discard its Plan Gate.");
          return;
        }
        void postGate("api/lane/gate/discard", { repo: root, pipeline: pipeline.id }).then(
          (sent) => {
            if (sent) ui.gateState.delete(pipeline.id);
          },
        );
      },
    });

    const reviseBtn = el("button", "button", ui.gateBusy ? "Working…" : "Ask Planner to Revise");
    reviseBtn.type = "button";
    reviseBtn.disabled = ui.gateBusy;
    reviseBtn.addEventListener("click", () => {
      if (!st.feedback.trim()) {
        onError("Enter feedback for the Planner before requesting a revision.");
        return;
      }
      const feedback = st.feedback.trim();
      void postGate("api/lane/gate/revise", { pipeline: pipeline.id, feedback }).then((sent) => {
        if (sent && st.feedback.trim() === feedback) {
          st.feedback = "";
          render();
        }
      });
    });

    const approveBtn = el("button", "button primary hub-icon-btn");
    approveBtn.type = "button";
    approveBtn.disabled = ui.gateBusy;
    approveBtn.append(
      el("span", "", ui.gateBusy ? "Starting Implementer…" : "Approve Plan & Start Implementation"),
      uiIcon("arrowRight"),
    );
    approveBtn.addEventListener("click", () => {
      void postGate("api/lane/gate/approve", {
        pipeline: pipeline.id,
        acceptedProposals: [...st.checked],
        extraInstructions: st.extra.trim() || null,
      }).then((sent) => {
        if (sent) ui.gateState.delete(pipeline.id);
      });
    });

    actions.append(discardBtn, reviseBtn, approveBtn);
    wrap.append(header, grid, inputs, actions);
    return wrap;
  }

  // ---- Inline Single-Run / Stage Inspector (replaces modal popups!) --------------------------

  function renderSingleRunDetail(node, liveRuns) {
    const { detailHeader, detailBody } = ui.dom;
    const runId = node.meta?.runId;
    if (!runId) {
      const sig = `pending-stage:${node.key}`;
      if (ui.detailDigest === sig) return;
      ui.detailDigest = sig;
      ui.streamed = [];
      hideFollowUpFooter();
      detailHeader.replaceChildren(el("span", "hub-pane-title", node.label));
      detailBody.replaceChildren(el("div", "runs-detail-empty", "This stage has not started yet."));
      return;
    }

    const view = liveRuns.find((r) => r.id === runId) ?? runs.byId(runId);
    if (!view) {
      renderLoadingRun(runId);
      return;
    }

    const scopeKey = `single:${runId}`;
    const tabs = singleRunTabs(view);
    if (ui.detailTab.scope !== scopeKey) ui.detailTab = { scope: scopeKey, key: "conversation" };
    if (!tabs.some((t) => t.key === ui.detailTab.key)) ui.detailTab.key = "conversation";
    const sig = JSON.stringify([
      scopeKey,
      threadKey([view]),
      view.status,
      changeMapState(),
      ui.detailTab.key,
    ]);
    if (sig === ui.detailDigest) {
      for (const write of ui.streamed) write();
      return;
    }
    ui.detailDigest = sig;
    ui.streamed = [];
    hideFollowUpFooter();

    const titleGroup = el("div", "runs-detail-title-group");
    titleGroup.append(statusIcon(iconKind(view)), el("span", "run-id", view.id));
    const logo = agentLogoIcon(view.agent);
    if (logo) titleGroup.append(logo);
    titleGroup.append(
      el("span", "hub-pane-title", node.label || view.agent),
      el("span", `run-entry-status tone-${statusLine(view).tone}`, statusWord(view)),
    );
    if (isLive(view) && view.startedAt) {
      const timeEl = el(
        "span",
        "meta runs-live-elapsed",
        elapsed(Date.now() / 1000 - view.startedAt),
      );
      timeEl.dataset.startedAt = String(view.startedAt);
      titleGroup.append(timeEl);
    }

    const actions = el("div", "runs-detail-actions");
    appendStopButton(actions, view);
    if (hasBeforeSnapshot(view)) {
      const diffBtn = el("button", "button", "Walkthrough");
      diffBtn.type = "button";
      diffBtn.addEventListener("click", () => showChanges(view.id, view.id));
      actions.append(diffBtn);
      if (changeMapState() === "ready") {
        const mapBtn = el("button", "button", "Change map");
        mapBtn.type = "button";
        mapBtn.addEventListener("click", () => showChangeMap(view.id, view.id));
        actions.append(mapBtn);
      }
    }
    detailHeader.replaceChildren(titleGroup, actions);

    const sections = [];
    appendAttentionCards(sections, view);

    const summary = summaryBox(runSummary(view, null));
    if (view.problem) summary.append(el("div", "hub-roster-error", view.problem));
    if (view.memoryNotice) summary.append(el("div", "run-notice", view.memoryNotice));
    sections.push(summary);

    const panel = el("div", "detail-tab-panel");
    panel.setAttribute("role", "tabpanel");
    panel.append(...tabs.find((t) => t.key === ui.detailTab.key).draw());
    sections.push(
      tabBar(tabs, ui.detailTab.key, (tabKey) => {
        ui.detailTab.key = tabKey;
        ui.detailDigest = null;
        render();
      }),
      panel,
    );

    detailBody.replaceChildren(...sections);
  }

  function singleRunTabs(view) {
    const tabs = [
      {
        key: "conversation",
        label: "Conversation",
        draw: () => [renderTurnSection(view, view.followUp ? 1 : 0, true, "conversation")],
      },
    ];
    const tools = foldRun(view.entries).items.filter((item) => item.type === "tool");
    if (tools.length > 0) {
      tabs.push({
        key: "steps",
        label: "Steps",
        count: tools.length,
        draw: () => [renderTurnSection(view, view.followUp ? 1 : 0, true, "steps")],
      });
    }
    if (reportOf(view)?.report?.checks?.length) {
      tabs.push({
        key: "checks",
        label: "Checks",
        draw: () => [checksList(view, false)].filter(Boolean),
      });
    }
    const plan = foldRun(view.entries).plan;
    const hasContext = Boolean(view.notes?.length || plan?.length || view.prompt);
    if (hasContext) {
      tabs.push({
        key: "context",
        label: "Context",
        count: view.notes?.length ?? 0,
        draw: () => {
          const out = [notesList(view, view, `thread:${view.id}`), planList(view)].filter(Boolean);
          if (view.prompt) {
            const pSec = el("section", "runs-detail-section");
            const pCard = el("div", "hub-insp-desc hub-prose");
            fillMarkdown(pCard, view.prompt);
            pSec.append(el("div", "hub-subhead", "Prompt"), pCard);
            out.push(pSec);
          }
          return out;
        },
      });
    }
    return tabs;
  }

  // ---- Peer Review Inspector (sub-work of a Note Thread) -------------------------------------

  function renderPeerReviewDetail(threadId, knownViews) {
    const { detailHeader, detailBody } = ui.dom;
    hideFollowUpFooter();
    const root = runs.byId(threadId);
    if (!root) {
      renderLoadingRun(threadId);
      return;
    }
    const thread = threadOf(root.id, knownViews);
    const latest = thread.at(-1) ?? root;
    const review = reviewOf(root.id, knownViews);
    const record = runs.thread(root.id);
    const busy = Boolean(runs.busyThread(root.id));
    const choices = reviewerChoices();
    const candidates = reviewCandidates(choices.reviewers, choices.enabled);
    keepPick(ui.reviewPick, root.id, candidates, choices);

    const sig = JSON.stringify([
      "thread-review",
      root.id,
      latest.id,
      reviewKey(review),
      (review?.findings ?? []).map((f) => f.verdict?.text ?? null),
      record?.state ?? null,
      record?.mode ?? null,
      busy,
      reviewers(),
      reviewerChoices(),
      ui.fixingFindings.has(`thread:${root.id}:review`),
      ui.reviewPick.root === root.id ? [ui.reviewPick.open, [...ui.reviewPick.picked]] : null,
    ]);
    if (sig === ui.detailDigest) return;
    ui.detailDigest = sig;
    ui.streamed = [];

    if (!review) {
      detailHeader.replaceChildren(el("span", "hub-pane-title", `Peer Review · ${root.id}`));
      detailBody.replaceChildren(el("div", "empty", "Loading review stages…"));
      return;
    }

    const outcome = reviewOutcome(review);
    const titleGroup = el("div", "runs-detail-title-group");
    titleGroup.append(
      statusIcon(outcome.icon),
      el("span", "run-id", root.id),
      el("span", "hub-pane-title", `Peer Review · ${root.agent}`),
      el("span", `run-entry-status tone-${outcome.tone}`, outcome.label),
    );

    const actions = el("div", "runs-detail-actions");
    if (hasBeforeSnapshot(root)) {
      const diffBtn = el("button", "button", "Walkthrough");
      diffBtn.type = "button";
      diffBtn.addEventListener("click", () => showChanges(root.id, latest.id));
      actions.append(diffBtn);
    }
    const options = { candidates, pick: ui.reviewPick, redraw: redrawDetail };
    const againBtn = reviewButton({
      ...options,
      reviewed: true,
      busy,
      start: (slots) => void runs.startReview(root.id, slots).finally(redrawDetail),
    });
    actions.append(againBtn);
    detailHeader.replaceChildren(titleGroup, actions);

    const sections = [];
    if (ui.reviewPick.open) sections.push(reviewPicker(options));

    if (review.stages?.length) {
      const stagesSec = el("section", "runs-detail-section");
      stagesSec.append(el("div", "hub-subhead", `Reviewer Stages (${review.stages.length})`));
      const grid = el("div", "runs-stage-grid");
      for (const stage of review.stages) {
        const judges = review.reviewers > 1 && stage.review?.reviewer === review.reviewers;
        const card = el("button", "runs-stage-card");
        card.type = "button";
        card.title = `Inspect ${stage.id} (${stage.agent || "Reviewer"}) log`;
        const top = el("div", "runs-stage-card-top");
        top.append(statusIcon(iconKind(stage)), el("span", "run-id", stage.id));
        const logo = agentLogoIcon(stage.agent);
        if (logo) top.append(logo);
        top.append(
          el(
            "span",
            "runs-stage-label",
            `${stage.review?.reviewer ?? ""}. ${stage.agent || "Reviewer"} · ${
              judges ? "judges and fixes" : "proposes"
            }`,
          ),
          el("span", `run-entry-status tone-${statusLine(stage).tone}`, statusWord(stage)),
          el("span", "run-chevron", "›"),
        );
        card.append(top);
        const reason = stageReason(stage);
        if (reason) card.append(el("div", "runs-stage-reason", reason));
        card.addEventListener("click", () =>
          selectKey(`thread:${root.id}:review-stage:${stage.id}`),
        );
        grid.append(card);
      }
      stagesSec.append(grid);
      for (const notice of review.notices ?? []) {
        stagesSec.append(el("div", "hub-banner tone-info", notice));
      }
      for (const problem of review.problems ?? []) {
        stagesSec.append(
          el("div", "hub-banner tone-error", `A reviewer's findings could not be read: ${problem}`),
        );
      }
      sections.push(stagesSec);
    }

    const canFollowUp = Boolean(
      record && record.mode !== "read" && (record.state === "open" || record.state === "evicted"),
    );
    sections.push(
      buildFindingsSection(review.findings ?? [], {
        scopeKey: `thread:${root.id}:review`,
        fixTarget: {
          busy,
          canFollowUp,
          latestId: latest.id,
          agentName: root.agent,
        },
      }),
    );
    detailBody.replaceChildren(...sections);
  }

  // ---- Thread Overview Inspector -------------------------------------------------------------

  function appendStopButton(actions, activeRun) {
    if (isLive(activeRun)) {
      const stopping = activeRun.status === "cancelling";
      if (!stopping) {
        ui.forceAtByRun.delete(activeRun.id);
      } else if (!ui.forceAtByRun.has(activeRun.id)) {
        ui.forceAtByRun.set(activeRun.id, Date.now() + (activeRun.forceIn ?? 0));
      }
      const canForce = stopping && Date.now() >= (ui.forceAtByRun.get(activeRun.id) ?? 0);
      const stopBtn = el(
        "button",
        "button stop",
        stopping ? (canForce ? "Force stop" : "Stopping…") : "Stop",
      );
      stopBtn.type = "button";
      stopBtn.dataset.focusKey = `stop:${activeRun.id}`;
      stopBtn.dataset.runId = activeRun.id;
      stopBtn.disabled = stopping && !canForce;
      stopBtn.addEventListener("click", () => void runs.stopRun(activeRun.id));
      actions.append(stopBtn);
    } else {
      ui.forceAtByRun.delete(activeRun.id);
    }
  }

  function appendAttentionCards(sections, live) {
    if (live && isLive(live)) {
      const items = foldRun(live.entries).items;
      const perm = openPermission(items);
      if (perm) {
        const card = permissionCard(
          live,
          perm,
          runs.answer,
          `Permission · ${live.id} · ${live.agent}`,
          `perm:detail:${live.id}:${perm.request}`,
        );
        card.classList.add("runs-attention-card");
        sections.push(card);
      }
      ui.asking = keptQuestion(ui.asking, live, runs.answerQuestion);
      if (ui.asking) sections.push(ui.asking.form);
    } else {
      ui.asking = null;
    }
  }

  function renderThreadDetail(view, liveRuns, knownViews, { turnsOnly = false } = {}) {
    const { detailHeader, detailBody, detailFooter } = ui.dom;
    const thread = view.review ? [view] : threadOf(view.id, knownViews);
    const root = thread[0] ?? view;
    const latest = thread.at(-1) ?? root;
    const live = root.review
      ? isLive(root)
        ? root
        : undefined
      : liveRuns.find((r) => runs.liveThread(r.id) === root.id);
    const activeRun = live ?? latest;
    const review = root.review ? null : reviewOf(root.id, knownViews);
    const record = root.review ? null : runs.thread(root.id);
    const busy = runs.busyThread(root.id);

    const noteSig = (root.notes ?? []).map((id) => {
      const note = noteOf(id);
      return note ? [id, note.state, note.anchor, note.body] : [id, null];
    });
    const scopeKey = `${turnsOnly ? "turns" : "thread"}:${root.id}`;
    const sig = JSON.stringify([
      scopeKey,
      root.id,
      threadKey(thread),
      live?.id ?? null,
      live?.status ?? null,
      noteSig,
      reviewKey(review),
      record ?? null,
      busy,
      changeMapState(),
      ui.followSending.has(root.id),
      extrasSig(root.id),
      reviewers(),
      reviewerChoices(),
      ui.detailTab.scope === scopeKey ? ui.detailTab.key : null,
      ui.reviewPick.root === root.id ? [ui.reviewPick.open, [...ui.reviewPick.picked]] : null,
    ]);
    if (sig === ui.detailDigest) {
      for (const write of ui.streamed) write();
      return;
    }
    ui.detailDigest = sig;
    ui.streamed = [];

    const titleGroup = el("div", "runs-detail-title-group");
    titleGroup.append(statusIcon(iconKind(activeRun)), el("span", "run-id", root.id));
    const logo = agentLogoIcon(root.agent);
    if (logo) titleGroup.append(logo);
    titleGroup.append(
      el("span", "hub-pane-title", turnsOnly ? `Run · ${root.agent}` : root.agent),
      el("span", `run-entry-status tone-${statusLine(activeRun).tone}`, statusWord(activeRun)),
    );
    if (isLive(activeRun) && activeRun.startedAt) {
      const timeEl = el(
        "span",
        "meta runs-live-elapsed",
        elapsed(Date.now() / 1000 - activeRun.startedAt),
      );
      timeEl.dataset.startedAt = String(activeRun.startedAt);
      titleGroup.append(timeEl);
    }

    const actions = el("div", "runs-detail-actions");
    appendStopButton(actions, activeRun);
    if (hasBeforeSnapshot(root)) {
      const diffBtn = el("button", "button", "Walkthrough");
      diffBtn.type = "button";
      diffBtn.dataset.focusKey = `diff:${root.id}`;
      diffBtn.addEventListener("click", () => showChanges(root.id, latest.id));
      actions.append(diffBtn);
    }
    if (hasBeforeSnapshot(root) && changeMapState() === "ready") {
      const mapBtn = el("button", "button", "Change map");
      mapBtn.type = "button";
      mapBtn.dataset.focusKey = `map:${root.id}`;
      mapBtn.addEventListener("click", () => showChangeMap(root.id, latest.id));
      actions.append(mapBtn);
    }
    if (!busy && !isLive(activeRun)) {
      actions.append(makeDeleteActionButton(root.id, root.id));
    }
    detailHeader.replaceChildren(titleGroup, actions);

    const sections = [];
    appendAttentionCards(sections, live);

    const summary = summaryBox(runSummary(latest, review));
    if (latest.problem) summary.append(el("div", "hub-roster-error", latest.problem));
    sections.push(summary);

    if (!turnsOnly) {
      const bar = record ? renderThreadBar(root, latest, record, Boolean(busy)) : null;
      if (!root.review && !root.readOnly && !root.analysis && record?.mode !== "read") {
        const choices = reviewerChoices();
        const candidates = reviewCandidates(choices.reviewers, choices.enabled);
        keepPick(ui.reviewPick, root.id, candidates, choices);
        const options = { candidates, pick: ui.reviewPick, redraw: redrawDetail };
        const button = reviewButton({
          ...options,
          reviewed: Boolean(review),
          busy: Boolean(busy),
          start: (slots) => void runs.startReview(root.id, slots).finally(redrawDetail),
        });
        const actionsEl = bar?.querySelector(".runs-thread-actions");
        if (actionsEl) actionsEl.prepend(button);
        else {
          const row = el("div", "run-actions");
          const end = el("span", "run-actions-group run-actions-end");
          end.append(button);
          row.append(end);
          sections.push(row);
        }
        if (bar) sections.push(bar);
        if (ui.reviewPick.open) sections.push(reviewPicker(options));
      } else if (bar) {
        sections.push(bar);
      }

      // Quick link to the Review sub-work node when reviewed.
      if (review && !root.review) {
        const outcome = reviewOutcome(review);
        const reviewBanner = el("button", "runs-stage-card work-subwork-link");
        reviewBanner.type = "button";
        const top = el("div", "runs-stage-card-top");
        top.append(
          statusIcon(outcome.icon),
          el(
            "span",
            "runs-stage-label",
            `Peer Review · ${review.stages.length} stage${review.stages.length === 1 ? "" : "s"}`,
          ),
          el("span", `run-entry-status tone-${outcome.tone}`, outcome.label),
          el("span", "run-chevron", "›"),
        );
        reviewBanner.append(top);
        reviewBanner.addEventListener("click", () => selectKey(`thread:${root.id}:review`));
        sections.push(reviewBanner);
      }
    }

    const tabs = runTabs(root, thread, latest);
    if (ui.detailTab.scope !== scopeKey) ui.detailTab = { scope: scopeKey, key: "conversation" };
    if (!tabs.some((each) => each.key === ui.detailTab.key)) ui.detailTab.key = "conversation";
    const panel = el("div", "detail-tab-panel");
    panel.setAttribute("role", "tabpanel");
    panel.append(...tabs.find((each) => each.key === ui.detailTab.key).draw());
    sections.push(
      tabBar(tabs, ui.detailTab.key, (tabKey) => {
        ui.detailTab.key = tabKey;
        ui.detailDigest = null;
        render();
      }),
      panel,
    );

    detailBody.replaceChildren(...sections);

    if (!root.review && !root.analysis && !root.remember) {
      detailFooter.hidden = false;
      renderFollowUpFooter(root, latest, busy);
    } else {
      hideFollowUpFooter();
    }
  }

  // ---- Draft Protection & Thread PR Extras ---------------------------------------------------

  function draftHolder() {
    const pipelines = pipelineGate.pipelines();
    for (const [id, gate] of ui.gateState) {
      const waiting = pipelines.some((p) => p.id === id && p.status === "awaitingGate");
      if (waiting && (gate.extra?.trim() || gate.feedback?.trim())) {
        return { key: `pipeline:${id}:plan` };
      }
    }
    const prDraft = prReview.draftHolder(collectPrPipelines(pipelines));
    if (prDraft) {
      return { key: `pipeline:${prDraft.pipelineId}:pr-review`, ...prDraft };
    }
    const noteDraft = notesView.draftHolder();
    if (noteDraft) {
      return { key: `note:${noteDraft.noteId}` };
    }
    for (const [id, draft] of ui.followDrafts) {
      if (!draft.trim()) continue;
      if (pipelines.some((p) => p.id === id)) return { key: `pipeline:${id}` };
      if (runs.ids().includes(id) || runs.byId(id)) return { key: `thread:${id}`, runId: id };
    }
    return null;
  }

  function forgetGoneExtras(pipelines, tree) {
    const live = new Set([
      ...pipelines.map((p) => p.id),
      ...tree.allRoots.map((n) => n.meta.pipelineId ?? n.meta.threadId),
    ]);
    for (const [id, st] of ui.prExtras) {
      const busy = st.checksLoading || st.commentsLoading || st.actionBusy;
      if (!live.has(id) && !busy && !runs.byId(id)) ui.prExtras.delete(id);
    }
  }

  function extrasSig(threadId) {
    const extras = ui.prExtras.get(threadId);
    return extras
      ? [
          extras.checksOpen,
          extras.checksLoading,
          extras.checksError,
          extras.checks?.length ?? null,
          extras.commentsOpen,
          extras.commentsLoading,
          extras.commentsError,
          extras.comments?.length ?? null,
          extras.actionBusy,
        ]
      : null;
  }

  function prExtrasFor(threadId) {
    let st = ui.prExtras.get(threadId);
    if (!st) {
      st = {
        checksOpen: false,
        checksLoading: false,
        checks: null,
        checksError: null,
        commentsOpen: false,
        commentsLoading: false,
        comments: null,
        commentsError: null,
        selectedComments: new Set(),
        actionBusy: false,
      };
      ui.prExtras.set(threadId, st);
    }
    return st;
  }

  async function toggleThreadChecks(threadId, prUrl) {
    const st = prExtrasFor(threadId);
    if (st.checksOpen) {
      st.checksOpen = false;
      redrawDetail();
      return;
    }
    st.checksOpen = true;
    st.checksLoading = true;
    st.checksError = null;
    const seq = (st.checksSeq = (st.checksSeq ?? 0) + 1);
    redrawDetail();
    let checks;
    let checksError = null;
    try {
      const res = await fetch(`api/pr/checks?target=${encodeURIComponent(prUrl)}`);
      if (!res.ok) throw new Error(await res.text());
      checks = await res.json();
    } catch (error) {
      checksError = String(error?.message ?? error);
    }
    if (seq !== st.checksSeq) return;
    if (checksError === null) st.checks = checks;
    st.checksError = checksError;
    st.checksLoading = false;
    redrawDetail();
  }

  async function toggleThreadComments(threadId, prNumber) {
    const st = prExtrasFor(threadId);
    if (st.commentsOpen) {
      st.commentsOpen = false;
      redrawDetail();
      return;
    }
    st.commentsOpen = true;
    st.commentsLoading = true;
    st.commentsError = null;
    const seq = (st.commentsSeq = (st.commentsSeq ?? 0) + 1);
    redrawDetail();
    let comments;
    let commentsError = null;
    try {
      const res = await fetch(`api/pr/comments?number=${encodeURIComponent(prNumber)}`);
      if (!res.ok) throw new Error(await res.text());
      comments = await res.json();
    } catch (error) {
      commentsError = String(error?.message ?? error);
    }
    if (seq !== st.commentsSeq) return;
    if (commentsError === null) {
      st.comments = comments;
      st.selectedComments = new Set((comments ?? []).map((c) => c.id));
    }
    st.commentsError = commentsError;
    st.commentsLoading = false;
    redrawDetail();
  }

  async function busyWhile(threadId, act) {
    const st = prExtrasFor(threadId);
    if (st.actionBusy) return;
    st.actionBusy = true;
    redrawDetail();
    try {
      await act();
    } catch (error) {
      onError(String(error?.message ?? error));
    } finally {
      st.actionBusy = false;
      redrawDetail();
    }
  }

  function runThreadPrAction(threadId, route, payload, sent) {
    return busyWhile(threadId, async () => {
      await runs.post(route, payload);
      sent?.();
      runs.refreshThread(threadId);
      await runs.sync();
    });
  }

  function renderThreadBar(root, latest, record, busy) {
    const wrap = el("section", "runs-detail-section");
    const bar = el("div", "runs-thread-bar");
    const info = el("div", "runs-thread-info");
    info.append(uiIcon("branch", "hub-meta-icon"));
    info.append(el("code", "runs-branch-name", record.branch || "Thread worktree"));
    if (record.state) info.append(el("span", "meta", record.state));

    const pr = record.pullRequest;
    const prNumber = prNumberOf(pr?.url);
    const prBusy = Boolean(record.pullRequestWork && record.pullRequestWork.kind !== "failed");
    const extras = prExtrasFor(root.id);
    const actionsDisabled = busy || prBusy || extras.actionBusy;

    const safePrUrl = webUrl(pr?.url);
    if (safePrUrl) {
      const draftTag = pr.isDraft ? " · draft" : "";
      const link = el(
        "a",
        "md-link",
        `${prNumber ? `PR #${prNumber}` : "PR"} (${pr.state}${draftTag}) ↗`,
      );
      link.href = safePrUrl;
      link.rel = "noopener noreferrer";
      info.append(link);
    }

    const btns = el("div", "runs-thread-actions");
    const isReadOnly = Boolean(root.readOnly || record.mode === "read");
    if (record.state === "open" && !isReadOnly) {
      const applyBtn = el("button", "button primary", "Apply");
      applyBtn.type = "button";
      applyBtn.dataset.focusKey = `apply:${root.id}`;
      applyBtn.disabled = actionsDisabled;
      applyBtn.addEventListener(
        "click",
        () => void busyWhile(root.id, () => runs.endThread(root.id, "apply")),
      );
      btns.append(applyBtn);

      const threeWayBtn = el("button", "button", "3-Way Apply");
      threeWayBtn.type = "button";
      threeWayBtn.dataset.focusKey = `threeWay:${root.id}`;
      threeWayBtn.title = "Apply with git apply --3way to merge overlapping local edits";
      threeWayBtn.disabled = actionsDisabled;
      threeWayBtn.addEventListener(
        "click",
        () =>
          void runThreadPrAction(root.id, "api/thread/apply", {
            thread: root.id,
            threeWay: true,
          }),
      );
      btns.append(threeWayBtn);

      if (!pr) {
        const prBtn = el("button", "button", "Open PR");
        prBtn.type = "button";
        prBtn.dataset.focusKey = `pr:${root.id}`;
        prBtn.disabled = actionsDisabled;
        prBtn.addEventListener(
          "click",
          () => void busyWhile(root.id, () => runs.openPullRequest(root.id)),
        );
        btns.append(prBtn);
      } else if (pr.state === "open") {
        const ahead = Boolean(pr.lastPushed && record.tip && pr.lastPushed !== record.tip);
        const pushBtn = el(
          "button",
          ahead ? "button primary" : "button",
          ahead ? "Push Updates" : "Push PR",
        );
        pushBtn.type = "button";
        pushBtn.dataset.focusKey = `push:${root.id}`;
        pushBtn.disabled = actionsDisabled;
        pushBtn.addEventListener(
          "click",
          () => void runThreadPrAction(root.id, "api/thread/pr/push", { thread: root.id }),
        );
        btns.append(pushBtn);

        if (pr.isDraft !== false) {
          const readyBtn = el("button", "button", "Mark Ready");
          readyBtn.type = "button";
          readyBtn.dataset.focusKey = `ready:${root.id}`;
          readyBtn.disabled = actionsDisabled;
          readyBtn.addEventListener(
            "click",
            () => void runThreadPrAction(root.id, "api/thread/pr/ready", { thread: root.id }),
          );
          btns.append(readyBtn);
        }

        const mergeBtn = el("button", "button", "Merge");
        mergeBtn.type = "button";
        mergeBtn.dataset.focusKey = `merge:${root.id}`;
        mergeBtn.disabled = actionsDisabled;
        actOnSecondClick(mergeBtn, {
          arm: () => {
            mergeBtn.textContent = "Confirm Squash Merge";
          },
          disarm: () => {
            mergeBtn.textContent = "Merge";
          },
          act: () =>
            void runThreadPrAction(root.id, "api/thread/pr/merge", {
              thread: root.id,
              method: "squash",
              cleanup: true,
            }),
        });
        btns.append(mergeBtn);

        const checksBtn = el("button", "button", extras.checksOpen ? "Hide CI" : "CI Checks");
        checksBtn.type = "button";
        checksBtn.dataset.focusKey = `checks:${root.id}`;
        checksBtn.addEventListener("click", () => void toggleThreadChecks(root.id, pr.url));
        btns.append(checksBtn);

        if (prNumber) {
          const commentsBtn = el(
            "button",
            "button",
            extras.commentsOpen ? "Hide Comments" : "PR Comments",
          );
          commentsBtn.type = "button";
          commentsBtn.dataset.focusKey = `comments:${root.id}`;
          commentsBtn.addEventListener(
            "click",
            () => void toggleThreadComments(root.id, Number(prNumber)),
          );
          btns.append(commentsBtn);
        }

        const refreshPrBtn = el("button", "button", "Refresh PR");
        refreshPrBtn.type = "button";
        refreshPrBtn.dataset.focusKey = `refreshPr:${root.id}`;
        refreshPrBtn.title = "Refresh PR state and draft status from GitHub";
        refreshPrBtn.disabled = actionsDisabled;
        refreshPrBtn.addEventListener(
          "click",
          () => void runThreadPrAction(root.id, "api/thread/pr/state", { thread: root.id }),
        );
        btns.append(refreshPrBtn);
      }

      const discardLabel =
        pr && (pr.state === "merged" || pr.state === "closed") ? "Clean Up Worktree" : "Discard";
      const discardBtn = el("button", "button", discardLabel);
      discardBtn.type = "button";
      discardBtn.dataset.focusKey = `discard:${root.id}`;
      discardBtn.disabled = actionsDisabled;
      actOnSecondClick(discardBtn, {
        arm: () => {
          discardBtn.textContent = "Confirm Discard";
        },
        disarm: () => {
          discardBtn.textContent = discardLabel;
        },
        act: () => void busyWhile(root.id, () => runs.endThread(root.id, "discard")),
      });
      btns.append(discardBtn);
    }

    bar.append(info, btns);
    wrap.append(bar);

    if (record.pullRequestWork?.kind === "failed") {
      wrap.append(el("div", "hub-banner", `PR error: ${record.pullRequestWork.error}`));
    }
    const doing = pullWorkText(record.pullRequestWork);
    if (doing) wrap.append(el("div", "meta", doing));

    if (pr?.state === "open" && extras.checksOpen) {
      const ciBox = el("div", "runs-findings-list");
      if (extras.checksLoading) {
        ciBox.append(el("p", "hub-insp-hint", "Loading CI checks…"));
      } else if (extras.checksError) {
        ciBox.append(el("div", "hub-banner", `Could not load CI checks: ${extras.checksError}`));
      } else if (!extras.checks?.length) {
        ciBox.append(el("p", "hub-insp-hint", "No CI checks reported on this PR."));
      } else {
        let hasFailing = false;
        for (const chk of extras.checks) {
          if (checkTone(chk) === "failed") hasFailing = true;
          const row = el("div", "runs-check-row");
          row.append(
            el(
              "span",
              `tool-state ${checkTone(chk)}`,
              checkTone(chk) === "done" ? "✓" : checkTone(chk) === "failed" ? "✗" : "·",
            ),
            el("code", "runs-check-cmd", chk.name || "check"),
            el("span", "meta", chk.conclusion || chk.status || "PENDING"),
          );
          ciBox.append(row);
        }
        if (hasFailing) {
          const fixBtn = el("button", "button primary", "Fix Failing CI with Agent");
          fixBtn.type = "button";
          fixBtn.disabled = actionsDisabled;
          fixBtn.addEventListener(
            "click",
            () =>
              void runThreadPrAction(root.id, "api/thread/fix-ci", {
                thread: root.id,
                latestRun: latest.id,
              }),
          );
          ciBox.append(fixBtn);
        }
      }
      wrap.append(ciBox);
    }

    if (pr?.state === "open" && extras.commentsOpen) {
      const cBox = el("div", "runs-findings-list");
      if (extras.commentsLoading) {
        cBox.append(el("p", "hub-insp-hint", "Loading PR review comments…"));
      } else if (extras.commentsError) {
        cBox.append(el("div", "hub-banner", `Could not load PR comments: ${extras.commentsError}`));
      } else if (!extras.comments?.length) {
        cBox.append(el("p", "hub-insp-hint", "No review comments on this PR."));
      } else {
        const chosenComments = () =>
          extras.comments.filter((c) => extras.selectedComments.has(c.id));
        const anyChosen = () => chosenComments().length > 0;
        const addrBtn = el("button", "button primary", "Address Selected Comments with Agent");
        addrBtn.type = "button";
        addrBtn.disabled = actionsDisabled || !anyChosen();
        addrBtn.addEventListener("click", () => {
          const chosen = chosenComments();
          if (chosen.length === 0) return;
          void runThreadPrAction(
            root.id,
            "api/thread/address-comments",
            { latestRun: latest.id, comments: chosen },
            () => extras.selectedComments.clear(),
          );
        });
        for (const c of extras.comments) {
          const row = el("div", "proposal-item");
          const cb = postilCheckbox({
            checked: extras.selectedComments.has(c.id),
            ariaLabel: `Select comment by ${c.author || "reviewer"}`,
            onChange: (checked) => {
              if (checked) extras.selectedComments.add(c.id);
              else extras.selectedComments.delete(c.id);
              addrBtn.disabled = actionsDisabled || !anyChosen();
            },
          });
          const where = c.path
            ? `${c.path}${c.line ? `:${c.line}` : ""}${c.outdated ? " (outdated)" : c.before ? " (before the change)" : ""}`
            : "General";
          const infoEl = el("div", "proposal-text");
          infoEl.append(
            el("div", "proposal-title", `@${c.author || "reviewer"} · ${where}`),
            markdownView(c.body, "md-small"),
          );
          row.append(cb, infoEl);
          cBox.append(row);
        }
        cBox.append(addrBtn);
      }
      wrap.append(cBox);
    }

    return wrap;
  }

  function runTabs(root, thread, latest) {
    const newestFirst = thread.map((turn, index) => ({ turn, index })).reverse();
    const tabs = [
      {
        key: "conversation",
        label: "Conversation",
        draw: () =>
          newestFirst.map(({ turn, index }) =>
            renderTurnSection(turn, index, turn === latest, "conversation"),
          ),
      },
    ];
    const toolCount = thread.reduce(
      (sum, turn) =>
        sum + foldRun(turn.entries).items.filter((item) => item.type === "tool").length,
      0,
    );
    if (toolCount) {
      tabs.push({
        key: "steps",
        label: "Steps",
        count: toolCount,
        draw: () =>
          thread.flatMap((turn, index) =>
            foldRun(turn.entries).items.some((item) => item.type === "tool")
              ? [renderTurnSection(turn, index, turn === latest, "steps")]
              : [],
          ),
      });
    }
    const hasChecks = thread.some((turn) => Boolean(reportOf(turn)?.report?.checks?.length));
    if (hasChecks) {
      tabs.push({
        key: "checks",
        label: "Checks",
        draw: () => thread.map((turn) => checksList(turn, thread.length > 1)).filter(Boolean),
      });
    }
    const hasNotes = Boolean(root.notes?.length);
    const hasPlan = Boolean(foldRun(latest.entries).plan?.length);
    const hasPrompt = Boolean(root.prompt);
    if (hasNotes || hasPlan || hasPrompt) {
      tabs.push({
        key: "context",
        label: "Context",
        count: root.notes?.length ?? 0,
        draw: () => {
          const out = [notesList(root, latest, `thread:${root.id}`), planList(latest)].filter(
            Boolean,
          );
          if (root.prompt) {
            const pSec = el("section", "runs-detail-section");
            const pCard = el("div", "hub-insp-desc hub-prose");
            fillMarkdown(pCard, root.prompt);
            pSec.append(el("div", "hub-subhead", "Prompt"), pCard);
            out.push(pSec);
          }
          return out;
        },
      });
    }
    return tabs;
  }

  function notesList(root, latest, parentKey) {
    if (!root.notes?.length) return null;
    const notesSec = el("section", "runs-detail-section");
    notesSec.append(el("div", "hub-subhead", `Notes (${root.notes.length})`));
    const row = el("div", "runs-notes-row");
    for (const id of root.notes) {
      const note = noteOf(id);
      const btn = el("button", "runs-note-chip");
      btn.type = "button";
      if (note) {
        const st = noteStatus(note, latest);
        btn.append(
          statusIcon(st.kind),
          el("span", "run-id", id),
          el("span", "runs-note-place", shortPlace(note)),
        );
        btn.title = note.body;
        btn.addEventListener("click", () => selectNote(id, parentKey));
      } else {
        btn.disabled = true;
        btn.append(el("span", "run-id", id), el("span", "runs-note-place", "Deleted"));
      }
      row.append(btn);
    }
    notesSec.append(row);
    return notesSec;
  }

  function planList(latest) {
    const { plan } = foldRun(latest.entries);
    if (!plan?.length) return null;
    const progress = planProgress(latest);
    const planSec = el("section", "runs-detail-section");
    planSec.append(
      el("div", "hub-subhead", progress ? `Plan (${progress.done}/${progress.total})` : "Plan"),
    );
    const list = el("div", "runs-plan-list");
    for (const step of plan) {
      const item = el("div", `runs-plan-step status-${step.status}`);
      const icon =
        step.status === "completed"
          ? "resolved"
          : step.status === "in_progress"
            ? "working"
            : "pending";
      item.append(statusIcon(icon), fillInlineMarkdown(el("span"), step.content));
      list.append(item);
    }
    planSec.append(list);
    return planSec;
  }

  function checksList(turn, labelled) {
    const report = reportOf(turn)?.report;
    if (!report?.checks?.length) return null;
    const checks = evidence(report, foldRun(turn.entries).items);
    const checksSec = el("section", "runs-detail-section");
    const of = labelled ? ` · ${turn.id}` : "";
    checksSec.append(el("div", "hub-subhead", `Checks${of} (${checks.length})`));
    const list = el("div", "runs-checks-list");
    for (const check of checks) {
      const row = el("div", "runs-check-row");
      row.append(
        el("span", `tool-state ${check.state}`, CHECK_MARKS[check.state] ?? "·"),
        el("code", "runs-check-cmd", check.command),
        el("span", "meta", CHECK_WORDS[check.state] ?? check.state),
      );
      list.append(row);
    }
    checksSec.append(list);
    return checksSec;
  }

  function renderTurnSection(turn, index, summed, tab) {
    const sec = el("section", "runs-detail-section runs-turn-section");
    const head = el("div", "runs-turn-head");
    head.append(
      statusIcon(iconKind(turn)),
      el(
        "span",
        "hub-subhead",
        index === 0 ? `Turn 1 · ${turn.id}` : `Follow-up ${index} · ${turn.id}`,
      ),
      el("span", `run-entry-status tone-${statusLine(turn).tone}`, statusWord(turn)),
    );
    sec.append(head);

    if (tab === "conversation") {
      if (turn.followUp?.text) {
        const promptCard = el("div", "work-prose-card hub-prose runs-followup-prompt");
        fillMarkdown(promptCard, turn.followUp.text);
        sec.append(promptCard);
      }
      let reply = replyShown(turn);
      const live = isLive(turn);
      const registerStream = (node, placeholder) => {
        if (!live) return;
        let current = node;
        let raf = null;
        ui.streamed.push(() => {
          const now = replyShown(runs.byId(turn.id) ?? turn);
          if (now === reply) return;
          reply = now;
          if (!reply?.trim()) return;
          if (raf !== null) return;
          raf = requestAnimationFrame(() => {
            raf = null;
            if (!current.isConnected) return;
            if (placeholder) {
              const prose = el("div", "work-prose-card hub-prose run-message runs-turn-reply");
              current.replaceWith(prose);
              current = prose;
              placeholder = false;
            }
            fillMarkdown(current, reply);
          });
        });
      };
      if (reply?.trim()) {
        const prose = el("div", "work-prose-card hub-prose run-message runs-turn-reply");
        fillMarkdown(prose, reply);
        registerStream(prose, false);
        sec.append(prose);
      } else if (turn.problem && !summed) {
        sec.append(el("div", "hub-roster-error", turn.problem));
      } else if (live) {
        const waiting = el("div", "meta", "Working: Steps shows what it does.");
        registerStream(waiting, true);
        sec.append(waiting);
      }
      return sec;
    }

    const live = isLive(turn);
    const tools = foldRun(turn.entries).items.filter((item) => item.type === "tool");
    if (tools.length > 0) {
      const toolList = el("div", "runs-tool-list");
      const maxShown = 24;
      const visibleTools = tools.length > maxShown ? tools.slice(-maxShown) : tools;
      if (tools.length > maxShown) {
        const more = el(
          "button",
          "runs-more-tools",
          `Show all ${tools.length} steps in full dialog…`,
        );
        more.type = "button";
        more.addEventListener("click", () => runs.openRun(turn.id));
        toolList.append(more);
      }
      for (const item of visibleTools) {
        const rowData = toolRow(item, live);
        const btn = el("button", "runs-tool-row");
        btn.type = "button";
        btn.append(
          el("span", `tool-state ${rowData.state}`, toolMark(rowData)),
          el("span", "runs-tool-verb", rowData.verb),
          el("span", "runs-tool-target", rowData.target),
        );
        btn.addEventListener("click", () => runs.openStep(turn.id, stepKey(item)));
        toolList.append(btn);
      }
      sec.append(toolList);
    }
    return sec;
  }

  function renderFollowUpFooter(root, latest, busy) {
    const { detailFooter } = ui.dom;
    const sending = ui.followSending.has(root.id);
    if (!ui.followBox || ui.followBox.rootId !== root.id) {
      const form = el("form", "runs-followup-form");
      const textarea = el("textarea", "field runs-followup-input");
      textarea.rows = 2;
      textarea.value = ui.followDrafts.get(root.id) ?? "";
      const submitBtn = el("button", "button primary", "Send follow-up");
      submitBtn.type = "submit";
      const box = {
        rootId: root.id,
        latestId: latest.id,
        busy: Boolean(busy),
        form,
        textarea,
        submitBtn,
      };
      textarea.addEventListener("input", () => {
        ui.followDrafts.set(root.id, textarea.value);
        submitBtn.disabled = box.busy || ui.followSending.has(root.id) || !textarea.value.trim();
      });
      textarea.addEventListener("keydown", (event) => {
        if (isComposing(event)) return;
        if (event.key === "Enter" && event.metaKey) {
          event.preventDefault();
          form.requestSubmit();
        }
      });
      form.addEventListener("submit", async (event) => {
        event.preventDefault();
        const body = (ui.followDrafts.get(root.id) ?? "").trim();
        if (!body || box.busy || ui.followSending.has(root.id)) return;
        ui.followSending.add(root.id);
        redrawDetail();
        try {
          await runs.post("api/run/follow", { of: box.latestId, text: body });
          ui.followDrafts.delete(root.id);
          textarea.value = "";
        } catch (error) {
          onError(String(error?.message ?? error));
        } finally {
          ui.followSending.delete(root.id);
          redrawDetail();
        }
      });
      form.append(textarea, submitBtn);
      ui.followBox = box;
      detailFooter.replaceChildren(form);
    }
    const box = ui.followBox;
    box.latestId = latest.id;
    box.busy = Boolean(busy);
    box.textarea.placeholder = busy || `Send a follow-up to ${root.agent} (${root.id})…`;
    box.textarea.disabled = Boolean(busy) || sending;
    box.submitBtn.textContent = sending ? "Sending…" : "Send follow-up";
    box.submitBtn.disabled = Boolean(busy) || sending || !box.textarea.value.trim();
  }

  // ---- Selection Helpers ---------------------------------------------------------------------

  function clearFiltersForSelection() {
    ui.filter = "all";
    ui.query = "";
    if (ui.dom) ui.dom.searchInput.value = "";
    syncFilterButtons();
  }

  function selectKey(key) {
    notesView.clearUnchangedEdit(key?.startsWith("note:") ? key.slice(5) : null);
    clearFiltersForSelection();
    ui.selectedKey = key;
    ui.detailDigest = null;
    render();
  }

  function selectNote(noteId, parentKey = "open-notes") {
    ui.noteParentKey = parentKey || "open-notes";
    selectKey(`note:${noteId}`);
  }

  // Locates any run id anywhere in the Work Tree (preferring leaf stage/turn nodes over parent
  // container groups) and selects that exact node inline.
  function selectRun(runId) {
    runs.want(runId);
    const { tree } = gatherData({ everything: true });
    const search = (nodes) => {
      for (const n of nodes) {
        if (n.children?.length) {
          const hit = search(n.children);
          if (hit) return hit;
        }
        if (n.meta?.runId === runId) return n.key;
        if (n.kind === "thread" && n.meta?.threadId === runId) return n.key;
      }
      return null;
    };
    const matched = search(tree.allRoots) ?? `thread:${runId}`;
    selectKey(matched);
  }

  function badgeState() {
    if (cachedBadgeSnapshot) {
      const snap = cachedBadgeSnapshot;
      cachedBadgeSnapshot = null;
      return snap;
    }
    return workBadgeState({
      pipelines: pipelineGate.pipelines(),
      liveRuns: runs.liveRuns(),
      notes: state.notes ?? [],
    });
  }

  return {
    show() {
      ui.shown = true;
      viewEl.hidden = false;
      document.body.classList.add("runs-mode");
      ensureShell();
      render();
    },
    hide() {
      ui.shown = false;
      viewEl.hidden = true;
      document.body.classList.remove("runs-mode");
      syncClock(false);
      onListChange();
    },
    isShown: () => ui.shown,
    inboxData,
    selectKey,
    selectNode(node) {
      if (node?.key) selectKey(node.key);
    },
    selectPipeline(id) {
      selectKey(`pipeline:${id}`);
    },
    selectPrReview(id) {
      selectKey(`pipeline:${id}:pr-review`);
    },
    selectRun,
    selectNote,
    deleteWorkItem,
    clearDoneWork,
    hasDraft: () => draftHolder() !== null,
    revealDraft() {
      const holder = draftHolder();
      if (!holder) return;
      if (holder.runId) runs.want(holder.runId);
      if (holder.diffOf !== undefined && holder.pipelineId) {
        prReview.openDiffFor(holder.pipelineId, holder.diffOf);
      }
      ui.selectedKey = holder.key;
      ui.detailDigest = null;
      if (ui.shown) render();
    },
    render,
    badgeState,
  };
}
