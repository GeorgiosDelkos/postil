// The embedded Work workbench: renders inline inside the Unified Hub's right column. Handles
// pipelines (Plan & Gate, Run/Audit, Review, PR Review & Submit), note/ask threads (Turns,
// Follow-ups, Peer Reviews + reviewer stages), individual stage/turn run logs inline, and Open
// Margin Notes without a second sidebar or forced modals.

import {
  confirmPill,
  hero,
  holdButton,
  iconButton,
  peekRow,
  pill,
  stepsCard,
  toneOf,
} from "./cockpit-parts.js";
import { decisionChoices } from "./decision-options.js";
import { keepPick, permissionCard, reviewButton, reviewPicker, tabBar } from "./dialog-parts.js";
import {
  agentLogoIcon,
  el,
  focusUnlessTyping,
  forgetArmed,
  keepFocus,
  postilCheckbox,
  showToast,
  statusIcon,
  uiIcon,
  webUrl,
} from "./dom.js";
import { confirmOf } from "./confirm-keys.js";
import { fillInlineMarkdown, fillMarkdown, markdownView } from "./markdown-view.js";
import { shortPlace } from "./note-place.js";
import { notesPanel } from "./notes-panel.js";
import { whoRuns } from "./effort.js";
import { itemFrame, linksKey } from "./item-frame.js";
import { prReviewPanel } from "./pr-review-panel.js";
import { keptQuestion } from "./question-form.js";
import { asSent, collectPrPipelines, commenterOf } from "./reviews-overview.js";
import {
  contextFill,
  elapsed,
  foldRun,
  hasBeforeSnapshot,
  iconKind,
  isLive,
  openPermission,
  statusLine,
  statusWord,
} from "./run.js";
import {
  autopilotStepNote,
  canRetryPipeline,
  checkTone,
  pipelineStatusLabel,
  prNumberOf,
  onlyHereText,
  ownCheckNote,
  pullWorkText,
} from "./runs-overview.js";
import {
  buildFindingsSectionView,
  formatFindingsFixPrompt,
  isOpenFinding,
} from "./runs-view-findings.js";
import {
  buildChecksList,
  buildPlanList,
  buildTurnSection,
  formatClearDoneToast,
  formatFreedBytes,
} from "./runs-view-turns.js";
import { checksRanOn, prStanding, unpushedState } from "./hub.js";
import { markReadyPill } from "./hub-stages.js";
import { toggleSwitch } from "./settings-controls.js";
import { reviewCandidates } from "./settings.js";
import {
  evaluatePostedPrReview,
  laneReviewed,
  prNextStep,
  reviewStanding,
  summarizePostFixReview,
} from "./timeline-model.js";
import {
  liveRunActivity,
  noteStatus,
  notStartedWarning,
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

const PIPELINE_TONE = {
  running: "work",
  awaitingGate: "you",
  needsDecision: "you",
  completed: "done",
  failed: "fail",
};

const STAGE_TONE = { completed: "done", running: "work", failed: "fail" };

const firstLine = (text) =>
  (text ?? "")
    .trim()
    .split("\n")[0]
    .replace(/^#+\s*/, "");

// Whether commits were made on thread `record` since its pull request was last pushed.
const isAhead = ({ pullRequest: pr, tip }) =>
  Boolean(pr?.lastPushed && tip && pr.lastPushed !== tip);

// What the work of a finished run or pipeline waits for, from its thread `record`, or how it
// ended: `{ title, tone, icon }`, null without a record. `standing` is what GitHub says of merging
// its pull request (hub.js, `prStanding`); `commits`, where its commits stand against it (hub.js,
// `unpushedState`): "outdated" when made on a head the pull request moved on from, which no push
// can send.
export function readyState(
  record,
  standing = null,
  commits = isAhead(record ?? {}) ? "push" : "none",
) {
  if (!record) return null;

  const pr = record.pullRequest;
  const at = (title, tone, icon) => ({ title, tone, icon });
  if (pr?.state === "merged") return at("Merged", "done", "gitMerge");
  if (pr?.state === "closed") return at("Pull request closed", "rest", "close");

  if (pr) {
    if (commits === "outdated") {
      return at("Out of date: the pull request moved on after this fix", "rest", "alertCircle");
    }

    if (commits === "push") return at("New commits to push", "you", "pr");
    if (pr.isDraft !== false) return at("Draft pull request is open", "you", "prDraft");
    if (standing === "conflicts") return at("Conflicts with the base", "fail", "alertCircle");
    if (standing === "failing") return at("Checks are failing", "fail", "alertCircle");
    if (standing === "action") return at("A check waits for someone", "you", "alertCircle");
    if (standing === "running") return at("Waiting for its checks", "work", "activity");

    return standing === "clear"
      ? at("Ready to merge", "you", "gitMerge")
      : at("Pull request is open", "you", "pr");
  }

  if (record.state === "applied") return at("Applied to your files", "done", "check");
  if (record.state === "discarded") return at("Discarded", "rest", "close");
  if (record.mode === "read") return null;

  return at("Ready for you", "you", "check");
}

// Whether the work of thread `record` is past its run: applied, dropped, or a pull request.
const wasSettled = (record) =>
  Boolean(record?.pullRequest) || record?.state === "applied" || record?.state === "discarded";

export function runsView({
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
  workDeletedWith,
  rememberNote,
  makeNoteFromAsk,
  createNoteFromFinding,
  fixFindingsWithNewRun,
  sendNoteAlone,
  openSendInWorkspace,
  onPrSubmitted,
  onPostAndFixPr = null,
  repoRoot,
  findButton,
  // The dock's parts that are the Hub's: the item's own links, the way to anything, and the next
  // thing that waits, with the key that tells one from another.
  dockLinks,
  nextButton,
  nextKey,
  hubPrOf,
  // Where the review of an open draft pull request stands and the way to mark it ready
  // (hub-view.js, `draftReviewStep`), or null.
  draftReviewStepOf = () => null,
  onError,
  onListChange = () => {},
  onWorkDeleted = null,
  // Shows stage `id` of the Hub's item on screen (its Triage holds the lane picker), or null.
  pickStage = null,
}) {
  const ui = {
    // The Hub's element the detail is mounted in, null while the Hub shows something else.
    embeddedHost: null,
    // Root key & preferred PR tab requested by the Hub embed; intra-workbench drill-downs
    // (`note:N1`, `pipeline:R10:stage:0`, tab switches) stay intact until these change.
    embeddedRootKey: null,
    embeddedPrViewTab: null,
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
    // What the dock's way to GitHub and to Code was drawn from (item-frame.js, `linksKey`).
    links: null,
    detailTab: { scope: null, key: "conversation" },
    reviewPick: { root: null, open: false, picked: new Set() },
    clock: null,
    asking: null,
    // What the dock's Next leads to, null while the detail has an action of its own.
    next: null,
    // The step picked in a run's beads, by run; none follows the latest.
    stepPick: new Map(),
    followDrafts: new Map(),
    followSending: new Set(),
    // The message just sent, `{ key, after }`: the item it is of and the turn it answers. Its
    // own turn is brought into view once drawn: a review's findings may stand over it.
    followSent: null,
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
        body: JSON.stringify(runs.endingBody(id, { id })),
      });
      if (!response.ok) {
        await runs.noteRefused(id, response);
        throw new Error(await response.text());
      }

      const report = await response.json();
      runs.deleted(report?.deletedRuns);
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
      runs.deleted(report?.deletedRuns);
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
    const button = holdButton("trash", "Delete", () => void deleteWorkItem(id, label), {
      key: `delete:${id}`,
      ...confirmOf.workDelete(id),
    });
    button.classList.add("runs-delete-btn");
    button.dataset.deleteWorkId = id;

    return button;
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
    workDeletedWith,
    rememberNote,
    makeNoteFromAsk,
    sendNoteAlone,
    openSendInWorkspace,
    onError,
    onRedraw: redrawDetail,
  });

  function ensureShell(hostEl = ui.embeddedHost) {
    if (ui.dom) return;

    ui.dom = itemFrame(hostEl, { findButton });
  }

  // Draws what leads the detail and its dock. `head` is the card on top (cockpit-parts.js,
  // `hero`), `tools` the dock's icons, `acts` its actions with the main one last, `more` the
  // rarer actions, behind one icon, and `drawer` what a tool has open over the dock. `links` is
  // whether the item's own (open in Code, on GitHub) come first, and `next` whether the dock's
  // Next follows `acts`, none of which leads.
  function drawFrame(
    head,
    { tools = [], acts = [], more = [], drawer = [], links = true, next = false } = {},
  ) {
    const { dom } = ui;
    const key = ui.selectedKey;
    head.classList.add("runs-detail-title-group");
    dom.detailHeader.replaceChildren(head);
    const rare = more;
    const open = ui.threadOverflowOpen.has(key);
    const all = [...(links ? dockLinks() : []), ...tools];
    if (rare.length > 0) {
      const button = iconButton(
        "more",
        "More",
        () => {
          if (open) ui.threadOverflowOpen.delete(key);
          else ui.threadOverflowOpen.add(key);
          redrawDetail();
        },
        { key: `more:${key}` },
      );
      button.classList.add("runs-more-btn");
      button.setAttribute("aria-expanded", String(open));
      all.push(button);
    }

    dom.tools.replaceChildren(...all);

    // Nothing to do here, or nothing that leads: the next thing that waits.
    const withNext = acts.length === 0 || next;
    ui.next = withNext ? nextKey(dockPlace()) : null;
    dom.acts.replaceChildren(...acts, ...(withNext ? [nextButton(dockPlace())] : []));
    const shown = open ? [...drawer, ...rare] : drawer;
    dom.drawer.replaceChildren(...shown);
    dom.drawer.hidden = shown.length === 0;
  }

  let cachedBadgeSnapshot = null;

  function gatherData({ everything = false } = {}) {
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

  // Where the detail stands in the Hub's item, for the dock's Next: `away` from the view the
  // item's stage opened (a stage's run, a note), whose own actions are not on screen.
  function dockPlace() {
    return { away: ui.embeddedRootKey !== null && ui.selectedKey !== ui.embeddedRootKey };
  }

  function isRendered() {
    return ui.embeddedHost !== null;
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

    // A remembered part of the item that is gone falls back to the item, never to another one.
    if (ui.embeddedRootKey && findTreeNode(tree, ui.embeddedRootKey)) return ui.embeddedRootKey;

    return null;
  }

  function render({ notifyInbox = true } = {}) {
    cachedBadgeSnapshot = null;
    if (!isRendered()) return;

    ensureShell();
    const { pipelines, liveRuns, knownViews, notes, tree } = gatherData({ everything: true });
    forgetGoneExtras(pipelines, tree);
    prReview.forgetGonePrs(collectPrPipelines(pipelines));

    ui.selectedKey = resolveSelectedKey(tree, notes);
    loadRunsForSelection(tree, ui.selectedKey);

    cachedBadgeSnapshot = workBadgeState({
      pipelines,
      liveRuns,
      notes,
      liveThread: (id) => runs.liveThread(id),
    });

    if (notifyInbox) onListChange();

    const moved = ui.selectedKey !== ui.shownKey;
    ui.shownKey = ui.selectedKey;

    // Another thread or part: what was armed in the one left is not armed here.
    if (moved) forgetArmed();
    keepFocus(ui.embeddedHost, () =>
      renderDetailPane(tree, pipelines, liveRuns, knownViews, notes),
    );
    if (moved) ui.dom.detailBody.scrollTop = 0;
    showSentTurn();
    syncClock(liveRuns.length > 0);
  }

  function showSentTurn() {
    const sent = ui.followSent;
    if (!sent) return;

    if (sent.key !== ui.selectedKey) {
      ui.followSent = null;

      return;
    }

    // By its number: a thread draws its newest turn first, and a lane its own last.
    const numberOf = (id) => Number(id.slice(1));
    const turn = [...ui.dom.detailBody.querySelectorAll(".runs-turn-section")].find(
      (section) => numberOf(section.dataset.run) > numberOf(sent.after),
    );
    if (!turn) return;

    ui.followSent = null;
    turn.scrollIntoView({ block: "start" });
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

        const timeEl = ui.dom?.detailHeader.querySelector(".runs-live-elapsed");
        if (timeEl) {
          const startedAt = Number(timeEl.dataset.startedAt);
          if (Number.isFinite(startedAt)) {
            timeEl.textContent = elapsed(Date.now() / 1000 - startedAt);
          }
        }

        const stopBtn = ui.dom?.acts.querySelector("button.stop[data-run-id]");
        if (stopBtn) {
          const id = stopBtn.dataset.runId;
          const view = runs.byId(id);
          if (view?.status === "cancelling") {
            const forceAt = ui.forceAtByRun.get(id) ?? 0;
            const canForce = Date.now() >= forceAt;
            stopBtn.disabled = !canForce;
            stopBtn.lastChild.textContent = canForce ? "Force stop" : "Stopping…";
          }
        }
      }, 1000);
    }
  }

  function inboxData() {
    const { tree } = gatherData();
    return { tree };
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

  // ---- Detail Pane Dispatch ------------------------------------------------------------------

  function renderDetailPane(tree, pipelines, liveRuns, knownViews, notes) {
    const { detailBody } = ui.dom;
    ui.activePermissionRunId = null;
    if (ui.next !== null && JSON.stringify(ui.next) !== JSON.stringify(nextKey(dockPlace()))) {
      ui.detailDigest = null;
    }

    const links = linksKey(dockLinks());
    if (ui.links !== links) {
      ui.links = links;
      ui.detailDigest = null;
    }

    const key = ui.selectedKey;
    renderBreadcrumbs(tree, key);

    if (!key) {
      if (ui.detailDigest === "empty") return;

      ui.detailDigest = "empty";
      ui.streamed = [];
      drawFrame(hero({ tone: "rest", icon: "check", title: "Nothing left here" }));
      ui.dom.drawFind();
      detailBody.replaceChildren();

      return;
    }

    // Inline margin note detail (`note:<id>`)
    if (key.startsWith("note:")) {
      const noteId = key.slice(5);
      const note = notes.find((n) => n.id === noteId);
      if (!note) return;

      const info = notesView.noteSignature(note);
      if (info.sig === ui.detailDigest) {
        notesView.updateStream(note);

        return;
      }

      ui.detailDigest = info.sig;
      ui.streamed = [];
      const built = notesView.buildNote(note, info);
      drawFrame(built.head, built);
      ui.dom.drawFind();
      detailBody.replaceChildren(...built.sections);

      return;
    }

    const node = findTreeNode(tree, key);
    if (!node) return;

    if (node.kind === "open-notes") {
      const sig = notesView.listSignature();
      if (sig === ui.detailDigest) return;

      ui.detailDigest = sig;
      ui.streamed = [];
      const built = notesView.buildList();
      drawFrame(built.head, built);
      ui.dom.drawFind();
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
    const failure = runs.failure(runId);
    const loadSig = `loading:${runId}:${failure ?? ""}`;
    if (ui.detailDigest === loadSig) return;

    ui.detailDigest = loadSig;
    ui.streamed = [];
    const tone = failure ? "fail" : "rest";
    const sub = failure ? "Could not read the run" : "Loading…";
    drawFrame(hero({ tone, icon: failure ? "alertCircle" : "activity", title: runId, sub }));
    ui.dom.drawFind();
    ui.dom.detailBody.replaceChildren(
      ...(failure ? [el("div", "hub-banner tone-error", failure)] : []),
    );
  }

  // ---- Pipeline Inspectors -------------------------------------------------------------------

  // What of the Plan Gate's state changes what is drawn; what is typed does not.
  function gatePeek(pipeline) {
    const st = ui.gateState.get(pipeline.id);
    return st ? [st.peek, [...st.checked]] : null;
  }

  function gateStateFor(pipeline) {
    const key = `${pipeline.id}:${pipeline.status}:${pipeline.stages?.find((s) => s.kind === "planJudge")?.runId ?? ""}`;
    let st = ui.gateState.get(pipeline.id);
    if (!st || st.key !== key) {
      st = {
        key,
        checked: new Set(pipeline.acceptedProposals ?? []),
        say: pipeline.extraInstructions ?? "",
        // What it began with is kept by the pipeline: no draft to lose.
        given: (pipeline.extraInstructions ?? "").trim(),
        peek: null,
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
      who.append(el("span", "runs-stage-name", whoRuns(stage.agent, stage.model, stage.effortRan)));
      if (stage.runId)
        who.append(el("span", "run-id", stage.runId), el("span", "run-chevron", "›"));
      row.append(top, who);
      if (stage.effortRan?.notice) {
        row.append(el("div", "runs-stage-notice", stage.effortRan.notice));
      }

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

  // Which stages did not run at the effort asked for, and why.
  const effortNotices = (stages) =>
    stages
      .filter((stage) => stage.effortRan?.notice)
      .map((stage) =>
        el("div", "hub-banner tone-info", `${stage.label}: ${stage.effortRan.notice}`),
      );

  function buildStageStepper(pipeline, stages) {
    const strip = el("div", "runs-stage-stepper");
    for (const stage of stages) {
      const tone = STAGE_TONE[stage.status] ?? "rest";
      const button = el("button", `runs-stage-pill pill tone-${tone} stage-${stage.status}`);
      button.type = "button";
      button.disabled = !stage.runId;
      button.title = `${stage.label}: ${whoRuns(stage.agent, stage.model, stage.effortRan)}, ${stage.status}`;
      button.append(
        agentLogoIcon(stage.agent) ?? uiIcon("bolt"),
        el("span", "runs-stage-pill-label", stage.label),
      );
      if (stage.runId) {
        button.addEventListener("click", () =>
          selectKey(`pipeline:${pipeline.id}:stage:${stage.index}`),
        );
      }

      strip.append(button);
    }
    return strip;
  }

  // ---- What leads a run ----------------------------------------------------------------------

  function changesTool(from, to, key = null) {
    return iconButton("diff", "Changes", () => showChanges(from, to), { key });
  }

  function changeMapAction(from, to) {
    return pill("Change map", () => showChangeMap(from, to), {
      icon: "compass",
      key: `map:${from}`,
    });
  }

  function liveClock(view) {
    if (!isLive(view) || !view.startedAt) return null;

    const node = el("span", "num runs-live-elapsed", elapsed(Date.now() / 1000 - view.startedAt));
    node.dataset.startedAt = String(view.startedAt);

    return node;
  }

  // The card of run `view`: what it does now while it goes, how it ended after. `who` names its
  // part in the work, `said` what else the quiet line says, and `settled` what became of the work
  // of a run that ended (`readyState`).
  function runHero(view, { who = view.agent, said = [], review = null, settled = null } = {}) {
    const { tone, text } = statusLine(view);
    const live = isLive(view);
    const facts = runSummary(view, review).facts.map((fact) => fact.label);
    const word = statusWord(view);
    const effort = view.effort?.level;
    const ended = !live && tone !== "failed" ? settled : null;
    const head = hero({
      tone: ended?.tone ?? toneOf(tone),
      icon: "activity",
      agent: view.agent,
      title: ended?.title ?? (live ? liveRunActivity(view) : word),
      sub: [who, effort && `${effort} effort`, ...(live ? [] : facts), ...said],
      end: liveClock(view),
      busy: tone === "busy",
    });
    // Why, where the word alone leaves it open: a run cut off says what may have done it.
    if (!live && !ended && text !== word) head.title = text;

    return head;
  }

  // The steps of run `view` as beads, the picked one open under them. Null before its first.
  function runSteps(view) {
    return stepsCard({
      view,
      live: isLive(view),
      picked: ui.stepPick.get(view.id) ?? null,
      pick(key, focusKey = null) {
        if (key === null) ui.stepPick.delete(view.id);
        else ui.stepPick.set(view.id, key);
        redrawDetail();
        if (focusKey) ui.dom.shell.querySelector(`[data-focus-key="${focusKey}"]`)?.focus();
      },
      open: (key) => runs.openStep(view.id, key),
    });
  }

  // The parts of a run that wait behind an icon each, the open one under them.
  function tabPanel(tabs, scope) {
    if (ui.detailTab.scope !== scope) ui.detailTab = { scope, key: "conversation" };
    if (!tabs.some((tab) => tab.key === ui.detailTab.key)) ui.detailTab.key = tabs[0].key;
    const panel = el("div", "detail-tab-panel");
    panel.setAttribute("role", "tabpanel");
    panel.append(...tabs.find((tab) => tab.key === ui.detailTab.key).draw());

    return [
      tabBar(tabs, ui.detailTab.key, (key) => {
        ui.detailTab.key = key;
        ui.followSent = null;
        redrawDetail();
      }),
      panel,
    ];
  }

  function retryButton(pipeline) {
    const button = pill(
      "Retry",
      async () => {
        button.disabled = true;
        try {
          await runs.post("api/lane/retry", { pipeline: pipeline.id });
          await pipelineGate.sync();
        } catch (error) {
          onError(String(error?.message ?? error));
        } finally {
          button.disabled = false;
        }
      },
      { main: true, tone: "magenta", icon: "refresh", key: `retry:${pipeline.id}` },
    );
    button.classList.add("dock-main");
    return button;
  }

  // Leads to the lane picker of the item whose pipeline `pipeline` can no longer run: a new lane
  // is what works on it again.
  function newLaneButton(pipeline) {
    const button = pill("Start a new lane", () => pickStage("triage"), {
      main: true,
      tone: "cyan",
      icon: "bolt",
      key: `new-lane:${pipeline.id}`,
    });
    button.classList.add("dock-main");
    return button;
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

  function renderReadOnlyPrDetail(pipeline) {
    const { detailBody } = ui.dom;
    const activeTab = ui.prViewTab.get(pipeline.id) ?? "review";
    const isAuditTab = activeTab === "audit";
    const liveRun = activeLiveRunForPipeline(pipeline);
    ui.activePermissionRunId = liveRun?.id ?? null;
    const busy = Boolean(runs.busyThread(pipeline.id) || pipeline.status === "running");
    const step = draftReviewStepOf(pipeline.number);
    // The Hub draws the draft ready at once, but not this view while the Hub is hidden.
    const ready = step && {
      ...step,
      markReady: (button) => Promise.resolve(step.markReady(button)).finally(redrawDetail),
    };
    const sig = JSON.stringify([
      prReview.signatureFor(pipeline, { activeTab }),
      // A thread discarded since takes Retry away.
      runs.thread(pipeline.id)?.state ?? null,
      ready && [ready.standing, ready.next, ready.checksRan],
      prLiveRunKey(liveRun),
      busy,
      ui.threadOverflowOpen.has(ui.selectedKey),
    ]);
    if (sig === ui.detailDigest) return;

    ui.detailDigest = sig;
    ui.streamed = [];

    const acts = [];
    if (liveRun) appendStopButton(acts, liveRun);
    if (canRetryPipeline(pipeline, runs.thread(pipeline.id)?.state ?? null)) {
      acts.push(retryButton(pipeline));
    }

    const tools = [];
    if (!busy && pipeline.status !== "running") {
      tools.push(makeDeleteActionButton(pipeline.id, `PR #${pipeline.number}: ${pipeline.title}`));
    }

    const auditSections = [];
    if (isAuditTab) {
      const failed = pipeline.stages?.find((stage) => stage.status === "failed");
      if (liveRun) appendAttentionCards(auditSections, liveRun);
      if (failed?.error) auditSections.push(el("div", "hub-banner tone-error", failed.error));
      auditSections.push(buildStageCards(pipeline, pipeline.stages ?? [], failed));
    }

    const built = prReview.build(pipeline, {
      activeTab,
      ready,
      onTabChange: (tab) => {
        ui.prViewTab.set(pipeline.id, tab);
        ui.detailDigest = null;
        render();
      },
      auditSections,
    });
    const sections = [...built.sections];
    if (activeTab === "review" && liveRun) {
      const attn = [];
      appendAttentionCards(attn, liveRun);
      if (attn.length) sections.unshift(...attn);
    }

    const allActs = [...acts, ...built.acts];
    drawFrame(built.head, {
      tools: [...built.tools, ...tools],
      acts: allActs,
      more: built.more,
      next: built.next && !allActs.some((act) => act.classList.contains("dock-main")),
    });

    // Posted, Post went to the drawer: the focus goes to what now leads.
    if (built.focusMain) {
      const lead = ui.dom.acts.querySelector('.dock-main, [data-focus-key="dock-main"]');
      if (lead) focusUnlessTyping(lead);
    }

    if (built.say) ui.dom.drawSay(built.say);
    else ui.dom.drawFind();

    detailBody.replaceChildren(...sections);
  }

  function renderPipelineDetail(pipeline, knownViews = []) {
    const isReadOnlyPr = pipeline.kind === "pullRequest" && !pipeline.writablePr;
    if (isReadOnlyPr) {
      renderReadOnlyPrDetail(pipeline);

      return;
    }

    const { detailBody } = ui.dom;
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
    const failed = pipeline.stages?.find((stage) => stage.status === "failed");
    const liveStageRun =
      liveRun && !followUpTurns.some((t) => t.id === liveRun.id) ? liveRun : null;
    const stopped = pipeline.status === "stopped";
    const ended = pipeline.status === "failed" || stopped;
    const inlineRun = liveStageRun ?? (ended && failed?.runId ? runs.byId(failed.runId) : null);
    const inlineScopeKey = inlineRun ? `pipeline-inline:${pipeline.id}:${inlineRun.id}` : null;
    const inlineTabs = inlineRun ? singleRunTabs(inlineRun, `pipeline:${pipeline.id}`) : null;
    const sig = JSON.stringify([
      "pipeline",
      pipeline.id,
      pipeline.status,
      pipeline.stages,
      pipeline.plan,
      pipeline.planJudge,
      pipeline.decision ?? null,
      pipeline.findings,
      pipeline.prReviewSubmitted,
      pipeline.autopilotEnd ?? null,
      pipeline.ownCheck ?? null,
      ui.gateBusy,
      record,
      onlyHereOf(record),
      busyReason,
      inlineRun ? (ui.stepPick.get(inlineRun.id) ?? null) : null,
      gatePeek(pipeline),
      liveRun ? threadKey([liveRun]) : null,
      inlineRun ? threadKey([inlineRun]) : null,
      ui.detailTab.scope === inlineScopeKey ? ui.detailTab.key : null,
      latest?.id ?? null,
      notStartedWarning(latest),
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
      standingOf(record),
      checksRanOf(record),
      ui.applyConflict.get(pipeline.id) ?? null,
      ui.threadOverflowOpen.has(ui.selectedKey),
      ui.followSending.has(pipeline.id),
      ui.fixingFindings.has(`pipeline:${pipeline.id}`),
    ]);
    if (sig === ui.detailDigest) {
      for (const write of ui.streamed) write();

      return;
    }

    ui.detailDigest = sig;
    ui.streamed = [];

    if (pipeline.status === "awaitingGate") {
      renderPlanGate(pipeline);

      return;
    }

    const kindWord =
      pipeline.kind === "pullRequest" ? `PR #${pipeline.number}` : `Issue #${pipeline.number}`;
    const canFollowUp =
      record &&
      record.mode !== "read" &&
      (record.state === "open" || record.state === "evicted") &&
      (pipeline.status === "completed" || pipeline.status === "needsDecision");
    const going = pipeline.status === "running";
    const tools = [];
    const acts = [];
    const more = [];
    const drawer = [];
    const sections = [];

    if (liveRun) {
      appendStopButton(acts, liveRun);
      appendAttentionCards(sections, liveRun);
    }

    // Discarded at its Plan Gate (or its thread ended since): nothing of it can run again. So
    // is a finished lane whose thread was discarded before it opened a pull request: the issue
    // reads as not started (timeline-model.js `isLaneDiscarded`).
    const dropped =
      pipeline.status === "completed" && record?.state === "discarded" && !record.pullRequest;
    const gone = (ended && !canRetryPipeline(pipeline, record?.state ?? null)) || dropped;
    if (ended && !gone) acts.push(retryButton(pipeline));
    if (gone && pickStage) acts.push(newLaneButton(pipeline));
    if ((pipeline.kind === "issue" || pipeline.writablePr) && pipeline.implementRunId) {
      const toId = pipelineChangesToId(pipeline, followUpTurns, postFixReview);
      tools.push(changesTool(pipeline.implementRunId, toId, `diff:${pipeline.id}`));
    }

    let thread = null;
    if (record && record.mode !== "read" && pipeline.implementRunId) {
      let reviewControl = null;
      if (
        pipeline.status === "completed" &&
        (pipeline.kind === "issue" || Boolean(pipeline.writablePr))
      ) {
        const choices = reviewerChoices();
        const candidates = reviewCandidates(choices.reviewers, choices.enabled);
        keepPick(ui.reviewPick, root.id, candidates, choices);
        const options = { candidates, pick: ui.reviewPick, redraw: redrawDetail };
        const hadReview = Boolean(postFixReview) || laneReviewed(pipeline);
        reviewControl = reviewButton({
          ...options,
          reviewed: hadReview,
          busy,
          start: (slots) => runs.startReview(root.id, slots).finally(redrawDetail),
        });
        if (ui.reviewPick.open) drawer.push(reviewPicker(options));
      }

      // On Hard Lane pipelines Stage 0 (`Plan`) is read-only even though the thread itself is
      // writable (`record.mode === "work"`), so pass the thread's own mode.
      thread = threadParts({ ...root, readOnly: record.mode === "read" }, latest, record, busy, {
        reviewControl,
        standing: threadStanding(record, postFixReview, pipeline, [
          ...followUpTurns.map((turn) => turn.id),
          ...(pipeline.stages ?? []).filter((st) => !st.readOnly).map((st) => st.runId),
        ]),
        isIssuePipeline: pipeline.kind === "issue",
        infoOnly: going,
        pipeline,
      });
      tools.push(...thread.tools);
      if (ended) {
        // Work that stopped halfway goes on with Retry: to merge it as it is, or to open a pull
        // request with it, is the rarer wish, so it is not the main button beside that.
        for (const act of thread.acts) act.classList.remove("is-main", "dock-main", "tone-cyan");
        more.push(...thread.acts);
      } else {
        acts.push(...thread.acts);
      }

      more.push(...thread.more);
    }

    if (!busy && !going) {
      tools.push(makeDeleteActionButton(pipeline.id, `${kindWord}: ${pipeline.title}`));
    }

    const stage =
      pipeline.stages?.find((each) => each.runId === inlineRun?.id) ??
      pipeline.stages?.[pipeline.currentStage];
    let head;
    if (pipeline.status === "needsDecision") {
      head = hero({ tone: "you", icon: "ask", title: "Needs your decision", sub: thread?.info });
    } else if (liveRun) {
      const who = [stage?.runId === liveRun.id ? stage.label : null, liveRun.agent];
      head = runHero(liveRun, { who: who.filter(Boolean).join(" · "), said: thread?.info });
    } else if (gone) {
      head = hero({
        tone: "rest",
        icon: "trash",
        title: record?.state === "applied" ? "Applied" : "Discarded",
        sub: [`Start a new lane for ${kindWord} to work on it again`],
      });
    } else if (failed || ended) {
      head = hero({
        tone: failed && !stopped ? "fail" : "rest",
        icon: "alertCircle",
        agent: failed?.agent,
        title: failed ? `${failed.label} ${stopped ? "stopped" : "failed"}` : "Stopped",
        sub: thread?.info,
      });
    } else {
      const state = going
        ? { title: "Starting the next stage", tone: "work", icon: "bolt" }
        : (readyState(record, standingOf(record), commitsOf(record)) ?? {
            title: "Finished",
            tone: "done",
            icon: "check",
          });
      head = hero({ ...state, sub: thread?.info, busy: going });
    }

    drawFrame(head, { tools, acts, more, drawer });
    if (canFollowUp) {
      drawFollowUp(root, latest, busyReason);
    } else {
      ui.dom.drawFind();
      if (record) ui.followDrafts.delete(root.id);
    }

    if (pipeline.status === "needsDecision" && pipeline.decision) {
      sections.push(buildDecisionSection(pipeline.decision));
    }

    if (failed?.error) {
      sections.push(el("div", `hub-banner${stopped ? "" : " tone-error"}`, failed.error));
    }

    if (canFollowUp) sections.push(...notStartedBanner(latest));
    if (pipeline.stages?.length > 1 || (pipeline.stages?.length && !inlineRun)) {
      sections.push(buildStageStepper(pipeline, pipeline.stages));
      sections.push(...effortNotices(pipeline.stages));
    }

    if (thread) sections.push(...thread.sections);
    if (postFixReview) sections.push(reviewLink(root.id, postFixReview, "Final review"));

    if (inlineRun) {
      const steps = runSteps(inlineRun);
      if (steps) sections.push(steps);
      sections.push(...tabPanel(inlineTabs, inlineScopeKey));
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

  // The row that opens the review of thread `threadId`.
  function reviewLink(threadId, review, label) {
    const outcome = reviewOutcome(review);
    const button = el("button", `sheet-row is-link work-subwork-link tone-${toneOf(outcome.tone)}`);
    button.type = "button";
    button.append(
      uiIcon("shieldCheck"),
      el("span", "sheet-row-text", label),
      el("span", "sheet-row-say", outcome.label),
    );
    button.addEventListener("click", () => selectKey(`thread:${threadId}:review`));

    return button;
  }

  function renderPipelinePlanDetail(pipeline) {
    const { detailBody } = ui.dom;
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
      gatePeek(pipeline),
      ui.threadOverflowOpen.has(ui.selectedKey),
    ]);
    if (sig === ui.detailDigest) return;

    ui.detailDigest = sig;
    ui.streamed = [];

    if (pipeline.status === "awaitingGate") {
      renderPlanGate(pipeline);

      return;
    }

    drawFrame(
      hero({
        tone: STAGE_TONE[planStages.at(-1)?.status] ?? "done",
        icon: "plan",
        agent: planStages[0]?.agent,
        title: pipeline.plan?.summary ? firstLine(pipeline.plan.summary) : "The plan",
      }),
    );
    ui.dom.drawFind();

    const sections = [];
    if (pipeline.plan || pipeline.planReply) sections.push(buildArchitectPlanCard(pipeline));
    if (pipeline.planJudge) {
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
        // Numbered, not by the judge's ids, "P1", "P2", which read as priorities (#297).
        const ul = el("ol", "plan-steps");
        for (const prop of pipeline.planJudge.proposals) {
          const li = el("li");
          li.append(el("strong", "", `${prop.title} (${prop.priority})`));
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

    if (planStages.length > 0) sections.push(buildStageStepper(pipeline, planStages));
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

    const choices = decisionChoices(decision);
    if (choices.length) {
      card.append(el("div", "plan-verdict", "Options"));
      const oList = el("ul", "plan-steps");
      for (const { option, tradeoffs } of choices) {
        const li = el("li", "", option);
        if (tradeoffs) li.append(el("div", "decision-tradeoffs", tradeoffs));
        oList.append(li);
      }

      card.append(oList);
    }

    decSec.append(card);

    return decSec;
  }

  function renderPipelineRunDetail(pipeline, knownViews) {
    const { detailBody } = ui.dom;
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
      notStartedWarning(latest),
      ui.threadOverflowOpen.has(ui.selectedKey),
    ]);
    if (sig === ui.detailDigest) {
      for (const write of ui.streamed) write();

      return;
    }

    ui.detailDigest = sig;
    ui.streamed = [];

    const tools = [];
    if (pipeline.implementRunId) {
      tools.push(changesTool(pipeline.implementRunId, pipelineChangesToId(pipeline, followUps)));
    }

    drawFrame(
      hero({
        tone: PIPELINE_TONE[pipeline.status] ?? "rest",
        icon: "bolt",
        agent: implStages[0]?.agent,
        title: pipelineStatusLabel(pipeline.status),
        sub: [implStages[0]?.label, implStages[0]?.agent],
        busy: pipeline.status === "running",
      }),
      { tools },
    );

    const canFollowUp =
      record &&
      record.mode !== "read" &&
      (record.state === "open" || record.state === "evicted") &&
      (pipeline.status === "completed" || pipeline.status === "needsDecision");
    if (canFollowUp) drawFollowUp(root, latest, busyReason);
    else ui.dom.drawFind();

    const sections = canFollowUp ? notStartedBanner(latest) : [];
    if (pipeline.status === "needsDecision" && pipeline.decision) {
      sections.push(buildDecisionSection(pipeline.decision));
    }

    if (implStages.length > 0) {
      sections.push(buildStageCards(pipeline, implStages, null));
    }

    for (let i = 0; i < followUps.length; i += 1) {
      sections.push(renderTurnSection(followUps[i], i + 1, false, "conversation"));
    }

    detailBody.replaceChildren(...sections);
  }

  function renderPipelineReviewDetail(pipeline, knownViews = []) {
    const { detailBody } = ui.dom;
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
      notStartedWarning(latest),
      busy,
      ui.fixingFindings.has(`pipeline:${pipeline.id}`),
      ui.threadOverflowOpen.has(ui.selectedKey),
    ]);
    if (sig === ui.detailDigest) return;

    ui.detailDigest = sig;
    ui.streamed = [];

    const tools = [];
    if (pipeline.implementRunId) {
      const toId = pipelineChangesToId(pipeline, tailChain.slice(1));
      tools.push(changesTool(pipeline.implementRunId, toId));
    }

    const found = pipeline.findings?.length ?? 0;
    drawFrame(
      hero({
        tone: busy ? "work" : pipeline.findings?.some(isOpenFinding) ? "you" : "done",
        icon: "shieldCheck",
        title: found === 1 ? "1 finding" : `${found} findings`,
        sub: revStages.map((stage) => stage.agent),
        busy,
      }),
      { tools },
    );
    ui.dom.drawFind();

    const sections = [buildStageCards(pipeline, revStages, null)];
    const isReadOnlyPr = pipeline.kind === "pullRequest" && !pipeline.writablePr;
    const canFollowUp = Boolean(
      !isReadOnlyPr &&
      record &&
      record.mode !== "read" &&
      (record.state === "open" || record.state === "evicted") &&
      (pipeline.status === "completed" || pipeline.status === "needsDecision"),
    );
    // Fixing the findings is a follow-up to the thread's latest run.
    if (canFollowUp) sections.push(...notStartedBanner(latest));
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

  // The Plan Gate: the plan's steps, the judge's proposals to take or leave, and the rest of both
  // behind an icon each. The dock's box is for both readers: sent, the planner thinks again;
  // approved, the implementer gets it with the plan.
  function renderPlanGate(pipeline) {
    const st = gateStateFor(pipeline);
    const { plan, planJudge: judge } = pipeline;
    const planner = pipeline.stages?.find((stage) => stage.kind === "plan");
    const steps = plan?.steps ?? [];
    const proposals = judge?.proposals ?? [];
    const gone = (sent) => {
      if (sent) ui.gateState.delete(pipeline.id);
    };

    const discard = holdButton(
      "trash",
      "Discard the plan",
      () => {
        const root = repoRoot?.();
        if (!root) {
          onError("Open the project to discard its plan.");
          return;
        }
        void postGate("api/lane/gate/discard", { repo: root, pipeline: pipeline.id }).then(gone);
      },
      // A double click is not two: nothing brings a discarded plan back.
      {
        key: `gate-discard:${pipeline.id}`,
        disabled: ui.gateBusy,
        ...confirmOf.gateDiscard(null, pipeline.id, { plan: planner?.runId }),
      },
    );
    const approve = pill(
      ui.gateBusy ? "Working…" : "Approve",
      () =>
        void postGate("api/lane/gate/approve", {
          pipeline: pipeline.id,
          acceptedProposals: [...st.checked],
          extraInstructions: st.say.trim() || null,
        }).then(gone),
      {
        main: true,
        icon: "check",
        disabled: ui.gateBusy,
        key: `gate-approve:${pipeline.id}`,
      },
    );
    approve.classList.add("dock-main");
    approve.title = "Start the work. What you wrote goes with the plan.";

    const count = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;
    drawFrame(
      hero({
        tone: "you",
        icon: "plan",
        agent: planner?.agent,
        title: firstLine(plan?.summary) || "The plan is ready",
        sub: [
          steps.length ? count(steps.length, "step") : null,
          proposals.length ? count(proposals.length, "proposal") : null,
          judge?.verdict ? `Judge: ${judge.verdict}` : null,
        ],
      }),
      { tools: [discard], acts: [approve] },
    );
    ui.dom.drawSay({
      key: `gate:${pipeline.id}`,
      focusKey: `gate-extra:${pipeline.id}`,
      placeholder: "Say what to change",
      label: "Instructions for the planner or the implementer",
      value: st.say,
      disabled: ui.gateBusy,
      write: (text) => {
        st.say = text;
      },
      send: {
        label: "Ask for another plan",
        busy: ui.gateBusy,
        run(text) {
          void postGate("api/lane/gate/revise", { pipeline: pipeline.id, feedback: text }).then(
            (sent) => {
              if (!sent || st.say.trim() !== text) return;
              st.say = "";
              render();
            },
          );
        },
      },
    });

    const prose = (text) => markdownView(text, "hub-prose");
    const sections = [];

    // The card on top holds one line of it, and what is approved is read whole.
    const summary = plan?.summary?.trim() ?? "";
    if (summary.length > 72 || summary.includes("\n")) {
      const card = el("div", "work-prose-card");
      card.append(prose(summary));
      sections.push(card);
    }

    if (steps.length > 0) {
      const list = el("ol", "row-card plan-rows");
      steps.forEach((step, index) => {
        const row = el("li", "row-line");
        const text = el("div", "row-text");
        if (step.path) text.append(el("code", "plan-path", step.path));
        text.append(fillInlineMarkdown(el("span"), step.change));
        row.append(el("span", "row-number num", String(index + 1)), text);
        list.append(row);
      });
      sections.push(list);
    }

    if (proposals.length > 0) {
      const list = el("div", "row-card proposal-list");
      for (const prop of proposals) {
        const row = el("div", "row-line proposal-item");
        const on = st.checked.has(prop.id);
        const flip = () => {
          if (on) st.checked.delete(prop.id);
          else st.checked.add(prop.id);
          redrawDetail();
        };
        const text = el("div", "row-text");
        text.append(
          el("span", "proposal-title", prop.title),
          markdownView(prop.detail ?? "", "md-small md-soft"),
        );
        row.append(
          uiIcon("sparkles"),
          text,
          toggleSwitch(`proposal:${pipeline.id}:${prop.id}`, on, flip, {
            label: `Include proposal ${prop.id}: ${prop.title}`,
            disabled: ui.gateBusy,
          }),
        );
        list.append(row);
      }
      sections.push(list);
    }

    const bullets = (items) => prose(items.map((item) => `- ${item}`).join("\n"));
    const peek = (key, icon, label, draw) => ({ key, icon, label, draw });
    const peeks = [
      plan?.approach && peek("approach", "compass", "Approach", () => prose(plan.approach)),
      judge?.critique && peek("judge", "scale", "What the judge says", () => prose(judge.critique)),
      plan?.invariants?.length &&
        peek("rules", "shieldCheck", "What must stay true", () => bullets(plan.invariants)),
      plan?.risks?.length && peek("risks", "alertCircle", "Risks", () => bullets(plan.risks)),
      plan?.tests?.length && peek("tests", "check", "Tests", () => bullets(plan.tests)),
    ].filter(Boolean);
    if (!plan) sections.push(buildArchitectPlanCard(pipeline));
    if (peeks.length > 0) {
      sections.push(
        ...peekRow(peeks, st.peek, (key) => {
          st.peek = key;
          redrawDetail();
        }),
      );
    }

    const ran = (pipeline.stages ?? []).filter((stage) => stage.runId);
    if (ran.length > 0) sections.push(buildStageStepper(pipeline, ran));
    ui.dom.detailBody.replaceChildren(...sections);
  }

  // ---- Inline Single-Run / Stage Inspector (replaces modal popups!) --------------------------

  function renderSingleRunDetail(node, liveRuns) {
    const runId = node.meta?.runId;
    if (!runId) {
      const sig = `pending-stage:${node.key}`;
      if (ui.detailDigest === sig) return;

      ui.detailDigest = sig;
      ui.streamed = [];
      drawFrame(hero({ tone: "rest", icon: "bolt", title: node.label, sub: "Not started yet" }));
      ui.dom.drawFind();
      ui.dom.detailBody.replaceChildren();

      return;
    }

    const view = liveRuns.find((r) => r.id === runId) ?? runs.byId(runId);
    if (!view) {
      renderLoadingRun(runId);

      return;
    }

    ui.activePermissionRunId = isLive(view) ? view.id : null;

    // A pipeline stage's run (the Hub's stage embed) has no thread page of its own: its
    // session's fill shows here while a follow-up would go on from this run.
    const fill = contextFill(runs.contextOfRun(view.id));
    const scopeKey = `single:${runId}`;
    const sig = JSON.stringify([
      scopeKey,
      threadKey([view]),
      view.status,
      fill?.percent ?? null,
      changeMapState(),
      ui.stepPick.get(view.id) ?? null,
      ui.threadOverflowOpen.has(ui.selectedKey),
      ui.detailTab.scope === scopeKey ? ui.detailTab.key : null,
    ]);
    if (sig === ui.detailDigest) {
      for (const write of ui.streamed) write();

      return;
    }

    ui.detailDigest = sig;
    ui.streamed = [];

    const tools = [];
    const acts = [];
    const more = [];
    appendStopButton(acts, view);
    if (hasBeforeSnapshot(view)) {
      tools.push(changesTool(view.id, view.id, `diff:${view.id}`));
      if (changeMapState() === "ready") more.push(changeMapAction(view.id, view.id));
    }

    const said = [view.id, ...(fill ? [contextMeter(fill)] : [])];
    drawFrame(runHero(view, { who: node.label || view.agent, said }), {
      tools,
      acts,
      more,
    });
    ui.dom.drawFind();

    const sections = [];
    appendAttentionCards(sections, view);
    if (view.problem) sections.push(el("div", "hub-banner tone-error", view.problem));
    if (view.effort?.notice) {
      sections.push(el("div", "hub-banner tone-info", view.effort.notice));
    }

    if (view.memoryNotice) sections.push(el("div", "hub-banner tone-info", view.memoryNotice));
    const steps = runSteps(view);
    if (steps) sections.push(steps);
    sections.push(...tabPanel(singleRunTabs(view, node.key), scopeKey));
    ui.dom.detailBody.replaceChildren(...sections);
  }

  function singleRunTabs(view, parentKey = `thread:${view.id}`) {
    const tabs = [
      {
        key: "conversation",
        label: "Conversation",
        draw: () => [renderTurnSection(view, view.followUp ? 1 : 0, true, "conversation", true)],
      },
    ];
    const tools = foldRun(view.entries).items.filter((item) => item.type === "tool");
    if (tools.length > 0) {
      tabs.push({
        key: "steps",
        label: "Steps",
        count: tools.length,
        draw: () => [renderTurnSection(view, view.followUp ? 1 : 0, true, "steps", true)],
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
    const { detailBody } = ui.dom;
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
      notStartedWarning(latest),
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
      drawFrame(hero({ tone: "rest", icon: "shieldCheck", title: "Reading the review…" }));
      ui.dom.drawFind();
      detailBody.replaceChildren();

      return;
    }

    const outcome = reviewOutcome(review);
    const tools = hasBeforeSnapshot(root) ? [changesTool(root.id, latest.id)] : [];
    const options = { candidates, pick: ui.reviewPick, redraw: redrawDetail };
    const again = reviewButton({
      ...options,
      reviewed: true,
      busy,
      start: (slots) => runs.startReview(root.id, slots).finally(redrawDetail),
    });
    drawFrame(
      hero({
        tone: toneOf(outcome.tone),
        icon: "shieldCheck",
        title: outcome.label,
        sub: [`Review of ${root.agent}`, root.id],
        busy: outcome.tone === "busy" || outcome.tone === "live",
      }),
      { tools, acts: [again], drawer: ui.reviewPick.open ? [reviewPicker(options)] : [] },
    );
    ui.dom.drawFind();

    const sections = [];

    if (review.stages?.length) {
      const stagesSec = el("section", "runs-detail-section");
      stagesSec.append(el("div", "hub-subhead", "Reviewers"));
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
    // Fixing the findings is a follow-up to the thread's latest run.
    if (canFollowUp) sections.push(...notStartedBanner(latest));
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

  function appendStopButton(acts, activeRun) {
    if (isLive(activeRun)) {
      const stopping = activeRun.status === "cancelling";
      if (!stopping) {
        ui.forceAtByRun.delete(activeRun.id);
      } else if (!ui.forceAtByRun.has(activeRun.id)) {
        ui.forceAtByRun.set(activeRun.id, Date.now() + (activeRun.forceIn ?? 0));
      }

      const canForce = stopping && Date.now() >= (ui.forceAtByRun.get(activeRun.id) ?? 0);
      const stop = () => void runs.stopRun(activeRun.id);
      const key = `stop:${activeRun.id}`;
      // Stop asks once more, as another repository's does (issue #364); Force stop comes only
      // after a Stop was asked, and the run did not stop.
      const stopBtn = stopping
        ? pill(canForce ? "Force stop" : "Stopping…", stop, { key, disabled: !canForce })
        : confirmPill("Stop", stop, { key, ...confirmOf.runStop(null, activeRun.id) });
      stopBtn.classList.add("stop", "tone-fail", "dock-main");
      stopBtn.dataset.runId = activeRun.id;
      acts.push(stopBtn);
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
    const { detailBody } = ui.dom;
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

    // The thread's agent session, while it is open (a draft or a review beside it runs on an
    // agent of its own, which shows none).
    const fill = contextFill(runs.contextOf(root.id));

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
      notStartedWarning(latest),
      live?.id ?? null,
      live?.status ?? null,
      noteSig,
      reviewKey(review),
      record ?? null,
      onlyHereOf(record),
      busy,
      changeMapState(),
      ui.followSending.has(root.id),
      extrasSig(root.id),
      standingOf(record),
      checksRanOf(record),
      ui.applyConflict.get(root.id) ?? null,
      ui.threadOverflowOpen.has(ui.selectedKey),
      ui.stepPick.get((live ?? latest).id) ?? null,
      fill?.percent ?? null,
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

    const tools = [];
    const acts = [];
    const more = [];
    const drawer = [];
    const sections = [];
    appendStopButton(acts, activeRun);
    appendAttentionCards(sections, live);
    if (latest.problem) sections.push(el("div", "hub-banner tone-error", latest.problem));
    if (!root.review && !root.analysis && !root.remember) {
      sections.push(...notStartedBanner(latest));
    }

    if (hasBeforeSnapshot(root)) {
      tools.push(changesTool(root.id, latest.id, `diff:${root.id}`));
      if (changeMapState() === "ready") more.push(changeMapAction(root.id, latest.id));
    }

    let parts = null;
    if (!turnsOnly) {
      let reviewControl = null;
      if (!root.review && !root.readOnly && !root.analysis && record?.mode !== "read") {
        const choices = reviewerChoices();
        const candidates = reviewCandidates(choices.reviewers, choices.enabled);
        keepPick(ui.reviewPick, root.id, candidates, choices);
        const options = { candidates, pick: ui.reviewPick, redraw: redrawDetail };
        reviewControl = reviewButton({
          ...options,
          reviewed: Boolean(review),
          busy: Boolean(busy),
          start: (slots) => runs.startReview(root.id, slots).finally(redrawDetail),
        });
        if (ui.reviewPick.open) drawer.push(reviewPicker(options));
      }

      if (record) {
        parts = threadParts(root, latest, record, Boolean(busy), {
          reviewControl,
          standing: threadStanding(record, review, null, [latest?.id]),
        });
        tools.push(...parts.tools);
        acts.push(...parts.acts);
        more.push(...parts.more);
        sections.push(...parts.sections);
      } else if (reviewControl) {
        acts.push(reviewControl);
      }

      if (review) sections.push(reviewLink(root.id, review, "Review"));
    }

    if (!busy && !isLive(activeRun)) tools.push(makeDeleteActionButton(root.id, root.id));

    drawFrame(
      runHero(activeRun, {
        who: turnsOnly ? `Run · ${root.agent}` : root.agent,
        said: [root.id, ...(parts?.info ?? []), ...(fill ? [contextMeter(fill)] : [])],
        review,
        settled: wasSettled(record)
          ? readyState(record, standingOf(record), commitsOf(record))
          : null,
      }),
      { tools, acts, more, drawer },
    );
    if (!root.review && !root.analysis && !root.remember) drawFollowUp(root, latest, busy);
    else ui.dom.drawFind();

    const steps = runSteps(activeRun);
    if (steps) sections.push(steps);
    sections.push(...tabPanel(runTabs(root, thread, latest), scopeKey));
    detailBody.replaceChildren(...sections);
  }

  // How full the thread's agent session's context window is, quiet until it nears full.
  function contextMeter(fill) {
    const meter = el("span", `context-meter${fill.high ? " is-high" : ""}`);
    meter.dataset.percent = String(fill.percent);
    meter.setAttribute("role", "meter");
    meter.setAttribute("aria-label", "Context window");
    meter.setAttribute("aria-valuemin", "0");
    meter.setAttribute("aria-valuemax", "100");
    meter.setAttribute("aria-valuenow", String(fill.percent));
    meter.title = `The agent's context window: ${fill.used.toLocaleString()} of ${fill.size.toLocaleString()} tokens${
      fill.high ? ". Nearly full: a fresh agent may do better from here" : ""
    }`;
    const bar = el("span", "context-bar");
    const level = el("span", "context-level");
    level.style.width = `${fill.percent}%`;
    bar.append(level);
    meter.append(bar, `Context ${fill.percent}%`);

    return meter;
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
    ui.stepPick.delete(id);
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
      if (waiting && gate.say.trim() && gate.say.trim() !== gate.given) {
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

    // A tree key: `pipeline:R1`, `thread:R2:review`, or a note's, whose drawer may stay known.
    for (const key of ui.threadOverflowOpen) {
      const id = /^(?:pipeline|thread):([^:]+)/.exec(key)?.[1];
      if (id && !live.has(id) && !knownRunIds.has(id)) ui.threadOverflowOpen.delete(key);
    }

    for (const id of ui.stepPick.keys()) {
      if (!knownRunIds.has(id)) ui.stepPick.delete(id);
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

  // What GitHub says of merging the pull request of thread `record`, as the Hub last read it.
  function standingOf(record) {
    const pr = record?.pullRequest;
    return pr ? prStanding(hubPrOf(Number(prNumberOf(pr.url)))) : null;
  }

  // Whether any check ran on the pull request of thread `record` (hub.js, `checksRanOn`): Mark
  // ready's wording turns on it, and `standingOf` does not tell it.
  function checksRanOf(record) {
    const pr = record?.pullRequest;
    return pr ? checksRanOn(hubPrOf(Number(prNumberOf(pr.url)))) : false;
  }

  // Where the commits of thread `record` stand against its pull request as the Hub last read
  // it (hub.js, `unpushedState`): "none", "push", or "outdated".
  function commitsOf(record) {
    const pr = record?.pullRequest;
    if (!pr) return "none";
    return unpushedState(pr, record.tip, hubPrOf(Number(prNumberOf(pr.url))));
  }

  // Whether thread `record` has commits not pushed that were made on a head its pull request
  // has moved on from since: a push of them is refused.
  const outdatedOf = (record) => commitsOf(record) === "outdated";

  // Whether thread `record` has commits not pushed that a push can send.
  const pushableOf = (record) => commitsOf(record) === "push";

  // What only the worktree of thread `record` holds, asked for while no run changes it.
  function onlyHereOf(record) {
    const live = () => runs.liveRuns().some((run) => runs.liveThread(run.id) === record.id);
    return record && !live() ? runs.onlyHere(record.id) : undefined;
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
      const ours = (comments ?? []).filter((c) => commenterOf(c).ours);
      st.selectedComments = new Set(ours.map((c) => c.id));
    }

    st.commentsError = commentsError;
    st.commentsLoading = false;
    redrawDetail();
  }

  // Runs `act` for thread `threadId`, one at a time; what it throws goes to `fail`, by default
  // the page's error.
  async function busyWhile(threadId, act, fail = onError) {
    const st = prExtrasFor(threadId);
    if (st.actionBusy) return;

    st.actionBusy = true;
    redrawDetail();
    try {
      await act();
    } catch (error) {
      fail(String(error?.message ?? error));
    } finally {
      st.actionBusy = false;
      redrawDetail();
    }
  }

  function runThreadPrAction(threadId, route, payload, sent, fail = onError) {
    return busyWhile(
      threadId,
      async () => {
        await runs.post(route, payload);
        sent?.();
        if (route === "api/thread/pr/merge" || route === "api/thread/pr/state") {
          runs.markListStale?.();
        }

        runs.refreshThread(threadId);
        await Promise.all([runs.sync(), pipelineGate.sync()]);
      },
      fail,
    );
  }

  // Merges the pull request of thread `threadId` with a merge commit and cleans the thread up:
  // its own Merge, and the Merge of the Hub item's Merge stage. A refusal goes to `fail`.
  function mergeThreadPr(threadId, fail = onError) {
    const payload = { thread: threadId, method: "merge", cleanup: true };
    return runThreadPrAction(threadId, "api/thread/pr/merge", payload, null, fail);
  }

  function applyThreadWithConflictRecovery(threadId, { threeWay = false } = {}) {
    return busyWhile(threadId, async () => {
      try {
        await runs.post(
          "api/thread/apply",
          runs.endingBody(
            threadId,
            threeWay ? { thread: threadId, threeWay: true } : { thread: threadId },
          ),
        );
        ui.applyConflict.delete(threadId);
        runs.refreshThread(threadId);
        await runs.sync();
      } catch (error) {
        const msg = String(error?.message ?? error);
        // Only changes that do not fit the files (src/error.rs, `ApplyConflict`) have a
        // three-way merge to offer; a thread that left no commit, or changed in its worktree,
        // has not.
        if (!threeWay && msg.includes("do not fit your working tree")) {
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

  // Where the review of the pull request of thread `record` stands (timeline-model.js,
  // `reviewStanding`, which the Hub's Review stage reads too): its own `review` by the
  // settings' reviewers, a review stage of `pipeline`, a read-only review of the pull request
  // among the pipelines, a fix of it, or what GitHub decided. `workIds` are the runs that could
  // change the work, the thread's turns and the pipeline's stages that write: a review before
  // the last of them is of older work.
  function threadStanding(record, review, pipeline, workIds) {
    const number = Number(prNumberOf(record?.pullRequest?.url)) || null;
    const ofPr = (each) => each.kind === "pullRequest" && each.number === number;
    const others = number ? pipelineGate.pipelines().filter(ofPr) : [];
    const newest = (list) =>
      list.reduce(
        (best, each) => (!best || (each.createdAt ?? 0) > (best.createdAt ?? 0) ? each : best),
        null,
      );
    const readers = others.filter((each) => !each.writablePr);
    const reader = newest(readers.filter((each) => each.prReviewSubmitted)) ?? newest(readers);
    const fix = pipeline?.writablePr ? pipeline : newest(others.filter((each) => each.writablePr));
    const submitted = reader?.prReviewSubmitted ?? pipeline?.prReviewSubmitted ?? null;
    const prItem = number ? hubPrOf(number) : null;
    const pr = record?.pullRequest ?? null;
    const runAt = (id) => Number(String(id ?? "").slice(1)) || 0;

    return reviewStanding({
      postFix: summarizePostFixReview(review),
      lane: [pipeline],
      reader,
      submitted,
      posted: evaluatePostedPrReview({
        reviewSubmitted: submitted,
        fixPipeline: fix,
        thread: record,
        prItem,
        pr,
        ahead: pushableOf(record),
      }),
      prItem,
      workAt: Math.max(0, ...(workIds ?? []).map(runAt)),
      fixNewer: Boolean(fix && reader && (fix.createdAt ?? 0) >= (reader.createdAt ?? 0)),
    });
  }

  // What can be done with the work of thread `root`, from its `record`: `info` for the quiet line
  // of the card, `tools`, `acts` and `more` for the dock, and `sections` for what is open or
  // failed. One action is the main one: what brings the work a step on. `infoOnly` while the
  // pipeline still goes. `standing` is where the review of its pull request stands
  // (`threadStanding`): until one is done, the review leads a draft, not Mark ready, which
  // reviews nothing, and while what one found is open nothing leads.
  function threadParts(
    root,
    latest,
    record,
    busy,
    {
      reviewControl = null,
      standing = null,
      isIssuePipeline = false,
      infoOnly = false,
      pipeline = null,
    } = {},
  ) {
    const parts = { info: [], tools: [], acts: [], more: [], sections: [] };
    const { tools, acts, more, sections } = parts;
    const pr = record.pullRequest;
    const prNumber = prNumberOf(pr?.url);
    const prBusy = Boolean(record.pullRequestWork && record.pullRequestWork.kind !== "failed");
    const extras = prExtrasFor(root.id);
    const disabled = busy || prBusy || extras.actionBusy;

    if (record.branch) {
      const name = el("code", "runs-branch-name", record.branch);
      name.title = record.branch;
      parts.info.push(name);
    }

    const safePrUrl = webUrl(pr?.url);
    if (safePrUrl) {
      const link = el("a", "md-link", prNumber ? `PR #${prNumber}` : "PR");
      link.href = safePrUrl;
      link.rel = "noopener noreferrer";
      link.title = `${pr.state}${pr.isDraft ? ", draft" : ""} · open on GitHub`;
      parts.info.push(link);
    }

    if (infoOnly) return parts;

    const isReadOnly = Boolean(root.readOnly || record.mode === "read");
    const actionable = record.state === "open" || record.state === "evicted";
    const main = (button) => {
      button.classList.add("dock-main");
      return button;
    };
    const cleanup = (label) =>
      confirmPill(label, () => void busyWhile(root.id, () => runs.endThread(root.id, "discard")), {
        key: `discard:${root.id}`,
        ...confirmOf.threadDiscard(root.id, { tip: record.tip, readOnly: isReadOnly }),
        disabled,
        icon: "trash",
      });
    const openPr = (isMain) =>
      pill("Open PR", () => void busyWhile(root.id, () => runs.openPullRequest(root.id)), {
        key: `pr:${root.id}`,
        main: isMain,
        tone: isMain ? "cyan" : null,
        disabled,
        icon: "pr",
      });
    const apply = (isMain) => {
      const button = pill("Apply", () => void applyThreadWithConflictRecovery(root.id), {
        key: `${isMain ? "apply" : "apply-local"}:${root.id}`,
        main: isMain,
        disabled,
        icon: "check",
      });
      button.title = "Write these changes into your own files";
      return button;
    };
    const onPr = (label, route, options, extra = {}) =>
      pill(label, () => void runThreadPrAction(root.id, route, { thread: root.id, ...extra }), {
        disabled,
        ...options,
      });

    // A merge of the base branch that Postil started and a turn left unfinished: the thread
    // is not pushed, applied or discarded half merged, so the ways on are here. Drawn as the
    // banner of an Apply that conflicted is: what stands in the way, then what to do.
    if (actionable && Array.isArray(record.mergeUnderWay)) {
      const left = record.mergeUnderWay;
      const banner = el("div", "runs-conflict-banner");
      const copy = el("div", "runs-conflict-copy");
      copy.append(
        el("strong", "", "A merge of the base branch is under way"),
        el(
          "span",
          "meta",
          left.length === 0
            ? "Every path is resolved, and nothing is committed yet."
            : `Conflicts are left in ${left.join(", ")}.`,
        ),
      );
      const ways = el("div", "runs-conflict-actions");
      if (pr?.state === "open") {
        ways.append(
          pill(
            "Resolve conflicts",
            () =>
              void runThreadPrAction(root.id, "api/thread/resolve-conflicts", {
                thread: root.id,
                latestRun: latest.id,
              }),
            { main: true, disabled, icon: "bolt", key: `resolve:${root.id}` },
          ),
        );
      }

      const back = confirmPill(
        "Take the merge back",
        () => void runThreadPrAction(root.id, "api/thread/take-back-merge", { thread: root.id }),
        { key: `take-back:${root.id}`, ...confirmOf.takeBack(root.id), disabled, icon: "trash" },
      );
      back.title =
        "Abort the merge: the branch goes back to where it was, and what was resolved is kept under a ref";
      ways.append(back);
      banner.append(copy, ways);
      sections.push(banner);
    }

    if (actionable && isReadOnly) {
      more.push(cleanup("Clean up"));
    } else if (actionable && !pr && !busy && record.tip && record.tip === record.fork) {
      // Nothing was changed: what is left is to write to the agent, or to drop it. The rest stays
      // at hand, for a commit the engineer made in the worktree.
      if (reviewControl) more.push(reviewControl);
      const quiet = apply(false);
      quiet.title =
        "The thread left no commit: Apply writes only a commit you made in its worktree";
      more.push(quiet, openPr(false), cleanup("Discard"));
    } else if (actionable && !pr) {
      if (reviewControl) acts.push(reviewControl);
      // An issue's work goes to GitHub, a note's into the engineer's own files.
      acts.push(main(isIssuePipeline ? openPr(true) : apply(true)));
      more.push(isIssuePipeline ? apply(false) : openPr(false), cleanup("Discard"));
    } else if (actionable && pr.state === "open") {
      const ahead = pushableOf(record);

      // Made on a head the pull request moved on from: nothing to push, only to read or drop.
      const outdated = outdatedOf(record);
      const isDraft = pr.isDraft !== false;

      // While a merge is under way its banner holds the ways on: nothing leads over it, and
      // Push and Mark ready, which the server refuses half merged, are not put forward.
      const merging = Array.isArray(record.mergeUnderWay);
      // Out of date, nothing leads either: no push can send the commits, and a merge, which
      // would end the thread, is refused while they are not pushed.
      const next = merging || outdated ? null : prNextStep({ ahead, isDraft, standing });
      const unreviewed = next === "review" || next === "fix";

      // Nothing is the main thing to do while the checks run or fail; Merge stays at hand.
      const held = !["clear", null].includes(standingOf(record));

      // New commits are reviewed before they are pushed; otherwise a review is the rarer wish.
      if (reviewControl && !unreviewed) (ahead ? acts : more).push(reviewControl);
      const buttons = {
        push: outdated
          ? null
          : onPr("Push", "api/thread/pr/push", {
              key: `push:${root.id}`,
              main: next === "push",
              tone: next === "push" ? "cyan" : null,
              icon: "cloud",
            }),
        ready:
          isDraft && !outdated
            ? markReadyPill({
                standing,
                main: next === "ready",
                checksRan: checksRanOf(record),
                key: `ready:${root.id}`,
                armKey: confirmOf.threadMarkReady(root.id),
                disabled,
                run: () =>
                  void runThreadPrAction(root.id, "api/thread/pr/ready", { thread: root.id }),
              })
            : null,
        merge: outdated
          ? null
          : confirmPill("Merge", () => void mergeThreadPr(root.id), {
              key: `merge:${root.id}`,
              ...confirmOf.threadMerge(root.id, { head: pr?.lastPushed }),
              main: next === "merge" && !held,
              tone: next === "merge" && !held ? "cyan" : null,
              disabled,
              icon: "gitMerge",
            }),
      };
      for (const [id, button] of Object.entries(buttons)) {
        if (button && id !== next && !(id === "ready" && unreviewed)) more.push(button);
      }

      if (unreviewed) {
        // Mark ready stands by the review, asking twice; with no reviewer to start, alone.
        // What a review found is dealt with in its own section: nothing leads over that.
        acts.push(buttons.ready);
        if (reviewControl && next === "review") {
          reviewControl.classList.add("is-main");
          reviewControl.firstChild.prepend(uiIcon("shieldCheck"));
          acts.push(main(reviewControl));
        } else if (reviewControl) {
          acts.push(reviewControl);
        }
      } else if (next) {
        acts.push(next === "merge" && held ? buttons.merge : main(buttons[next]));
      }

      tools.push(
        iconButton("shieldCheck", "Checks", () => void toggleThreadChecks(root.id, pr.url), {
          key: `checks:${root.id}`,
          pressed: extras.checksOpen,
        }),
      );
      if (prNumber) {
        const toggle = () => void toggleThreadComments(root.id, Number(prNumber));
        const options = { key: `comments:${root.id}`, pressed: extras.commentsOpen };
        tools.push(iconButton("ask", "Comments", toggle, options));
      }

      more.push(
        apply(false),
        onPr("Refresh", "api/thread/pr/state", { key: `refresh-pr:${root.id}`, icon: "refresh" }),
      );
      // Out of date, dropping the work is what is left to do with it, at hand.
      (outdated ? acts : more).push(cleanup("Discard"));
    } else if (actionable) {
      // Merged or closed, with local commits or edits that are nowhere else.
      const ahead = isAhead(record);
      parts.info.push(ahead ? "commits not pushed are kept" : "worktree is kept");
      if (ahead) acts.push(apply(false));
      acts.push(cleanup("Clean up"));
    }

    // Reactive conflict recovery: only surface 3-Way Apply when a standard Apply actually fails.
    const conflictError = ui.applyConflict.get(root.id);
    if (conflictError && actionable && !isReadOnly) {
      const recovery = el("div", "runs-conflict-banner");
      const copy = el("div", "runs-conflict-copy");
      copy.append(
        el("strong", "", "Your files changed in the same places"),
        el("span", "meta", conflictError),
      );
      const recoveryBtns = el("div", "runs-conflict-actions");
      const threeWayBtn = pill(
        "Merge both",
        () => void applyThreadWithConflictRecovery(root.id, { threeWay: true }),
        { main: true, disabled },
      );
      threeWayBtn.title = "Apply with a three-way merge; what conflicts is marked in the files";
      const dismissBtn = pill("Dismiss", () => {
        ui.applyConflict.delete(root.id);
        redrawDetail();
      });
      recoveryBtns.append(threeWayBtn, dismissBtn);
      recovery.append(copy, recoveryBtns);
      sections.push(recovery);
    }

    // What Autopilot did not do for its own pipeline, and why; its failure is said once.
    const standsAt = { hasPr: Boolean(pr), ahead: pushableOf(record), ended: !actionable };
    const stepNote = autopilotStepNote(pipeline, standsAt);
    const prError = record.pullRequestWork?.kind === "failed" ? record.pullRequestWork.error : null;
    if (prError !== null && prError !== stepNote?.why) {
      const banner = el("div", "hub-banner tone-error", `PR error: ${prError}`);
      // What the failing command said, when the error says it in plain words.
      if (record.pullRequestWork.detail) banner.title = record.pullRequestWork.detail;
      sections.push(banner);
    }

    if (stepNote) {
      const note = el("div", `hub-banner tone-${stepNote.tone} autopilot-step`, stepNote.text);
      // What the failing command said, when its error, the note's reason, says it in words.
      if (stepNote.why === prError && record.pullRequestWork.detail) {
        note.title = record.pullRequestWork.detail;
      }
      sections.push(note);
    }

    const onlyHere = onlyHereText(onlyHereOf(record));
    if (onlyHere) {
      sections.push(el("div", "hub-banner tone-info only-here", onlyHere));
      runs.saidOnlyHere(record.id);
    }

    const checked = ownCheckNote(pipeline, { ...standsAt, tip: record.tip });
    if (checked)
      sections.push(el("div", `hub-banner tone-${checked.tone} own-check`, checked.text));

    const doing = pullWorkText(record.pullRequestWork);
    if (doing) sections.push(el("div", "hub-banner tone-info", doing));

    if (pr?.state === "open" && extras.checksOpen) {
      const ciBox = el("div", "row-card runs-findings-list");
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
          const fixBtn = pill(
            "Fix with an agent",
            () =>
              void runThreadPrAction(root.id, "api/thread/fix-ci", {
                thread: root.id,
                latestRun: latest.id,
              }),
            { main: true, tone: "magenta", disabled, icon: "bolt", key: `fix-ci:${root.id}` },
          );
          ciBox.append(fixBtn);
        }
      }
      sections.push(ciBox);
    }

    if (pr?.state === "open" && extras.commentsOpen) {
      const cBox = el("div", "row-card runs-findings-list");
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
        const address = () => {
          const chosen = chosenComments();
          if (chosen.length === 0) return;
          void runThreadPrAction(
            root.id,
            "api/thread/address-comments",
            { latestRun: latest.id, comments: chosen },
            () => extras.selectedComments.clear(),
          );
        };
        const addrBtn = pill("Address with an agent", address, {
          main: true,
          tone: "magenta",
          disabled: disabled || !anyChosen(),
          icon: "bolt",
          key: `address:${root.id}`,
        });
        if (extras.comments.some((c) => !commenterOf(c).ours)) {
          const hint =
            "Comments from outside the repository are shown as the agent gets them. Read one before you tick it.";
          cBox.append(el("p", "hub-insp-hint", hint));
        }

        for (const c of extras.comments) {
          const commenter = commenterOf(c);
          const row = el("div", "proposal-item");
          const cb = postilCheckbox({
            checked: extras.selectedComments.has(c.id),
            ariaLabel: `Select comment by ${c.author || "reviewer"}, ${commenter.says}`,
            onChange: (checked) => {
              if (checked) extras.selectedComments.add(c.id);
              else extras.selectedComments.delete(c.id);
              addrBtn.disabled = disabled || !anyChosen();
            },
          });
          const where = c.path
            ? `${c.path}${c.line ? `:${c.line}` : ""}${c.outdated ? " (outdated)" : c.before ? " (before the change)" : ""}`
            : "General";
          const infoEl = el("div", "proposal-text");
          infoEl.append(
            el("div", "proposal-title", `@${c.author || "reviewer"} · ${where}`),
            el("div", commenter.ours ? "meta" : "meta tone-attention", commenter.says),
            // Read before it is ticked, so whole: Markdown would hide a part of it.
            commenter.ours
              ? markdownView(c.body, "md-small")
              : el("div", "comment-source", asSent(c.body)),
          );
          row.append(cb, infoEl);
          cBox.append(row);
        }

        cBox.append(addrBtn);
      }
      sections.push(cBox);
    }

    return parts;
  }

  function runTabs(root, thread, latest) {
    const newestFirst = thread.map((turn, index) => ({ turn, index })).reverse();
    const tabs = [
      {
        key: "conversation",
        label: "Conversation",
        draw: () =>
          newestFirst.map(({ turn, index }) =>
            renderTurnSection(turn, index, turn === latest, "conversation", thread.length === 1),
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
              ? [renderTurnSection(turn, index, turn === latest, "steps", thread.length === 1)]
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

  function renderTurnSection(turn, index, summed, tab, bare = false) {
    return buildTurnSection({ turn, index, summed, tab, runs, streamed: ui.streamed, bare });
  }

  // The warning over a follow-up to `latest` while its agent is not started in its repository,
  // as the run dialog's box says it (`notStartedWarning`): none otherwise.
  function notStartedBanner(latest) {
    const warning = notStartedWarning(latest);
    return warning ? [el("div", "hub-banner", warning)] : [];
  }

  // The dock's box as the one to go on with: `busy` is why nothing can be sent now, or null or
  // empty (`busyThread`) when it can.
  function drawFollowUp(root, latest, busy) {
    const sending = ui.followSending.has(root.id);
    const label = `Write to ${root.agent}`;
    ui.dom.drawSay({
      key: `follow:${root.id}`,
      placeholder: busy || (sending ? "Sending…" : label),
      label,
      value: ui.followDrafts.get(root.id) ?? "",
      disabled: Boolean(busy) || sending,
      write: (text) => ui.followDrafts.set(root.id, text),
      send: {
        label: "Send",
        busy: Boolean(busy) || sending,
        async run(text) {
          if (ui.followSending.has(root.id)) return;

          ui.followSending.add(root.id);
          const key = ui.selectedKey;
          redrawDetail();
          try {
            await runs.post("api/run/follow", { of: latest.id, text });
            ui.followDrafts.delete(root.id);
            ui.followSent = { key, after: latest.id };
          } catch (error) {
            onError(String(error?.message ?? error));
          } finally {
            ui.followSending.delete(root.id);
            redrawDetail();
          }
        },
      },
    });
  }

  // ---- Selection Helpers ---------------------------------------------------------------------

  function selectKey(key) {
    notesView.clearUnchangedEdit(key?.startsWith("note:") ? key.slice(5) : null);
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
      liveThread: (id) => runs.liveThread(id),
    });
  }

  // Shows `selectionKey` in `hostEl`, at the part of it last opened there unless `atRoot`: a
  // stage picked in the Hub's row shows that stage's own view.
  function mountEmbedded(hostEl, selectionKey, { prViewTab = null, atRoot = false } = {}) {
    if (!hostEl) return;

    ensureShell(hostEl);
    if (ui.embeddedHost && ui.embeddedRootKey && ui.selectedKey) {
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

    if (atRoot) {
      ui.embeddedSubKeyByRoot.delete(selectionKey);
      if (ui.selectedKey !== selectionKey) {
        ui.selectedKey = selectionKey;
        ui.detailDigest = null;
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
    ui.selectedKey = null;

    // Left: a thread come back to is drawn at rest.
    forgetArmed();
    ui.detailDigest = null;
    ui.dom?.shell.remove();
    ui.activePermissionRunId = null;
    syncClock(false);
  }

  return {
    mountEmbedded,
    unmountEmbedded,
    isEmbedded: () => ui.embeddedHost !== null,
    // Starts the settings' reviewers on thread `id`.
    startReview: (id) => runs.startReview(id),
    // Marks the draft pull request of thread `id` ready.
    markThreadReady: (id) => runThreadPrAction(id, "api/thread/pr/ready", { thread: id }),
    // Merges the pull request of thread `id`, as its own Merge does; a refusal goes to `fail`.
    mergeThread: mergeThreadPr,
    // Shows what pipeline `id` changed, from its first commit to its last.
    showChangesOf(id) {
      const pipeline = pipelineGate.pipelines().find((each) => each.id === id);
      if (!pipeline?.implementRunId) return;

      const views = runs.knownViews();
      const turns = views.length ? threadOf(pipelineTailId(pipeline), views).slice(1) : [];
      const to = pipelineChangesToId(pipeline, turns, reviewOf(pipeline.id, views));
      showChanges(pipeline.implementRunId, to);
    },
    // Closes what is open over the dock, and whether anything was.
    closeDrawer() {
      if (!ui.embeddedHost || !ui.dom || ui.dom.drawer.hidden) return false;

      ui.threadOverflowOpen.delete(ui.selectedKey);
      ui.reviewPick.open = false;
      redrawDetail();

      return true;
    },
    inboxData,
    selectKey,
    selectNode(node) {
      if (node?.key) selectKey(node.key);
    },
    selectPipeline(id) {
      selectKey(`pipeline:${id}`);
    },
    selectPrReview(id) {
      ui.prViewTab.set(id, "review");
      selectKey(`pipeline:${id}`);
    },
    selectPlanGate(id) {
      selectKey(`pipeline:${id}`);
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

      ui.selectedKey = holder.key;
      ui.detailDigest = null;
      if (isRendered()) render();
    },
    render,
    badgeState,
  };
}
