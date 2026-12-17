// The embedded Work workbench: renders inline inside the Unified Hub's right column. Handles
// pipelines (Plan & Gate, Run/Audit, Review, PR Review & Submit), note/ask threads (Turns,
// Follow-ups, Peer Reviews + reviewer stages), individual stage/turn run logs inline, and Open
// Margin Notes without a second sidebar or forced modals.

import {
  filterPill,
  keepPick,
  lifecycleStepper,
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
import { fillInlineMarkdown, fillMarkdown, markdownView } from "./markdown-view.js";
import { shortPlace } from "./note-place.js";
import { notesPanel } from "./notes-panel.js";
import { prReviewPanel } from "./pr-review-panel.js";
import { keptQuestion } from "./question-form.js";
import { collectPrPipelines } from "./reviews-overview.js";
import { MAX_LIVE } from "./run-store.js";
import {
  elapsed,
  foldRun,
  hasBeforeSnapshot,
  iconKind,
  isLive,
  openPermission,
  statusLine,
  statusWord,
} from "./run.js";
import { checkTone, pipelineStatusLabel, prNumberOf, pullWorkText } from "./runs-overview.js";
import { buildFindingsSectionView, formatFindingsFixPrompt } from "./runs-view-findings.js";
import {
  buildChecksList,
  buildPlanList,
  buildTurnSection,
  formatClearDoneToast,
  formatFreedBytes,
} from "./runs-view-turns.js";
import { reviewCandidates } from "./settings.js";
import {
  lifecycleSummary,
  noteStatus,
  prLiveRunKey,
  reportOf,
  reviewKey,
  reviewOf,
  reviewOutcome,
  runSummary,
  stageReason,
  threadKey,
  threadOf,
} from "./status.js";
import {
  ancestorsOf,
  buildWorkTree,
  findTreeNode,
  pipelineTailId,
  workBadgeState,
} from "./work-tree.js";

const STAGE_TO_STATUS_ICON = {
  completed: "resolved",
  running: "working",
  failed: "failed",
  skipped: "silent",
  pending: "pending",
};

const FILTERS = [
  { id: "all", label: "All" },
  { id: "attention", label: "Needs you" },
  { id: "live", label: "Working" },
  { id: "openPrs", label: "Open PRs" },
  { id: "pipelines", label: "Pipelines" },
  { id: "reviews", label: "Reviews" },
  { id: "failed", label: "Failed" },
];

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
  onPostAndFixPr = null,
  openHub,
  openWorkspace,
  repoRoot,
  hubPrOf,
  onError,
  onListChange = () => {},
  onWorkDeleted = null,
}) {
  const ui = {
    shown: false,
    // Non-null when `ui.dom.shell` is mounted inside the Unified Hub's Right Stage Workbench
    // rather than `#runs-view`.
    embeddedHost: null,
    // Root key & preferred PR tab requested by the Hub embed; intra-workbench drill-downs
    // (`note:N1`, `pipeline:R10:stage:0`, tab switches) stay intact until these change.
    embeddedRootKey: null,
    embeddedPrViewTab: null,
    // Preserves standalone Work mode's selected key across temporary Hub embeds.
    savedStandaloneKey: null,
    filter: "all",
    query: "",
    // Canonical tree key (`pipeline:R10`, `thread:R12:review`, `note:N1`, etc.) of the selected
    // node.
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
    prViewTab: new Map(),
    applyConflict: new Map(),
    threadOverflowOpen: new Set(),
    activePermissionRunId: null,
    findingSelection: new Map(),
    fixingFindings: new Set(),
    embeddedSubKeyByRoot: new Map(),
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
      pruneWorkItemUi(id);
      await Promise.all([runs.reload(), pipelineGate.sync()]);
      onListChange();
      onWorkDeleted?.();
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
      onWorkDeleted?.();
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
    onPostAndFixPr,
    hubPrOf,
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
    // Mount Work Tree filters and search directly inside the left rail above `#inbox` so
    // they visually own the tree they filter and never eat vertical space in the detail pane.
    const filterControls = el("div", "inbox-controls");
    const searchRow = el("div", "inbox-search-row");
    const searchInput = searchBox({
      placeholder: "Filter work, runs, PRs…",
      label: "Filter work tree",
      onQuery: (query) => {
        ui.query = query;
        render();
      },
    });
    const refreshBtn = el("button", "icon-button inbox-refresh-btn");
    refreshBtn.type = "button";
    refreshBtn.title = "Refresh work, runs, and pipelines";
    refreshBtn.setAttribute("aria-label", "Refresh work, runs, and pipelines");
    refreshBtn.append(uiIcon("refresh"));
    refreshBtn.addEventListener("click", () => {
      void Promise.all([runs.sync(), pipelineGate.sync()]);
    });
    searchRow.append(searchInput, refreshBtn);

    const filterTabs = el("div", "inbox-filter-tabs");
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
    filterControls.append(searchRow, filterTabs);

    const detailPane = el("section", "pane runs-detail-pane");
    const breadcrumbs = el("nav", "work-breadcrumbs");
    breadcrumbs.setAttribute("aria-label", "Breadcrumb");
    breadcrumbs.hidden = true;
    const detailHeader = el("header", "pane-header runs-detail-header");
    detailHeader.setAttribute("data-drag", "");
    const detailBody = el("div", "runs-detail-body");
    const detailFooter = el("footer", "runs-detail-footer");
    detailFooter.hidden = true;
    // Follow-up composer lives at the bottom of the detail pane so status and output lead.
    detailPane.append(breadcrumbs, detailHeader, detailBody, detailFooter);

    shell.append(detailPane);
    (ui.embeddedHost ?? viewEl).replaceChildren(shell);

    ui.dom = {
      shell,
      filterControls,
      filterButtons,
      searchInput,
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
      threadOf: (id) => runs.thread(id),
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

  function isRendered() {
    return ui.shown || ui.embeddedHost !== null;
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
    // When embedded inside the Unified Hub's workbench for a specific item/stage, fall back to
    // its mounted root key if a remembered sub-node disappeared, never to an unrelated item.
    if (ui.embeddedHost) {
      if (ui.embeddedRootKey && findTreeNode(tree, ui.embeddedRootKey)) {
        return ui.embeddedRootKey;
      }
      return null;
    }
    if (tree.needsYou.length > 0) return tree.needsYou[0].key;
    if (tree.working.length > 0) return tree.working[0].key;
    if (tree.openPrs?.length > 0) return tree.openPrs[0].key;
    if (tree.done.length > 0) return tree.done[0].key;
    if (tree.openNotes) return tree.openNotes.key;
    return null;
  }

  function render({ notifyInbox = true } = {}) {
    cachedInboxSnapshot = null;
    cachedBadgeSnapshot = null;
    if (!isRendered()) return;
    ensureShell();
    const embedded = ui.embeddedHost !== null;
    const { pipelines, liveRuns, knownViews, notes, tree } = gatherData({
      everything: true,
      filter: embedded ? "all" : ui.filter,
      query: embedded ? "" : ui.query,
    });
    forgetGoneExtras(pipelines, tree);
    prReview.forgetGonePrs(collectPrPipelines(pipelines));

    ui.selectedKey = resolveSelectedKey(tree, notes);
    loadRunsForSelection(tree, ui.selectedKey);

    if (!embedded) {
      cachedInboxSnapshot = { tree, selectedKey: ui.selectedKey, everything: true };
    }
    cachedBadgeSnapshot = workBadgeState({
      pipelines,
      liveRuns,
      notes,
      liveThread: (id) => runs.liveThread(id),
    });

    if (!embedded) renderFilterCounts(tree.counts);
    if (notifyInbox) onListChange();

    const moved = ui.selectedKey !== ui.shownKey;
    ui.shownKey = ui.selectedKey;
    keepFocus(ui.embeddedHost ?? viewEl, () =>
      renderDetailPane(tree, pipelines, liveRuns, knownViews, notes),
    );
    if (moved) ui.dom.detailBody.scrollTop = 0;
    syncClock(liveRuns.length > 0);
  }

  function syncClock(hasLive) {
    if (!hasLive || !isRendered()) {
      clearInterval(ui.clock);
      ui.clock = null;
      return;
    }
    if (!ui.clock) {
      ui.clock = setInterval(() => {
        if (!isRendered() || document.hidden) return;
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
      live: counts.live > 0 ? `${counts.live}/${MAX_LIVE}` : "",
      attention: count(counts.attention),
      openPrs: count(counts.openPrs),
      pipelines: count(counts.pipelines),
      reviews: count(counts.reviews),
      failed: count(counts.failed),
    };
    for (const [id, btn] of ui.dom.filterButtons) {
      btn.querySelector(".runs-filter-count").textContent = labels[id] ?? "";
      btn.classList.toggle("tone-attention", id === "attention" && counts.attention > 0);
      btn.hidden = id === "failed" && counts.failed === 0 && ui.filter !== "failed";
    }
  }

  function inboxData() {
    if (cachedInboxSnapshot) {
      const snap = cachedInboxSnapshot;
      cachedInboxSnapshot = null;
      return { ...snap, controls: ui.shown ? (ui.dom?.filterControls ?? null) : null };
    }
    const { tree } = gatherData({
      everything: ui.shown,
      filter: ui.shown ? ui.filter : "all",
      query: ui.shown ? ui.query : "",
    });
    return {
      tree,
      selectedKey: ui.shown ? ui.selectedKey : null,
      everything: ui.shown,
      controls: ui.shown ? (ui.dom?.filterControls ?? null) : null,
    };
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
    ui.activePermissionRunId = null;
    const key = ui.selectedKey;
    renderBreadcrumbs(tree, key);

    if (!key) {
      if (ui.embeddedHost) {
        const emptySig = "embedded-empty";
        if (ui.detailDigest === emptySig) return;
        ui.detailDigest = emptySig;
        ui.streamed = [];
        detailHeader.replaceChildren(el("span", "hub-pane-title", "Workbench"));
        hideFollowUpFooter();
        const empty = el("div", "runs-detail-empty");
        empty.append(el("p", "", "This work item is no longer active in the current repository."));
        detailBody.replaceChildren(empty);
        return;
      }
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
    return buildFindingsSectionView(findings, {
      scopeKey,
      allowCreateNote,
      fixTarget,
      selectionMap: ui.findingSelection,
      fixingFindings: ui.fixingFindings,
      redrawDetail,
      sendFindingsForFix,
      openFile,
      openMemory,
      createNoteFromFinding,
      onError,
    });
  }

  function buildStageStepper(pipeline, stages) {
    const strip = el("div", "runs-stage-stepper");
    for (const stage of stages) {
      const pill = el("button", `runs-stage-pill stage-${stage.status}`);
      pill.type = "button";
      pill.disabled = !stage.runId;
      pill.title = `${stage.index + 1}. ${stage.label} (${stage.agent}${stage.model ? ` · ${stage.model}` : ""}) — ${stage.status}`;
      pill.append(
        statusIcon(STAGE_TO_STATUS_ICON[stage.status] ?? "pending"),
        el("span", "runs-stage-pill-label", `${stage.index + 1}. ${stage.label}`),
      );
      if (stage.runId) {
        pill.addEventListener("click", () =>
          selectKey(`pipeline:${pipeline.id}:stage:${stage.index}`),
        );
      }
      strip.append(pill);
    }
    return strip;
  }

  function activeLiveRunForPipeline(pipeline) {
    for (const st of [...(pipeline.stages ?? [])].reverse()) {
      if (!st.runId) continue;
      const view = runs.byId(st.runId);
      if (view && isLive(view)) return view;
    }
    const followUpLive = runs.liveRuns().find((r) => runs.liveThread(r.id) === pipeline.id);
    if (followUpLive) return followUpLive;
    const rootView = runs.byId(pipeline.id);
    return rootView && isLive(rootView) ? rootView : null;
  }

  function lifecycleHubContext(pipeline, record) {
    const prUrl = record?.pullRequest?.url ?? "";
    const urlMatch = /\/pull\/(\d+)/.exec(prUrl);
    const prNum = urlMatch
      ? Number(urlMatch[1])
      : pipeline.kind === "pullRequest"
        ? pipeline.number
        : null;
    const hubItem = prNum && hubPrOf ? hubPrOf(prNum) : null;
    const loadedChecks = ui.prExtras.get(pipeline.id)?.checks ?? null;
    if (!hubItem && !loadedChecks) return null;
    return {
      mergeable: hubItem?.mergeable ?? null,
      reviewDecision: hubItem?.reviewDecision ?? null,
      checksState: hubItem?.checksState ?? null,
      checks: loadedChecks ?? hubItem?.checks ?? [],
    };
  }

  function renderReadOnlyPrDetail(pipeline) {
    const { detailHeader, detailBody } = ui.dom;
    hideFollowUpFooter();
    const activeTab = ui.prViewTab.get(pipeline.id) ?? "review";
    const isAuditTab = activeTab === "audit";
    const liveRun = activeLiveRunForPipeline(pipeline);
    ui.activePermissionRunId = liveRun?.id ?? null;
    const isEmbedded = Boolean(ui.embeddedHost);
    const prRecord = isAuditTab && !isEmbedded ? runs.thread(pipeline.id) : null;
    const hubCtx = isAuditTab && !isEmbedded ? lifecycleHubContext(pipeline, prRecord) : null;
    const busy = Boolean(runs.busyThread(pipeline.id) || pipeline.status === "running");
    const sig = JSON.stringify([
      prReview.signatureFor(pipeline, { activeTab }),
      prLiveRunKey(liveRun, { includeActivity: isAuditTab && !isEmbedded }),
      isEmbedded ? null : prRecord,
      isEmbedded ? null : hubCtx,
      busy,
      isEmbedded,
    ]);
    if (sig === ui.detailDigest) return;
    ui.detailDigest = sig;
    ui.streamed = [];

    const extraActions = [];
    if (liveRun) {
      const stopWrap = document.createDocumentFragment();
      appendStopButton(stopWrap, liveRun);
      if (stopWrap.firstChild) extraActions.push(stopWrap.firstChild);
    }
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
      extraActions.push(retryBtn);
    }
    if (!busy && pipeline.status !== "running") {
      extraActions.push(
        makeDeleteActionButton(pipeline.id, `PR #${pipeline.number}: ${pipeline.title}`),
      );
    }

    const auditSections = [];
    if (isAuditTab) {
      const failed = pipeline.stages?.find((stage) => stage.status === "failed");
      if (liveRun) appendAttentionCards(auditSections, liveRun);
      if (!isEmbedded) {
        const summary = lifecycleStepper(
          lifecycleSummary(pipeline, { thread: prRecord, liveRun, hubItem: hubCtx }),
        );
        if (failed?.error) summary.append(el("div", "hub-roster-error", failed.error));
        auditSections.push(summary);
      } else if (failed?.error) {
        auditSections.push(el("div", "hub-banner tone-error", failed.error));
      }
      const stagesSec = el("section", "runs-detail-section");
      stagesSec.append(
        el("div", "hub-subhead", `Audit Stages (${pipeline.stages?.length ?? 0})`),
        buildStageCards(pipeline, pipeline.stages ?? [], failed),
      );
      auditSections.push(stagesSec);
    }

    const built = prReview.build(pipeline, {
      activeTab,
      onTabChange: (tab) => {
        ui.prViewTab.set(pipeline.id, tab);
        ui.detailDigest = null;
        render();
      },
      auditSections,
      extraActions,
    });
    const sections = [...built.sections];
    if (activeTab === "review" && liveRun) {
      const attn = [];
      appendAttentionCards(attn, liveRun);
      if (attn.length) sections.unshift(...attn);
    }
    detailHeader.replaceChildren(built.titleGroup, built.actions);
    detailBody.replaceChildren(...sections);
  }

  function renderPipelineDetail(pipeline, knownViews = []) {
    const isReadOnlyPr = pipeline.kind === "pullRequest" && !pipeline.writablePr;
    if (isReadOnlyPr) {
      renderReadOnlyPrDetail(pipeline);
      return;
    }

    const { detailHeader, detailBody, detailFooter } = ui.dom;
    const record = runs.thread(pipeline.id);
    const liveRun = activeLiveRunForPipeline(pipeline);
    ui.activePermissionRunId = liveRun?.id ?? null;
    const busyReason =
      runs.busyThread(pipeline.id) ||
      (pipeline.status === "running" ? "Pipeline is running…" : null);
    const busy = Boolean(busyReason);
    // Prefer the implementer stage for follow-ups instead of a review judge stage.
    const tailId = pipelineTailId(pipeline);
    const tailChain = knownViews.length ? threadOf(tailId, knownViews) : [];
    const followUpTurns = tailChain.slice(1);
    const root = runs.byId(pipeline.id) ?? {
      id: pipeline.id,
      agent: pipeline.stages?.[0]?.agent ?? "agent",
      readOnly: record?.mode === "read",
    };
    const latest = tailChain.at(-1) ?? runs.byId(tailId) ?? root;
    const postFixReview = reviewOf(root.id, knownViews);
    const isEmbedded = Boolean(ui.embeddedHost);
    const hubCtx = isEmbedded ? null : lifecycleHubContext(pipeline, record);
    const failed = pipeline.stages?.find((stage) => stage.status === "failed");
    const liveStageRun =
      liveRun && !followUpTurns.some((t) => t.id === liveRun.id) ? liveRun : null;
    const inlineRun =
      isEmbedded && liveStageRun
        ? liveStageRun
        : isEmbedded &&
            (pipeline.status === "failed" || pipeline.status === "stopped") &&
            failed?.runId
          ? runs.byId(failed.runId)
          : null;
    const inlineScopeKey = inlineRun ? `pipeline-inline:${pipeline.id}:${inlineRun.id}` : null;
    const inlineTabs = inlineRun ? singleRunTabs(inlineRun, `pipeline:${pipeline.id}`) : null;
    if (inlineScopeKey && inlineTabs) {
      if (ui.detailTab.scope !== inlineScopeKey) {
        ui.detailTab = { scope: inlineScopeKey, key: "conversation" };
      }
      if (!inlineTabs.some((t) => t.key === ui.detailTab.key)) {
        ui.detailTab.key = "conversation";
      }
    }
    const sig = JSON.stringify([
      "pipeline",
      isEmbedded,
      pipeline.id,
      pipeline.status,
      pipeline.stages,
      pipeline.plan,
      pipeline.planJudge,
      pipeline.decision ?? null,
      pipeline.findings,
      pipeline.prReviewSubmitted,
      ui.gateBusy,
      record,
      hubCtx,
      busyReason,
      liveRun ? threadKey([liveRun]) : null,
      inlineRun ? threadKey([inlineRun]) : null,
      inlineScopeKey ? ui.detailTab.key : null,
      latest?.id ?? null,
      followUpTurns.length ? threadKey(followUpTurns) : null,
      reviewKey(postFixReview),
      reviewers(),
      reviewerChoices(),
      ui.reviewPick.root === root.id
        ? [
            ui.reviewPick.open,
            Boolean(ui.reviewPick.starting && ui.reviewPick.startingRoot === root.id),
            [...ui.reviewPick.picked],
          ]
        : null,
      extrasSig(pipeline.id),
      ui.applyConflict.get(pipeline.id) ?? null,
      ui.threadOverflowOpen.has(pipeline.id),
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
    if (liveRun) {
      appendStopButton(actions, liveRun);
    }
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
      const toId = pipelineChangesToId(pipeline, followUpTurns, postFixReview);
      const diffBtn = el("button", "button", "Changes");
      diffBtn.type = "button";
      diffBtn.addEventListener("click", () => showChanges(pipeline.implementRunId, toId));
      actions.append(diffBtn);
    }
    if (!busy && pipeline.status !== "running" && pipeline.status !== "awaitingGate") {
      actions.append(makeDeleteActionButton(pipeline.id, `${kindWord}: ${pipeline.title}`));
    }
    detailHeader.replaceChildren(titleGroup, actions);

    const canFollowUp =
      record &&
      record.mode !== "read" &&
      (record.state === "open" || record.state === "evicted") &&
      (pipeline.status === "completed" || pipeline.status === "needsDecision");
    if (canFollowUp) {
      detailFooter.hidden = false;
      renderFollowUpFooter(root, latest, busyReason);
    } else {
      hideFollowUpFooter();
      if (record) ui.followDrafts.delete(root.id);
    }

    const sections = [];
    if (liveRun) appendAttentionCards(sections, liveRun);

    if (pipeline.status === "awaitingGate") {
      // Surface the Plan Approval Gate immediately above the fold, with a compact 1-line
      // stage stepper and ZERO git/apply buttons on the pre-code worktree.
      if (pipeline.stages?.length) {
        sections.push(buildStageStepper(pipeline, pipeline.stages));
      }
      sections.push(renderInlinePlanGate(pipeline));
      detailBody.replaceChildren(...sections);
      return;
    }

    if (pipeline.status === "needsDecision" && pipeline.decision) {
      sections.push(buildDecisionSection(pipeline.decision));
    }

    // When embedded inside the Unified Hub, the vertical timeline column already communicates
    // lifecycle progress — never render a duplicate horizontal lifecycle stepper inside the
    // right workbench.
    if (!isEmbedded) {
      const summary = lifecycleStepper(
        lifecycleSummary(pipeline, { thread: record, liveRun, postFixReview, hubItem: hubCtx }),
      );
      if (failed?.error) summary.append(el("div", "hub-roster-error", failed.error));
      sections.push(summary);
    } else if (failed?.error) {
      sections.push(el("div", "hub-banner tone-error", failed.error));
    }

    if (isEmbedded && pipeline.stages?.length) {
      const stagesSec = el("section", "runs-detail-section");
      stagesSec.append(buildStageStepper(pipeline, pipeline.stages));
      sections.push(stagesSec);
    }

    if (record && record.mode !== "read" && pipeline.implementRunId) {
      const canFinalReview =
        pipeline.status === "completed" &&
        (pipeline.kind === "issue" || Boolean(pipeline.writablePr));
      let reviewControl = null;
      let reviewPickerOpts = null;
      if (canFinalReview) {
        const choices = reviewerChoices();
        const candidates = reviewCandidates(choices.reviewers, choices.enabled);
        keepPick(ui.reviewPick, root.id, candidates, choices);
        reviewPickerOpts = { candidates, pick: ui.reviewPick, redraw: redrawDetail };
        const hadReview =
          Boolean(postFixReview) ||
          (pipeline.stages ?? []).some(
            (st) => st.kind === "reviewPropose" && st.status === "completed",
          );
        reviewControl = reviewButton({
          ...reviewPickerOpts,
          reviewed: hadReview,
          busy: Boolean(busy),
          start: (slots) => runs.startReview(root.id, slots).finally(redrawDetail),
        });
      }
      // On Hard Lane pipelines Stage 0 (`Plan`) is read-only even though the thread itself is
      // writable (`record.mode === "work"`), so pass the thread's write mode to `renderThreadBar`.
      sections.push(
        renderThreadBar({ ...root, readOnly: record.mode === "read" }, latest, record, busy, {
          reviewControl,
          isIssuePipeline: pipeline.kind === "issue",
          compactInfoOnly: isEmbedded && pipeline.status === "running",
        }),
      );
      if (reviewPickerOpts && ui.reviewPick.open) sections.push(reviewPicker(reviewPickerOpts));
      if (postFixReview) {
        const outcome = reviewOutcome(postFixReview);
        const reviewBanner = el("button", "runs-stage-card work-subwork-link");
        reviewBanner.type = "button";
        const top = el("div", "runs-stage-card-top");
        top.append(
          statusIcon(outcome.icon),
          el(
            "span",
            "runs-stage-label",
            `Final Review · ${postFixReview.stages.length} stage${postFixReview.stages.length === 1 ? "" : "s"}`,
          ),
          el("span", `run-entry-status tone-${outcome.tone}`, outcome.label),
          el("span", "run-chevron", "›"),
        );
        reviewBanner.append(top);
        reviewBanner.addEventListener("click", () => selectKey(`thread:${root.id}:review`));
        sections.push(reviewBanner);
      }
    }

    if (!isEmbedded && pipeline.stages?.length) {
      const stagesSec = el("section", "runs-detail-section");
      stagesSec.append(buildStageStepper(pipeline, pipeline.stages));
      sections.push(stagesSec);
    }

    if (inlineRun && inlineTabs) {
      const panel = el("div", "detail-tab-panel");
      panel.setAttribute("role", "tabpanel");
      panel.append(...inlineTabs.find((t) => t.key === ui.detailTab.key).draw());
      sections.push(
        tabBar(inlineTabs, ui.detailTab.key, (tabKey) => {
          ui.detailTab.key = tabKey;
          ui.detailDigest = null;
          render();
        }),
        panel,
      );
    }

    if (pipeline.findings?.length) {
      sections.push(
        buildFindingsSection(pipeline.findings, {
          scopeKey: `pipeline:${pipeline.id}`,
          allowCreateNote: true,
          fixTarget: {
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

  function buildDecisionSection(decision) {
    const decSec = el("section", "runs-detail-section");
    decSec.append(el("div", "hub-subhead", "Decision Needed"));
    const card = el("div", "work-prose-card hub-prose");
    if (decision.reason) {
      const reasonEl = el("div", "hub-prose");
      fillMarkdown(reasonEl, decision.reason);
      card.append(reasonEl);
    }
    if (decision.questions?.length) {
      card.append(el("div", "plan-verdict", "Questions for you"));
      const qList = el("ul", "plan-steps");
      for (const q of decision.questions) qList.append(el("li", "", q));
      card.append(qList);
    }
    if (decision.options?.length) {
      card.append(el("div", "plan-verdict", "Options"));
      const oList = el("ul", "plan-steps");
      for (const opt of decision.options) oList.append(el("li", "", opt));
      card.append(oList);
    }
    decSec.append(card);
    return decSec;
  }

  function renderPipelineRunDetail(pipeline, knownViews) {
    const { detailHeader, detailBody, detailFooter } = ui.dom;
    const record = runs.thread(pipeline.id);
    const busyReason =
      runs.busyThread(pipeline.id) ||
      (pipeline.status === "running" ? "Pipeline is running…" : null);
    const implStages = (pipeline.stages ?? []).filter((s) => s.kind === "implement");
    const tailId = pipelineTailId(pipeline);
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
      pipeline.decision ?? null,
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
      const toId = pipelineChangesToId(pipeline, followUps);
      const diffBtn = el("button", "button", "Changes");
      diffBtn.type = "button";
      diffBtn.addEventListener("click", () => showChanges(pipeline.implementRunId, toId));
      actions.append(diffBtn);
    }
    detailHeader.replaceChildren(titleGroup, actions);

    const canFollowUp =
      record &&
      record.mode !== "read" &&
      (record.state === "open" || record.state === "evicted") &&
      (pipeline.status === "completed" || pipeline.status === "needsDecision");
    if (canFollowUp) {
      detailFooter.hidden = false;
      renderFollowUpFooter(root, latest, busyReason);
    } else {
      hideFollowUpFooter();
    }

    const sections = [];
    if (pipeline.status === "needsDecision" && pipeline.decision) {
      sections.push(buildDecisionSection(pipeline.decision));
    }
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
    const tailId = pipelineTailId(pipeline);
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
      const toId = pipelineChangesToId(pipeline, tailChain.slice(1));
      const diffBtn = el("button", "button", "Changes");
      diffBtn.type = "button";
      diffBtn.addEventListener("click", () => showChanges(pipeline.implementRunId, toId));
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
      (pipeline.status === "completed" || pipeline.status === "needsDecision"),
    );
    sections.push(
      buildFindingsSection(pipeline.findings ?? [], {
        scopeKey: `pipeline:${pipeline.id}`,
        allowCreateNote: !isReadOnlyPr,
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

    ui.activePermissionRunId = isLive(view) ? view.id : null;
    const scopeKey = `single:${runId}`;
    const tabs = singleRunTabs(view, node.key);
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
      const diffBtn = el("button", "button", "Changes");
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

  function singleRunTabs(view, parentKey = `thread:${view.id}`) {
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
          const out = [notesList(view, view, parentKey), planList(view)].filter(Boolean);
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
      ui.fixingFindings.has(`thread:${root.id}:review:${review?.stages?.[0]?.id ?? ""}`),
      ui.reviewPick.root === root.id
        ? [
            ui.reviewPick.open,
            Boolean(ui.reviewPick.starting && ui.reviewPick.startingRoot === root.id),
            [...ui.reviewPick.picked],
          ]
        : null,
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
      const diffBtn = el("button", "button", "Changes");
      diffBtn.type = "button";
      diffBtn.addEventListener("click", () => showChanges(root.id, latest.id));
      actions.append(diffBtn);
    }
    const options = { candidates, pick: ui.reviewPick, redraw: redrawDetail };
    const againBtn = reviewButton({
      ...options,
      reviewed: true,
      busy,
      start: (slots) => runs.startReview(root.id, slots).finally(redrawDetail),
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
        scopeKey: `thread:${root.id}:review:${review.stages?.[0]?.id ?? ""}`,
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
    ui.activePermissionRunId = live?.id ?? null;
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
      ui.applyConflict.get(root.id) ?? null,
      ui.threadOverflowOpen.has(root.id),
      reviewers(),
      reviewerChoices(),
      ui.detailTab.scope === scopeKey ? ui.detailTab.key : null,
      ui.reviewPick.root === root.id
        ? [
            ui.reviewPick.open,
            Boolean(ui.reviewPick.starting && ui.reviewPick.startingRoot === root.id),
            [...ui.reviewPick.picked],
          ]
        : null,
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
      const diffBtn = el("button", "button", "Changes");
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
      let reviewControl = null;
      let reviewPickerOpts = null;
      if (!root.review && !root.readOnly && !root.analysis && record?.mode !== "read") {
        const choices = reviewerChoices();
        const candidates = reviewCandidates(choices.reviewers, choices.enabled);
        keepPick(ui.reviewPick, root.id, candidates, choices);
        reviewPickerOpts = { candidates, pick: ui.reviewPick, redraw: redrawDetail };
        reviewControl = reviewButton({
          ...reviewPickerOpts,
          reviewed: Boolean(review),
          busy: Boolean(busy),
          start: (slots) => runs.startReview(root.id, slots).finally(redrawDetail),
        });
      }
      const bar = record
        ? renderThreadBar(root, latest, record, Boolean(busy), { reviewControl })
        : null;
      if (bar) {
        sections.push(bar);
      } else if (reviewControl) {
        const row = el("div", "run-actions");
        const end = el("span", "run-actions-group run-actions-end");
        end.append(reviewControl);
        row.append(end);
        sections.push(row);
      }
      if (reviewPickerOpts && ui.reviewPick.open) sections.push(reviewPicker(reviewPickerOpts));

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

  function pipelineChangesToId(pipeline, followUps, postFixReview = null) {
    const candidates = [];
    for (const turn of followUps ?? []) {
      if (turn?.id) candidates.push(turn.id);
    }
    for (const stage of pipeline.stages ?? []) {
      if (stage.runId && !stage.readOnly) candidates.push(stage.runId);
    }
    if (postFixReview && postFixReview.reviewers > 1) {
      for (const stage of postFixReview.stages ?? []) {
        if (stage?.id && stage.review?.reviewer === postFixReview.reviewers) {
          candidates.push(stage.id);
        }
      }
    }
    if (candidates.length === 0) return pipeline.implementRunId;
    candidates.sort((a, b) => Number(b.slice(1)) - Number(a.slice(1)));
    return candidates[0];
  }

  function pruneWorkItemUi(id) {
    ui.followDrafts.delete(id);
    ui.gateState.delete(id);
    ui.prExtras.delete(id);
    ui.prViewTab.delete(id);
    ui.applyConflict.delete(id);
    ui.threadOverflowOpen.delete(id);
    ui.forceAtByRun.delete(id);
    for (const key of ui.findingSelection.keys()) {
      if (
        key === `pipeline:${id}` ||
        key.startsWith(`pipeline:${id}:`) ||
        key === `thread:${id}` ||
        key.startsWith(`thread:${id}:`)
      ) {
        ui.findingSelection.delete(key);
      }
    }
  }

  function draftHolder() {
    const pipelines = pipelineGate.pipelines();
    const knownRunIds = new Set([...runs.ids(), ...runs.knownViews().map((v) => v.id)]);
    for (const [id, gate] of ui.gateState) {
      const waiting = pipelines.some((p) => p.id === id && p.status === "awaitingGate");
      if (waiting && (gate.extra?.trim() || gate.feedback?.trim())) {
        return { key: `pipeline:${id}:plan` };
      }
    }
    const prDraft = prReview.draftHolder(collectPrPipelines(pipelines));
    if (prDraft) {
      return { key: `pipeline:${prDraft.pipelineId}`, prReviewTab: true, ...prDraft };
    }
    const noteDraft = notesView.draftHolder();
    if (noteDraft) {
      return { key: `note:${noteDraft.noteId}` };
    }
    for (const [id, draft] of ui.followDrafts) {
      if (!draft.trim()) continue;
      if (pipelines.some((p) => p.id === id)) return { key: `pipeline:${id}` };
      if (knownRunIds.has(id)) return { key: `thread:${id}`, runId: id };
    }
    return null;
  }

  function forgetGoneExtras(pipelines, tree) {
    const knownRunIds = new Set([...runs.ids(), ...runs.knownViews().map((v) => v.id)]);
    const live = new Set([
      ...pipelines.map((p) => p.id),
      ...tree.allRoots.map((n) => n.meta.pipelineId ?? n.meta.threadId),
    ]);
    for (const [id, st] of ui.prExtras) {
      const busy = st.checksLoading || st.commentsLoading || st.actionBusy;
      if (!live.has(id) && !busy && !knownRunIds.has(id)) ui.prExtras.delete(id);
    }
    const pipelineIds = new Set(pipelines.map((p) => p.id));
    for (const id of ui.gateState.keys()) {
      if (!pipelineIds.has(id)) ui.gateState.delete(id);
    }
    for (const id of ui.prViewTab.keys()) {
      if (!pipelineIds.has(id)) ui.prViewTab.delete(id);
    }
    for (const id of ui.followDrafts.keys()) {
      if (!live.has(id) && !knownRunIds.has(id)) ui.followDrafts.delete(id);
    }
    for (const id of ui.applyConflict.keys()) {
      if (!live.has(id) && !knownRunIds.has(id)) ui.applyConflict.delete(id);
    }
    for (const id of ui.threadOverflowOpen) {
      if (!live.has(id) && !knownRunIds.has(id)) ui.threadOverflowOpen.delete(id);
    }
    for (const id of ui.forceAtByRun.keys()) {
      if (!knownRunIds.has(id)) ui.forceAtByRun.delete(id);
    }
    for (const key of ui.findingSelection.keys()) {
      const pipeMatch = /^pipeline:([^:]+)/.exec(key);
      if (pipeMatch && !pipelineIds.has(pipeMatch[1])) ui.findingSelection.delete(key);
      const threadMatch = /^thread:([^:]+)/.exec(key);
      if (threadMatch && !live.has(threadMatch[1]) && !knownRunIds.has(threadMatch[1])) {
        ui.findingSelection.delete(key);
      }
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
      if (route === "api/thread/pr/merge" || route === "api/thread/pr/state") {
        runs.markListStale?.();
      }
      runs.refreshThread(threadId);
      await Promise.all([runs.sync(), pipelineGate.sync()]);
    });
  }

  function applyThreadWithConflictRecovery(threadId, { threeWay = false } = {}) {
    return busyWhile(threadId, async () => {
      try {
        await runs.post(
          "api/thread/apply",
          threeWay ? { thread: threadId, threeWay: true } : { thread: threadId },
        );
        ui.applyConflict.delete(threadId);
        runs.refreshThread(threadId);
        await runs.sync();
      } catch (error) {
        const msg = String(error?.message ?? error);
        if (!threeWay) {
          ui.applyConflict.set(threadId, msg);
          redrawDetail();
        } else {
          ui.applyConflict.delete(threadId);
          onError(msg);
          redrawDetail();
        }
      }
    });
  }

  function renderThreadBar(
    root,
    latest,
    record,
    busy,
    { reviewControl = null, isIssuePipeline = false, compactInfoOnly = false } = {},
  ) {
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
    if (compactInfoOnly) {
      bar.append(info);
      wrap.append(bar);
      return wrap;
    }

    const btns = el("div", "runs-thread-actions");
    const isReadOnly = Boolean(root.readOnly || record.mode === "read");
    const actionableState = record.state === "open" || record.state === "evicted";
    const overflowItems = [];

    const makeCleanupBtn = (isCleanup) => {
      const label = isCleanup ? "Clean Up Worktree" : "Discard";
      const confirmLabel = isCleanup ? "Confirm Cleanup" : "Confirm Discard";
      const btn = el("button", "button", label);
      btn.type = "button";
      btn.dataset.focusKey = `discard:${root.id}`;
      btn.disabled = actionsDisabled;
      actOnSecondClick(btn, {
        arm: () => {
          btn.textContent = confirmLabel;
        },
        disarm: () => {
          btn.textContent = label;
        },
        act: () => void busyWhile(root.id, () => runs.endThread(root.id, "discard")),
      });
      return btn;
    };

    if (actionableState && isReadOnly) {
      btns.append(makeCleanupBtn(true));
    } else if (actionableState && !isReadOnly) {
      if (!pr) {
        if (isIssuePipeline) {
          // GitHub Issue lifecycle: Review before opening PR, Open PR is primary; Apply Locally
          // and Discard stay tucked inside More ▾ so Apply never competes with Review.
          if (reviewControl) btns.append(reviewControl);
          const prBtn = el("button", "button primary", "Open PR");
          prBtn.type = "button";
          prBtn.dataset.focusKey = `pr:${root.id}`;
          prBtn.disabled = actionsDisabled;
          prBtn.addEventListener(
            "click",
            () => void busyWhile(root.id, () => runs.openPullRequest(root.id)),
          );
          btns.append(prBtn);

          const overflowOpen = ui.threadOverflowOpen.has(root.id);
          const moreBtn = el("button", "button runs-more-btn", overflowOpen ? "Less" : "More ▾");
          moreBtn.type = "button";
          moreBtn.dataset.focusKey = `more:${root.id}`;
          moreBtn.setAttribute("aria-expanded", String(overflowOpen));
          moreBtn.title = "Secondary worktree actions";
          moreBtn.addEventListener("click", () => {
            if (ui.threadOverflowOpen.has(root.id)) ui.threadOverflowOpen.delete(root.id);
            else ui.threadOverflowOpen.add(root.id);
            redrawDetail();
          });
          btns.append(moreBtn);
          if (overflowOpen) {
            const applyLocalBtn = el("button", "button", "Apply Locally");
            applyLocalBtn.type = "button";
            applyLocalBtn.dataset.focusKey = `apply-local:${root.id}`;
            applyLocalBtn.disabled = actionsDisabled;
            applyLocalBtn.title = "Write this branch's changes into your local working tree";
            applyLocalBtn.addEventListener(
              "click",
              () => void applyThreadWithConflictRecovery(root.id),
            );
            overflowItems.push(applyLocalBtn, makeCleanupBtn(false));
          }
        } else {
          // Standalone local Note thread: Apply directly to working tree, or optionally Open PR.
          if (reviewControl) btns.append(reviewControl);
          const applyBtn = el("button", "button primary", "Apply");
          applyBtn.type = "button";
          applyBtn.dataset.focusKey = `apply:${root.id}`;
          applyBtn.disabled = actionsDisabled;
          applyBtn.addEventListener("click", () => void applyThreadWithConflictRecovery(root.id));
          btns.append(applyBtn);

          const prBtn = el("button", "button", "Open PR");
          prBtn.type = "button";
          prBtn.dataset.focusKey = `pr:${root.id}`;
          prBtn.disabled = actionsDisabled;
          prBtn.addEventListener(
            "click",
            () => void busyWhile(root.id, () => runs.openPullRequest(root.id)),
          );
          btns.append(prBtn);
          btns.append(makeCleanupBtn(false));
        }
      } else if (pr.state === "open") {
        // GitHub PR workflow: exactly ONE primary CTA for shipping to GitHub; local-tree Apply
        // and secondary housekeeping stay tucked inside the overflow drawer.
        const ahead = Boolean(pr.lastPushed && record.tip && pr.lastPushed !== record.tip);
        const isDraft = pr.isDraft !== false;
        const primaryAction = ahead ? "push" : isDraft ? "ready" : "merge";

        // Surface a one-click final review button directly on the PR bar whenever new local
        // commits (e.g. from Fix PR, Fix CI, or Resolve Conflicts) are ready to review before push.
        if (reviewControl && ahead) btns.append(reviewControl);

        const pushBtn = el(
          "button",
          primaryAction === "push" ? "button primary" : "button",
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

        if (isDraft) {
          const readyBtn = el(
            "button",
            primaryAction === "ready" ? "button primary" : "button",
            "Mark Ready",
          );
          readyBtn.type = "button";
          readyBtn.dataset.focusKey = `ready:${root.id}`;
          readyBtn.disabled = actionsDisabled;
          readyBtn.addEventListener(
            "click",
            () => void runThreadPrAction(root.id, "api/thread/pr/ready", { thread: root.id }),
          );
          btns.append(readyBtn);
        }

        const mergeBtn = el(
          "button",
          primaryAction === "merge" ? "button primary" : "button",
          "Merge",
        );
        mergeBtn.type = "button";
        mergeBtn.dataset.focusKey = `merge:${root.id}`;
        mergeBtn.disabled = actionsDisabled;
        actOnSecondClick(mergeBtn, {
          arm: () => {
            mergeBtn.textContent = "Confirm Merge";
          },
          disarm: () => {
            mergeBtn.textContent = "Merge";
          },
          act: () =>
            void runThreadPrAction(root.id, "api/thread/pr/merge", {
              thread: root.id,
              method: "merge",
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

        const overflowOpen = ui.threadOverflowOpen.has(root.id);
        const moreBtn = el("button", "button runs-more-btn", overflowOpen ? "Less" : "More ▾");
        moreBtn.type = "button";
        moreBtn.dataset.focusKey = `more:${root.id}`;
        moreBtn.setAttribute("aria-expanded", String(overflowOpen));
        moreBtn.title = "Secondary worktree and PR actions";
        moreBtn.addEventListener("click", () => {
          if (ui.threadOverflowOpen.has(root.id)) ui.threadOverflowOpen.delete(root.id);
          else ui.threadOverflowOpen.add(root.id);
          redrawDetail();
        });
        btns.append(moreBtn);

        if (overflowOpen) {
          if (reviewControl && !ahead) overflowItems.push(reviewControl);
          const applyLocalBtn = el("button", "button", "Apply Locally");
          applyLocalBtn.type = "button";
          applyLocalBtn.dataset.focusKey = `apply-local:${root.id}`;
          applyLocalBtn.disabled = actionsDisabled;
          applyLocalBtn.title = "Write this PR branch's changes into your local working tree";
          applyLocalBtn.addEventListener(
            "click",
            () => void applyThreadWithConflictRecovery(root.id),
          );
          overflowItems.push(applyLocalBtn);

          const refreshPrBtn = el("button", "button", "Refresh PR");
          refreshPrBtn.type = "button";
          refreshPrBtn.dataset.focusKey = `refresh-pr:${root.id}`;
          refreshPrBtn.disabled = actionsDisabled;
          refreshPrBtn.addEventListener(
            "click",
            () => void runThreadPrAction(root.id, "api/thread/pr/state", { thread: root.id }),
          );
          overflowItems.push(refreshPrBtn);
          overflowItems.push(makeCleanupBtn(false));
        }
      } else {
        // Merged or closed PR that was kept because local unpushed commits or edits remain.
        const stateLabel = pr.state === "merged" ? "merged" : "closed";
        const ahead = Boolean(pr.lastPushed && record.tip && pr.lastPushed !== record.tip);
        const note = el(
          "span",
          "meta",
          ahead
            ? `PR ${stateLabel} on GitHub · unpushed local commits kept`
            : `PR ${stateLabel} on GitHub · local worktree kept`,
        );
        btns.append(note);
        if (ahead) {
          const applyLocalBtn = el("button", "button", "Apply Locally");
          applyLocalBtn.type = "button";
          applyLocalBtn.dataset.focusKey = `apply-local:${root.id}`;
          applyLocalBtn.disabled = actionsDisabled;
          applyLocalBtn.title = "Write kept local commits into your working tree before cleanup";
          applyLocalBtn.addEventListener(
            "click",
            () => void applyThreadWithConflictRecovery(root.id),
          );
          btns.append(applyLocalBtn);
        }
        btns.append(makeCleanupBtn(true));
      }
    }

    bar.append(info, btns);
    wrap.append(bar);

    if (overflowItems.length > 0) {
      const tray = el("div", "runs-thread-overflow");
      tray.append(el("span", "meta", "More actions:"), ...overflowItems);
      wrap.append(tray);
    }

    // Reactive conflict recovery: only surface 3-Way Apply when a standard Apply actually fails.
    const conflictError = ui.applyConflict.get(root.id);
    if (conflictError && actionableState && !isReadOnly) {
      const recovery = el("div", "runs-conflict-banner");
      const copy = el("div", "runs-conflict-copy");
      copy.append(
        el("strong", "", "Could not apply cleanly to your working tree"),
        el("span", "meta", conflictError),
      );
      const recoveryBtns = el("div", "runs-conflict-actions");
      const threeWayBtn = el("button", "button primary", "Merge with 3-Way Apply");
      threeWayBtn.type = "button";
      threeWayBtn.disabled = actionsDisabled;
      threeWayBtn.addEventListener(
        "click",
        () => void applyThreadWithConflictRecovery(root.id, { threeWay: true }),
      );
      const dismissBtn = el("button", "button", "Dismiss");
      dismissBtn.type = "button";
      dismissBtn.addEventListener("click", () => {
        ui.applyConflict.delete(root.id);
        redrawDetail();
      });
      recoveryBtns.append(threeWayBtn, dismissBtn);
      recovery.append(copy, recoveryBtns);
      wrap.append(recovery);
    }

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
    return buildPlanList(latest);
  }

  function checksList(turn, labelled) {
    return buildChecksList(turn, labelled);
  }

  function renderTurnSection(turn, index, summed, tab) {
    return buildTurnSection({ turn, index, summed, tab, runs, streamed: ui.streamed });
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

  function selectKey(key, { clearFilters = false } = {}) {
    notesView.clearUnchangedEdit(key?.startsWith("note:") ? key.slice(5) : null);
    if (clearFilters) clearFiltersForSelection();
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
    selectKey(matched, { clearFilters: true });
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
      liveThread: (id) => runs.liveThread(id),
    });
  }

  function mountEmbedded(hostEl, selectionKey, { prViewTab = null } = {}) {
    if (!hostEl) return;
    ensureShell();
    if (!ui.embeddedHost) {
      ui.savedStandaloneKey = ui.selectedKey;
    } else if (ui.embeddedRootKey && ui.selectedKey) {
      ui.embeddedSubKeyByRoot.set(ui.embeddedRootKey, ui.selectedKey);
    }
    const hostChanged = ui.embeddedHost !== hostEl || ui.dom.shell.parentElement !== hostEl;
    ui.embeddedHost = hostEl;
    if (hostChanged) {
      hostEl.replaceChildren(ui.dom.shell);
    }
    const rootChanged = hostChanged || selectionKey !== ui.embeddedRootKey;
    const tabArgChanged = rootChanged || prViewTab !== ui.embeddedPrViewTab;
    ui.embeddedRootKey = selectionKey;
    ui.embeddedPrViewTab = prViewTab;

    let tabChanged = false;
    if (tabArgChanged && prViewTab && selectionKey?.startsWith("pipeline:")) {
      const pid = selectionKey.split(":")[1];
      if (pid && ui.prViewTab.get(pid) !== prViewTab) {
        ui.prViewTab.set(pid, prViewTab);
        tabChanged = true;
      }
    }
    if (rootChanged || tabChanged) {
      if (rootChanged) {
        ui.selectedKey = ui.embeddedSubKeyByRoot.get(selectionKey) ?? selectionKey;
      }
      ui.detailDigest = null;
    }
    render({ notifyInbox: false });
  }

  function unmountEmbedded() {
    if (!ui.embeddedHost) return;
    if (ui.embeddedRootKey && ui.selectedKey) {
      ui.embeddedSubKeyByRoot.set(ui.embeddedRootKey, ui.selectedKey);
    }
    ui.embeddedHost = null;
    ui.embeddedRootKey = null;
    ui.embeddedPrViewTab = null;
    ui.selectedKey = ui.savedStandaloneKey;
    ui.savedStandaloneKey = null;
    ui.detailDigest = null;
    if (ui.dom?.shell && ui.dom.shell.parentElement !== viewEl) {
      viewEl.replaceChildren(ui.dom.shell);
    }
    if (!ui.shown) {
      ui.activePermissionRunId = null;
      syncClock(false);
    }
  }

  return {
    show() {
      unmountEmbedded();
      ui.shown = true;
      viewEl.hidden = false;
      document.body.classList.add("runs-mode");
      ensureShell();
      if (ui.dom.shell.parentElement !== viewEl) {
        viewEl.replaceChildren(ui.dom.shell);
      }
      render();
    },
    hide() {
      ui.shown = false;
      viewEl.hidden = true;
      document.body.classList.remove("runs-mode");
      syncClock(false);
      onListChange();
    },
    mountEmbedded,
    unmountEmbedded,
    isEmbedded: () => ui.embeddedHost !== null,
    isShown: () => ui.shown,
    inboxData,
    selectKey,
    selectNode(node) {
      if (node?.key) selectKey(node.key);
    },
    selectPipeline(id) {
      selectKey(`pipeline:${id}`, { clearFilters: true });
    },
    selectPrReview(id) {
      ui.prViewTab.set(id, "review");
      selectKey(`pipeline:${id}`, { clearFilters: true });
    },
    selectPlanGate(id) {
      selectKey(`pipeline:${id}`, { clearFilters: true });
    },
    activePermissionRunId: () => (isRendered() ? ui.activePermissionRunId : undefined),
    selectRun,
    selectNote,
    deleteWorkItem,
    clearDoneWork,
    hasDraft: () => draftHolder() !== null,
    draftHolderInfo: () => draftHolder(),
    revealDraft() {
      const holder = draftHolder();
      if (!holder) return;
      if (holder.runId) runs.want(holder.runId);
      if (holder.prReviewTab && holder.pipelineId) {
        ui.prViewTab.set(holder.pipelineId, "review");
      }
      if (holder.diffOf !== undefined && holder.pipelineId) {
        prReview.openDiffFor(holder.pipelineId, holder.diffOf);
      }
      clearFiltersForSelection();
      ui.selectedKey = holder.key;
      ui.detailDigest = null;
      if (isRendered()) render();
    },
    render,
    badgeState,
  };
}
