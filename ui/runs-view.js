// The embedded Work workbench: renders inline inside the Unified Hub's right column. Handles
// pipelines (Plan & Gate, Run/Audit, Review, PR Review & Submit), note/ask threads (Turns,
// Follow-ups, Peer Reviews + reviewer stages), individual stage/turn run logs inline, and Open
// Margin Notes without a second sidebar or forced modals.

import { answerWith } from "./decision-options.js";
import { planGate } from "./runs-view-gate.js";
import {
  ACT_THERE,
  banner,
  buildArchitectPlanCard,
  buildDecisionSection,
  contextMeter,
  isKeyOf,
  isOpenWork,
  leads,
  pipelineChangesToId,
  prose,
  readyState,
  section,
  titleLine,
  wasSettled,
} from "./runs-view-parts.js";
import { threadWork } from "./runs-view-thread.js";
import {
  confirmPill,
  demote,
  hero,
  holdButton,
  iconButton,
  mainPill,
  pill,
  stepsCard,
  toneOf,
} from "./cockpit-parts.js";
import { permissionCard, pickKey, pickOptions, reviewControls, tabBar } from "./dialog-parts.js";
import {
  countText,
  el,
  errorText,
  focusUnlessTyping,
  keepFocus,
  plainButton,
  statusIcon,
} from "./dom.js";
import { forgetArmed } from "./second-click.js";
import { showToast } from "./toast.js";
import { agentLogoIcon, uiIcon } from "./ui-icons.js";
import { confirmOf } from "./confirm-keys.js";
import { shortPlace } from "./note-place.js";
import { isLongText } from "./markdown-view.js";
import { notesPanel } from "./notes-panel.js";
import { whoRuns } from "./effort.js";
import { itemFrame, linksKey } from "./item-frame.js";
import { prReviewPanel } from "./pr-review-panel.js";
import { keptQuestion } from "./question-form.js";
import { collectPrPipelines } from "./reviews-overview.js";
import { foldRun } from "./run-fold.js";
import {
  contextFill,
  elapsed,
  hasBeforeSnapshot,
  iconKind,
  isLive,
  openPermission,
  statusLine,
  statusWord,
} from "./run.js";
import { canRetryPipeline, pipelineStatusLabel } from "./runs-overview.js";
import { canEditPlan, canSkipJudge, isDecisionAnswered } from "./pipeline-rules.js";
import { isLaneEditDirty } from "./plan-editor.js";
import {
  buildFindingsSectionView,
  formatFindingsFixPrompt,
  isOpenFinding,
  writeRulings,
} from "./runs-view-findings.js";
import {
  buildChecksList,
  buildPlanList,
  buildTurnSection,
  formatClearDoneToast,
  formatFreedBytes,
} from "./runs-view-turns.js";
import { laneReviewed } from "./review-standing.js";
import { threadEnd, threadOf } from "./run-threads.js";
import { reportOf } from "./run-reply.js";
import { reviewKey, reviewOf, reviewOutcome, stageReason } from "./run-review.js";
import {
  isStep,
  liveRunDoing,
  noteStatus,
  notStartedWarning,
  prLiveRunKey,
  runSummary,
  threadKey,
} from "./status.js";
import { ancestorsOf, findTreeNode } from "./work-tree-nav.js";
import { pipelineTailId } from "./work-tree-pipeline.js";
import { summarizeRuns } from "./work-tree-runs.js";
import { workSummary } from "./work-summary.js";
import { buildWorkTree, workBadgeState } from "./work-tree.js";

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

const pipelineName = ({ kind, number }) => `${kind === "pullRequest" ? "PR" : "Issue"} #${number}`;

// Whether `pipeline` only reviews its pull request.
const isReadOnlyPr = (pipeline) => pipeline.kind === "pullRequest" && !pipeline.writablePr;

// Whether a follow-up can go on with the work of pipeline `pipeline`, whose thread is `record`.
const takesFollowUp = (pipeline, record) =>
  isOpenWork(record) &&
  (pipeline.status === "completed" ||
    (pipeline.status === "needsDecision" && !pipeline.inOtherWindow));

// How far what scrolls fades under the card on top, in px: `scroll-padding-top` of
// `.runs-detail-body` (ui/styles/work.css).
const TOP_FADE = 16;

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
  // The merge of the Hub's pull request item `pull` was asked for.
  onMergeAsked = () => {},
  // What a Merge of it asks first in place of "Confirm merge", or null.
  mergeQuestion = () => null,
  // Where the review of an open draft pull request stands and the way to mark it ready
  // (hub-item-actions.js, `draftReviewStep`), or null.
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
    // The message just sent, `{ key, after, turn, at }`: the item it is of, the turn it answers,
    // and once its own turn was brought into view, that one's run and where the detail was
    // scrolled to, else null. A review's findings may stand over that turn, and what is read later
    // may push it down: it is held in view until the engineer scrolls, clicks or types there.
    followSent: null,
    // Where the detail was last scrolled to for what is read to stay in place, and by how much
    // of a pixel that missed (`holdPart`).
    held: { scroll: 0, off: 0 },
    forceAtByRun: new Map(),
    gateState: new Map(),
    // The plans of lanes being changed by hand, by pipeline (runs-view-gate.js).
    planEdits: new Map(),
    gateBusy: false,
    prExtras: new Map(),
    prViewTab: new Map(),
    // Whether what a pipeline was asked is open, by its id: once the engineer opened or closed it.
    askedOpen: new Map(),
    applyConflict: new Map(),
    threadOverflowOpen: new Set(),
    activePermissionRunId: null,
    findingSelection: new Map(),
    fixingFindings: new Set(),
    embeddedSubKeyByRoot: new Map(),
    cleaning: false,
  };

  // Has the server delete work by `route`, one delete at a time, and reads what is left. `refused`
  // gets a response that said no, `forget` drops what the view kept of it, and `say` puts the
  // server's report in words.
  async function deleteWork(route, body, { refused = null, forget = null, say }) {
    if (ui.cleaning) return;
    ui.cleaning = true;
    try {
      const response = await fetch(route, { method: "POST", body: JSON.stringify(body) });
      if (!response.ok) {
        await refused?.(response);
        throw new Error(await response.text());
      }

      const report = await response.json();
      runs.deleted(report?.deletedRuns);
      forget?.();
      ui.detailDigest = null;
      await Promise.all([runs.reload(), pipelineGate.sync()]);
      onListChange();
      onWorkDeleted?.();
      showToast(say(report));
    } catch (error) {
      onError(errorText(error));
    } finally {
      ui.cleaning = false;
    }
  }

  async function deleteWorkItem(id, label = id) {
    if (!id) return;

    await deleteWork("api/work/delete", runs.endingBody(id, { id }), {
      refused: (response) => runs.noteRefused(id, response),
      forget() {
        if (ui.selectedKey && isKeyOf(ui.selectedKey, id)) ui.selectedKey = null;
        pruneWorkItemUi(id);
      },
      say(report) {
        const freed = formatFreedBytes(report?.freedBytes ?? 0);
        return `Deleted ${label || id}${freed ? ` (${freed} freed)` : ""}.`;
      },
    });
  }

  const clearDoneWork = () => deleteWork("api/work/clear-done", {}, { say: formatClearDoneToast });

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

  const { gatePeek, renderPlanGate, renderPlanEditor, editButton, skipJudgeButton } = planGate({
    ui,
    runs,
    pipelineGate,
    repoRoot,
    drawFrame,
    render,
    redrawDetail,
    buildStageStepper,
    onError,
  });

  const {
    standingOf,
    checksRanOf,
    commitsOf,
    onlyHereOf,
    extrasSig,
    runThreadPrAction,
    mergeThreadPr,
    threadStanding,
    threadParts,
  } = threadWork({
    ui,
    runs,
    pipelineGate,
    hubPrOf,
    redrawDetail,
    latestAfter,
    onMergeAsked,
    mergeQuestion,
    onError,
  });

  const summary = workSummary({ repoRoot, showChanges, onRead: redrawDetail });

  function ensureShell(hostEl = ui.embeddedHost) {
    if (ui.dom) return;

    ui.dom = itemFrame(hostEl, { findButton });

    // At work in the detail, the engineer would have it move under the pointer.
    for (const act of ["pointerdown", "keydown"]) {
      ui.dom.detailBody.addEventListener(act, () => {
        if (ui.followSent?.turn) ui.followSent = null;
      });
    }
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
    const open = ui.threadOverflowOpen.has(key);
    const all = [...(links ? dockLinks() : []), ...tools];
    if (more.length > 0) {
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
    const shown = open ? [...drawer, ...more] : drawer;
    dom.drawer.replaceChildren(...shown);
    dom.drawer.hidden = shown.length === 0;
  }

  // Draws a view that has no box to write in: what `drawFrame` takes, and `sections` under it.
  function drawView(head, frame = {}, sections = []) {
    drawFrame(head, frame);
    ui.dom.drawFind();
    ui.dom.detailBody.replaceChildren(...sections);
  }

  // Whether what is drawn is still what `sig` says, with only the replies under way to go on
  // with. If not, the caller draws it anew.
  function stillDrawn(sig) {
    if (sig === ui.detailDigest) {
      for (const write of ui.streamed) write();

      return true;
    }

    ui.detailDigest = sig;
    ui.streamed = [];

    return false;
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

    cachedBadgeSnapshot = readBadgeState();

    if (notifyInbox) onListChange();

    const moved = ui.selectedKey !== ui.shownKey;
    ui.shownKey = ui.selectedKey;

    // Another thread or part: what was armed in the one left is not armed here.
    if (moved) forgetArmed();
    const sentAt = ui.followSent?.at ?? null;
    if (sentAt !== null && ui.dom.detailBody.scrollTop !== sentAt) ui.followSent = null;
    const reading = moved ? null : partBeingRead();
    keepFocus(ui.embeddedHost, () =>
      renderDetailPane(tree, pipelines, liveRuns, knownViews, notes),
    );
    if (moved) ui.dom.detailBody.scrollTop = 0;
    if (reading) holdPart(reading);
    showSentTurn();
    syncClock(liveRuns.length > 0);
  }

  const turnSections = () => [...ui.dom.detailBody.querySelectorAll(".runs-turn-section")];

  // The parts of the page that are held in place as they are read, each found again after a draw by
  // its name there: a turn, the findings, a review's comments, the steps under an answer.
  const readParts = () => [...ui.dom.detailBody.querySelectorAll("[data-read]")];

  // How far `part` stands under the top of what shows of the detail, where the fade over it ends
  // and what is brought into view stops.
  const underTop = (part) =>
    part.getBoundingClientRect().top - ui.dom.detailBody.getBoundingClientRect().top - TOP_FADE;

  // The part at the top of the detail once scrolled to, `{ name, at }`, or null: a newer turn, or
  // more of a reply, is drawn over it, and would push it down as it is read.
  function partBeingRead() {
    if (ui.dom.detailBody.scrollTop === 0) return null;

    const parts = readParts().filter((part) => underTop(part) + part.offsetHeight > 0);
    // The innermost across the top, else the next under it: over the first of all, nothing is held.
    const read = parts.findLast((part) => underTop(part) < 1) ?? parts[0];
    if (!read || underTop(readParts()[0]) >= 1) return null;

    // What the last hold missed by is made up for, or a long reply's many draws would add it up.
    const { scroll, off } = ui.held;
    const missed = scroll === ui.dom.detailBody.scrollTop ? off : 0;

    return {
      name: read.dataset.read,
      at: underTop(read) - missed,
      line: lineBeingRead(read, missed),
    };
  }

  // The first line of the diff `part` that shows under the top, `{ node, at }`, or null: a finding
  // that comes in stands between its lines, where the part's own top does not tell of it. `missed`
  // is by how much the last hold did.
  function lineBeingRead(part, missed) {
    const lines = part.querySelectorAll(".changes-line");
    let [from, to] = [0, lines.length];
    while (from < to) {
      const middle = (from + to) >> 1;
      if (underTop(lines[middle]) >= 0) to = middle;
      else from = middle + 1;
    }

    const node = lines[from];

    return node ? { node, at: underTop(node) - missed } : null;
  }

  // Has `draw` write more of a reply, outside a render, with what is read held in its place. The
  // message just sent stays the one in view (`showSentTurn`).
  function drawHeld(draw) {
    const reading = partBeingRead();
    const sent = ui.followSent;
    const isSentInView = sent !== null && sent.at === ui.dom.detailBody.scrollTop;
    draw();
    if (reading) holdPart(reading);
    if (isSentInView) sent.at = ui.dom.detailBody.scrollTop;
  }

  // Scrolls the detail so that the part `name` stands `at` under its top again, or `line` of it
  // where it did while it is there, within the pixel a scroll is rounded to.
  function holdPart(reading) {
    const isLine = Boolean(reading.line?.node.isConnected);
    const { at } = isLine ? reading.line : reading;
    const part = isLine
      ? reading.line.node
      : readParts().find(({ dataset }) => dataset.read === reading.name);
    if (!part) return;

    const { detailBody } = ui.dom;
    const moved = underTop(part) - at;
    if (Math.abs(moved) >= 1) detailBody.scrollTop += moved;
    // Missed by more, the detail ended before there: what is read now is where it stands.
    const off = underTop(part) - at;
    ui.held = { scroll: detailBody.scrollTop, off: Math.abs(off) < 1 ? off : 0 };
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
    // Once found it is that one: a review started since draws its run over it.
    const turn = turnSections().find(({ dataset: { run } }) =>
      sent.turn ? run === sent.turn : numberOf(run) > numberOf(sent.after),
    );
    if (!turn) return;

    sent.turn = turn.dataset.run;
    turn.scrollIntoView({ block: "start" });
    sent.at = ui.dom.detailBody.scrollTop;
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

  // The way from the item to the part `key` of it, itself last: `{ key, label }` each.
  function trailTo(tree, key) {
    if (!key) return [];
    if (!key.startsWith("note:")) return ancestorsOf(tree, key);

    const parents = ancestorsOf(tree, ui.noteParentKey);
    const from = parents.length > 0 ? parents : [{ key: "open-notes", label: "Open Notes" }];

    return [...from, { key, label: key.slice(5) }];
  }

  function renderBreadcrumbs(tree, key) {
    const { breadcrumbs } = ui.dom;
    const trail = trailTo(tree, key);
    breadcrumbs.hidden = trail.length <= 1;
    if (breadcrumbs.hidden) {
      breadcrumbs.replaceChildren();

      return;
    }

    const items = [];
    trail.forEach((crumb, idx) => {
      if (idx > 0) items.push(el("span", "work-crumb-sep", "›"));
      if (idx < trail.length - 1) {
        const btn = plainButton("work-crumb-btn", crumb.label);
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
      if (stillDrawn("empty")) return;

      drawView(hero({ tone: "rest", icon: "check", title: "Nothing left here" }));

      return;
    }

    // Inline margin note detail (`note:<id>`)
    if (key.startsWith("note:")) {
      const noteId = key.slice(5);
      const note = notes.find((n) => n.id === noteId);
      if (!note) return;

      const info = notesView.noteSignature(note);
      if (stillDrawn(info.sig)) {
        notesView.updateStream(note);

        return;
      }

      const built = notesView.buildNote(note, info);
      drawView(built.head, built, built.sections);

      return;
    }

    const node = findTreeNode(tree, key);
    if (node) renderNode(node, { pipelines, liveRuns, knownViews });
  }

  // The view of each part of a pipeline, by its node's kind.
  const pipelineViews = {
    pipeline: renderPipelineDetail,
    "pipeline-plan": renderPipelinePlanDetail,
    "pipeline-run": renderPipelineRunDetail,
    "pipeline-review": renderPipelineReviewDetail,
  };

  function renderNode(node, { pipelines, liveRuns, knownViews }) {
    const drawPipeline = pipelineViews[node.kind];
    if (drawPipeline) {
      const pipeline = pipelines.find((each) => each.id === node.meta.pipelineId);
      if (pipeline) drawPipeline(pipeline, knownViews);

      return;
    }

    switch (node.kind) {
      case "open-notes": {
        if (stillDrawn(notesView.listSignature())) return;

        const built = notesView.buildList();
        drawView(built.head, built, built.sections);
        break;
      }

      case "stage":
      case "pipeline-turn":
      case "turn":
      case "review-stage":
        renderSingleRunDetail(node, liveRuns);
        break;

      case "thread-review":
        renderPeerReviewDetail(node.meta.threadId, knownViews);
        break;

      case "thread":
      case "thread-run": {
        const view = runs.byId(node.meta.threadId);
        const turnsOnly = node.kind === "thread-run";
        if (view) renderThreadDetail(view, liveRuns, knownViews, { turnsOnly });
        else renderLoadingRun(node.meta.threadId);
        break;
      }

      default:
    }
  }

  function renderLoadingRun(runId) {
    const failure = runs.failure(runId);
    if (stillDrawn(`loading:${runId}:${failure ?? ""}`)) return;

    const head = failure
      ? { tone: "fail", icon: "alertCircle", sub: "Could not read the run" }
      : { tone: "rest", icon: "activity", kind: "run", sub: "Loading…" };
    drawView(hero({ ...head, title: runId }), {}, failure ? [banner(failure, "error")] : []);
  }

  // ---- Pipeline Inspectors -------------------------------------------------------------------

  // Why nothing can be sent to pipeline `pipeline` now, or null or empty when it can.
  const busyReasonOf = (pipeline) =>
    runs.busyThread(pipeline.id) || (pipeline.status === "running" ? "Pipeline is running…" : null);

  // Resolves to the run that a follow-up of the thread that goes on from run `from` answers: the
  // last of those that follow it, which may not be drawn yet, as the server refuses to follow a
  // run that another follows.
  async function latestAfter(from) {
    if (runs.ids().length === 0) await runs.sync();

    const { knownViews, liveRuns, runIndex } = gatherData();
    const summaries = summarizeRuns({ runIndex, knownViews, liveRuns, failure: runs.failure });

    return threadEnd(from, [...summaries.values()]);
  }

  // Sends `text` to the thread that goes on from run `from`, and resolves to the run it answers.
  async function followUp(from, text) {
    const of = await latestAfter(from);
    await runs.post("api/run/follow", { of, text });

    return of;
  }

  // The follow-ups to the work of `pipeline`, oldest first, and the newest run of that work, if it
  // is read. The work is the implementer's rather than a judge's (`pipelineTailId`).
  function tailOf(pipeline, knownViews) {
    const tailId = pipelineTailId(pipeline);
    const chain = knownViews.length ? threadOf(tailId, knownViews) : [];
    const newest = chain.at(-1) ?? runs.byId(tailId);

    return { followUps: chain.slice(1), newest, newestId: newest?.id ?? tailId };
  }

  const followUpSections = (turns) =>
    turns.map((turn, index) => renderTurnSection(turn, index + 1, false, "conversation"));

  // Has `button` open the run of `stage`, if it has one.
  function opensStage(button, pipeline, stage) {
    button.disabled = !stage.runId;
    if (!stage.runId) return;

    button.addEventListener("click", () =>
      selectKey(`pipeline:${pipeline.id}:stage:${stage.index}`),
    );
  }

  function buildStageCards(pipeline, stages, failed) {
    const grid = el("div", "runs-stage-grid");
    for (const stage of stages) {
      const row = plainButton(`runs-stage-card stage-${stage.status}`);
      opensStage(row, pipeline, stage);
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
        await followUp(fixTarget.latestId, formatFindingsFixPrompt(findings));
        const countWord = findings.length === 1 ? "1 finding" : `${findings.length} findings`;
        const who = fixTarget.agentName ? ` to ${fixTarget.agentName}` : "";
        showToast(`Sent ${countWord}${who} for fix.`);
      } else if (fixFindingsWithNewRun) {
        const err = await fixFindingsWithNewRun(findings);
        if (err) onError(err);
      }
    } catch (error) {
      onError(errorText(error));
    } finally {
      ui.fixingFindings.delete(scopeKey);
      redrawDetail();
    }
  }

  function buildFindingsSection(
    findings,
    { scopeKey = "findings", allowCreateNote = true, fixTarget = null, live = false } = {},
  ) {
    return buildFindingsSectionView(findings, {
      scopeKey,
      allowCreateNote,
      fixTarget,
      live,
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
      .map((stage) => banner(`${stage.label}: ${stage.effortRan.notice}`, "info"));

  function buildStageStepper(pipeline, stages) {
    const strip = el("div", "runs-stage-stepper");
    for (const stage of stages) {
      const tone = STAGE_TONE[stage.status] ?? "rest";
      const button = plainButton(`runs-stage-pill pill tone-${tone} stage-${stage.status}`);
      opensStage(button, pipeline, stage);
      button.title = `${stage.label}: ${whoRuns(stage.agent, stage.model, stage.effortRan)}, ${stage.status}`;
      button.append(
        agentLogoIcon(stage.agent) ?? uiIcon("bolt"),
        el("span", "runs-stage-pill-label", stage.label),
      );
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
      kind: "run",
      agent: view.agent,
      title: ended?.title ?? (live ? liveRunDoing(view) : word),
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

  // Runs `pipeline` again from where it ended. It leads the dock unless something else does.
  function retryButton(pipeline, main = true) {
    const button = pill(
      "Retry",
      async () => {
        button.disabled = true;
        try {
          await runs.post("api/lane/retry", { pipeline: pipeline.id });
          await pipelineGate.sync();
        } catch (error) {
          onError(errorText(error));
        } finally {
          button.disabled = false;
        }
      },
      { main, tone: main ? "run" : null, icon: "refresh", key: `retry:${pipeline.id}` },
    );

    return main ? leads(button) : button;
  }

  // Leads to the lane picker of the item whose pipeline `pipeline` can no longer run: a new lane
  // is what works on it again.
  function newLaneButton(pipeline) {
    const button = pill("Start a new lane", () => pickStage("triage"), {
      main: true,
      tone: "run",
      icon: "bolt",
      key: `new-lane:${pipeline.id}`,
    });

    return leads(button);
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
    const busy = Boolean(busyReasonOf(pipeline));
    const step = draftReviewStepOf(pipeline.number);
    const failed = pipeline.stages?.find((stage) => stage.status === "failed");
    // The Hub draws the draft ready at once, but not this view while the Hub is hidden.
    const ready = step && {
      ...step,
      markReady: (button) => Promise.resolve(step.markReady(button)).finally(redrawDetail),
    };
    const sig = JSON.stringify([
      prReview.signatureFor(pipeline, { activeTab }),
      Boolean(pipeline.inOtherWindow),
      failed?.error ?? null,
      // A thread discarded since takes Retry away.
      runs.thread(pipeline.id)?.state ?? null,
      ready && [ready.standing, ready.next, ready.checksRan],
      prLiveRunKey(liveRun),
      busy,
      ui.threadOverflowOpen.has(ui.selectedKey),
    ]);
    if (stillDrawn(sig)) return;

    const acts = [];
    if (liveRun) appendStopButton(acts, liveRun);
    const isHeld = Boolean(pipeline.inOtherWindow);
    const canRetry = !isHeld && canRetryPipeline(pipeline, runs.thread(pipeline.id)?.state ?? null);

    const tools = [];
    if (!busy && !isHeld) {
      tools.push(makeDeleteActionButton(pipeline.id, `PR #${pipeline.number}: ${pipeline.title}`));
    }

    const auditSections = [];
    if (isAuditTab) {
      if (liveRun) appendAttentionCards(auditSections, liveRun);
      if (failed?.error) auditSections.push(banner(failed.error, "error"));
      auditSections.push(buildStageCards(pipeline, pipeline.stages ?? [], failed));
    }

    const built = prReview.build(pipeline, {
      activeTab,
      ready,
      canRetry,
      live: Boolean(liveRun),
      onTabChange: (tab) => {
        ui.prViewTab.set(pipeline.id, tab);
        redrawDetail();
      },
      auditSections,
    });
    const sections = [];
    if (activeTab === "review" && liveRun) appendAttentionCards(sections, liveRun);
    // Why it failed, before what Retry would run again; that it was stopped the head says.
    if (activeTab === "review" && pipeline.status === "failed" && failed?.error) {
      sections.push(banner(failed.error, "error"));
    }

    if (isHeld && !liveRun && pipeline.status !== "running") sections.push(banner(ACT_THERE));
    sections.push(...built.sections);

    const allActs = [...acts, ...built.acts];
    if (built.retry) {
      const isMain = built.retry === "main";
      const retry = retryButton(pipeline, isMain);
      // What leads stands last.
      if (isMain) allActs.push(retry);
      else allActs.unshift(retry);
    }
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

  // Whether the plan of `pipeline` is being changed by hand, and still is the engineer's to change.
  const isEditingPlan = (pipeline) =>
    ui.planEdits.has(pipeline.id) && canEditPlan(pipeline, runs.thread(pipeline.id)?.state);

  function renderPipelineDetail(pipeline, knownViews = []) {
    if (isReadOnlyPr(pipeline)) {
      renderReadOnlyPrDetail(pipeline);

      return;
    }

    const { detailBody } = ui.dom;
    const record = runs.thread(pipeline.id);
    const liveRun = activeLiveRunForPipeline(pipeline);
    ui.activePermissionRunId = liveRun?.id ?? null;
    const busyReason = busyReasonOf(pipeline);
    const busy = Boolean(busyReason);
    const { followUps: followUpTurns, newest, newestId } = tailOf(pipeline, knownViews);
    const root = runs.byId(pipeline.id) ?? {
      id: pipeline.id,
      agent: pipeline.stages?.[0]?.agent ?? "agent",
      readOnly: record?.mode === "read",
    };
    const latest = newest ?? root;
    const postFixReview = reviewOf(root.id, knownViews);
    const failed = pipeline.stages?.find((stage) => stage.status === "failed");
    const liveStageRun =
      liveRun && !followUpTurns.some((t) => t.id === liveRun.id) ? liveRun : null;
    const stopped = pipeline.status === "stopped";
    const ended = pipeline.status === "failed" || stopped;
    const inlineRun = liveStageRun ?? (ended && failed?.runId ? runs.byId(failed.runId) : null);
    const inlineScopeKey = inlineRun ? `pipeline-inline:${pipeline.id}:${inlineRun.id}` : null;
    const inlineTabs = inlineRun ? singleRunTabs(inlineRun, `pipeline:${pipeline.id}`) : null;
    const writes = pipeline.kind === "issue" || Boolean(pipeline.writablePr);
    const changesTo = pipelineChangesToId(pipeline, followUpTurns, postFixReview);
    const done =
      writes && pipeline.status === "completed" && pipeline.implementRunId && !busy
        ? {
            // A turn that went on with the work, after a question of its agent's say, tells of
            // it as it is now.
            run:
              followUpTurns.findLast((turn) => !turn.readOnly) ??
              runs.byId(pipeline.implementRunId),
            pullText: pipeline.pullText ?? null,
            from: pipeline.implementRunId,
            to: changesTo,
            tip: record?.tip ?? null,
          }
        : null;
    const sig = JSON.stringify([
      "pipeline",
      pipeline.id,
      pipeline.status,
      Boolean(pipeline.inOtherWindow),
      pipeline.stages,
      pipeline.plan,
      pipeline.planJudge,
      pipeline.decision ?? null,
      pipeline.findings,
      pipeline.prReviewSubmitted,
      pipeline.autopilotEnd ?? null,
      pipeline.ownCheck ?? null,
      pipeline.extraInstructions ?? null,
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
      pickKey(ui.reviewPick, root.id),
      extrasSig(pipeline.id),
      standingOf(record),
      checksRanOf(record),
      ui.applyConflict.get(pipeline.id) ?? null,
      ui.threadOverflowOpen.has(ui.selectedKey),
      ui.followSending.has(pipeline.id),
      ui.fixingFindings.has(`pipeline:${pipeline.id}`),
      done && [Boolean(done.run), done.pullText, summary.drawnKey(done)],
    ]);
    if (stillDrawn(sig)) return;

    if (isEditingPlan(pipeline)) {
      renderPlanEditor(pipeline);

      return;
    }

    if (pipeline.status === "awaitingGate") {
      renderPlanGate(pipeline);

      return;
    }

    const canFollowUp = takesFollowUp(pipeline, record);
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
    // reads as not started (pipeline-rules.js `isItemLaneDiscarded`).
    const dropped =
      pipeline.status === "completed" && record?.state === "discarded" && !record.pullRequest;
    const gone = (ended && !canRetryPipeline(pipeline, record?.state ?? null)) || dropped;
    // Not beside a turn at work in its thread: the server refuses a retry until that ends.
    if (ended && !gone && !liveRun && !pipeline.inOtherWindow) {
      if (canSkipJudge(pipeline, record?.state)) acts.push(skipJudgeButton(pipeline));
      if (canEditPlan(pipeline, record?.state)) acts.push(editButton(pipeline));
      acts.push(retryButton(pipeline));
    }
    if (gone && pickStage) acts.push(newLaneButton(pipeline));
    if (writes && pipeline.implementRunId) {
      tools.push(changesTool(pipeline.implementRunId, changesTo, `diff:${pipeline.id}`));
    }

    let thread = null;
    if (record && record.mode !== "read" && pipeline.implementRunId) {
      let reviewControl = null;
      if (pipeline.status === "completed" && writes) {
        const reviewed = Boolean(postFixReview) || laneReviewed(pipeline);
        const { button, picker } = controlsFor(root.id, { reviewed, busy });
        reviewControl = button;
        drawer.push(...picker);
      }

      // On Hard Lane pipelines Stage 0 (`Plan`) is read-only even though the thread itself is
      // writable (`record.mode === "work"`), so pass the thread's own mode.
      thread = threadParts({ ...root, readOnly: record.mode === "read" }, newestId, record, busy, {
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
        for (const act of thread.acts) demote(act);
        more.push(...thread.acts);
      } else {
        acts.push(...thread.acts);
      }

      more.push(...thread.more);
    }

    if (!busy && !pipeline.inOtherWindow) {
      tools.push(
        makeDeleteActionButton(pipeline.id, `${pipelineName(pipeline)}: ${pipeline.title}`),
      );
    }

    // What the review found and nothing has answered yet. A message sent since may have had it
    // fixed, which the findings do not say.
    const open = (pipeline.findings ?? []).filter(isOpenFinding).length;
    const isOver =
      gone ||
      record?.state === "applied" ||
      ["merged", "closed"].includes(record?.pullRequest?.state);
    const isLeft = open > 0 && pipeline.status === "completed" && !isOver;
    const openFindings = isLeft && followUpTurns.length === 0 && countText(open, "open finding");
    const head = pipelineHero(pipeline, {
      record,
      liveRun,
      inlineRun,
      failed,
      gone,
      said: [openFindings, ...(thread?.info ?? [])],
    });
    const answer = liveRun ? null : answerParts(pipeline, root, newestId, busyReason, canFollowUp);
    if (answer?.act) {
      // Nothing leads before the answer: what the work holds yet is not the whole of it.
      for (const act of acts) demote(act);
      acts.push(answer.act);
    }

    drawFrame(head, { tools, acts, more, drawer });
    if (canFollowUp) {
      drawFollowUp(root, newestId, busyReason, Boolean(answer));
    } else {
      ui.dom.drawFind();
      if (record) ui.followDrafts.delete(root.id);
    }

    if (answer) sections.push(answer.section);

    if (failed?.error) {
      sections.push(banner(failed.error, stopped ? null : "error"));
    }

    if (canFollowUp) sections.push(...notStartedBanner(latest));
    if (pipeline.stages?.length > 1 || (pipeline.stages?.length && !inlineRun)) {
      sections.push(buildStageStepper(pipeline, pipeline.stages));
      sections.push(...effortNotices(pipeline.stages));
    }

    if (thread) sections.push(...thread.sections);
    if (done) sections.push(...summary.sectionsOf(done), ...askedSection(pipeline));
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
            canFollowUp,
            latestId: newestId,
            agentName: root.agent,
          },
        }),
      );
    }

    sections.push(...followUpSections(followUpTurns));
    detailBody.replaceChildren(...sections);
  }

  // What `pipeline` was asked when it was started, or at its Plan Gate, to judge its work by: the
  // findings of the review it fixes, or the engineer's own words. Folded when it is long.
  function askedSection({ id, extraInstructions }) {
    const asked = extraInstructions?.trim();
    if (!asked) return [];

    const fold = el("details", "work-asked");
    fold.open = ui.askedOpen.get(id) ?? !isLongText(asked);
    const title = el("summary", "hub-subhead", "What it was asked");
    title.addEventListener("click", () => ui.askedOpen.set(id, !fold.open));
    fold.append(title, prose(asked, "work-prose-card hub-prose"));

    return [fold];
  }

  // The card on top of `pipeline`: its live run, or how it ended. `gone` is whether nothing of it
  // can run again, and `said` what its thread's work adds to the quiet line.
  function pipelineHero(pipeline, { record, liveRun, inlineRun, failed, gone, said }) {
    // Only the window that holds it can go on with it.
    const stands = [said, pipeline.inOtherWindow ? ACT_THERE : null].flat();

    // While a turn carries the answer out, that turn is what it says.
    if (pipeline.status === "needsDecision" && !liveRun) {
      return hero({ tone: "you", icon: "ask", title: "Needs your decision", sub: stands });
    }

    if (liveRun) {
      const stage =
        pipeline.stages?.find((each) => each.runId === inlineRun?.id) ??
        pipeline.stages?.[pipeline.currentStage];
      const who = [stage?.runId === liveRun.id ? stage.label : null, liveRun.agent];

      return runHero(liveRun, { who: who.filter(Boolean).join(" · "), said });
    }

    if (gone) {
      return hero({
        tone: "rest",
        icon: "trash",
        title: record?.state === "applied" ? "Applied" : "Discarded",
        sub: [`Start a new lane for ${pipelineName(pipeline)} to work on it again`],
      });
    }

    const stopped = pipeline.status === "stopped";
    if (failed || stopped || pipeline.status === "failed") {
      return hero({
        tone: failed && !stopped ? "fail" : "rest",
        icon: "alertCircle",
        agent: failed?.agent,
        title: failed ? `${failed.label} ${stopped ? "stopped" : "failed"}` : "Stopped",
        sub: stands,
      });
    }

    // Its runs are the other window's, which alone stops and answers them.
    if (pipeline.inOtherWindow && pipeline.status === "running") {
      const { agent, label } = pipeline.stages?.[pipeline.currentStage] ?? {};
      const title = `${label ?? "It"} runs in another window`;

      return hero({ tone: "work", icon: "bolt", agent, title, sub: said, busy: true });
    }

    if (pipeline.status === "running") {
      const state = { title: "Starting the next stage", tone: "work", icon: "bolt" };

      return hero({ ...state, sub: said, busy: true });
    }

    const finished = { title: "Finished", tone: "done", icon: "check" };
    const state = readyState(record, standingOf(record), commitsOf(record)) ?? finished;

    return hero({ ...state, sub: said });
  }

  // The row that opens the review of thread `threadId`.
  function reviewLink(threadId, review, label) {
    const outcome = reviewOutcome(review);
    const button = plainButton(`sheet-row is-link work-subwork-link tone-${toneOf(outcome.tone)}`);
    button.append(
      uiIcon("shieldCheck"),
      el("span", "sheet-row-text", label),
      el("span", "sheet-row-say", outcome.label),
    );
    button.addEventListener("click", () => selectKey(`thread:${threadId}:review`));

    return button;
  }

  function renderPipelinePlanDetail(pipeline) {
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
    if (stillDrawn(sig)) return;

    if (isEditingPlan(pipeline)) {
      renderPlanEditor(pipeline);

      return;
    }

    if (pipeline.status === "awaitingGate") {
      renderPlanGate(pipeline);

      return;
    }

    const sections = [];
    if (pipeline.plan || pipeline.planReply) sections.push(buildArchitectPlanCard(pipeline));
    if (pipeline.planJudge) sections.push(buildJudgeSection(pipeline.planJudge));
    if (planStages.length > 0) sections.push(buildStageStepper(pipeline, planStages));
    drawView(
      hero({
        tone: STAGE_TONE[planStages.at(-1)?.status] ?? "done",
        icon: "plan",
        agent: planStages[0]?.agent,
        title: titleLine(pipeline.plan?.summary) || "The plan",
      }),
      {},
      sections,
    );
  }

  // What the plan's judge said, and what it proposes to change.
  function buildJudgeSection({ verdict, critique, proposals }) {
    const card = el("div", "work-prose-card hub-prose");
    card.append(el("div", "plan-verdict", `Verdict: ${(verdict ?? "").toUpperCase()}`));
    if (critique) card.append(prose(critique));
    if (proposals?.length) {
      // Numbered, not by the judge's ids, "P1", "P2", which read as priorities (#297).
      const list = el("ol", "plan-steps");
      for (const { title, priority, detail } of proposals) {
        const item = el("li");
        item.append(el("strong", "", `${title} (${priority})`));
        if (detail) item.append(prose(detail));
        list.append(item);
      }

      card.append(list);
    }

    return section("Plan Judge", card);
  }

  function renderPipelineRunDetail(pipeline, knownViews) {
    const { detailBody } = ui.dom;
    const record = runs.thread(pipeline.id);
    const busyReason = busyReasonOf(pipeline);
    const implStages = (pipeline.stages ?? []).filter((s) => s.kind === "implement");
    const { followUps, newest, newestId } = tailOf(pipeline, knownViews);
    const live = activeLiveRunForPipeline(pipeline);
    const answering = isDecisionAnswered(pipeline, live) ? live : null;
    const root = runs.byId(pipeline.id) ?? {
      id: pipeline.id,
      agent: implStages[0]?.agent ?? "agent",
    };
    const latest = newest ?? root;

    const sig = JSON.stringify([
      "pipeline-run",
      pipeline.id,
      pipeline.status,
      Boolean(pipeline.inOtherWindow),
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
      answering ? threadKey([answering]) : null,
      ui.threadOverflowOpen.has(ui.selectedKey),
    ]);
    if (stillDrawn(sig)) return;

    const tools = [];
    if (pipeline.implementRunId) {
      tools.push(changesTool(pipeline.implementRunId, pipelineChangesToId(pipeline, followUps)));
    }

    const head = answering
      ? runHero(answering, { who: answering.agent })
      : hero({
          tone: PIPELINE_TONE[pipeline.status] ?? "rest",
          icon: "bolt",
          agent: implStages[0]?.agent,
          title: pipelineStatusLabel(pipeline.status),
          sub: [implStages[0]?.label, implStages[0]?.agent],
          busy: pipeline.status === "running",
        });
    const canFollowUp = takesFollowUp(pipeline, record);
    const answer = answering
      ? null
      : answerParts(pipeline, root, newestId, busyReason, canFollowUp);
    drawFrame(head, { tools, acts: answer?.act ? [answer.act] : [] });
    if (canFollowUp) drawFollowUp(root, newestId, busyReason, Boolean(answer));
    else ui.dom.drawFind();

    const sections = canFollowUp ? notStartedBanner(latest) : [];
    const steps = answering ? runSteps(answering) : null;
    if (steps) sections.push(steps);
    if (answer) sections.push(answer.section);

    if (implStages.length > 0) {
      sections.push(buildStageCards(pipeline, implStages, null));
    }

    sections.push(...followUpSections(followUps));
    detailBody.replaceChildren(...sections);
  }

  function renderPipelineReviewDetail(pipeline, knownViews = []) {
    const { detailBody } = ui.dom;
    const record = runs.thread(pipeline.id);
    const busy = Boolean(busyReasonOf(pipeline));
    const { followUps, newest, newestId } = tailOf(pipeline, knownViews);
    const latest = newest ?? { id: pipeline.id };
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
    if (stillDrawn(sig)) return;

    const tools = [];
    if (pipeline.implementRunId) {
      const toId = pipelineChangesToId(pipeline, followUps);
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
    const readOnly = isReadOnlyPr(pipeline);
    const canFollowUp = !readOnly && takesFollowUp(pipeline, record);
    // Fixing the findings is a follow-up to the thread's latest run.
    if (canFollowUp) sections.push(...notStartedBanner(latest));
    sections.push(
      buildFindingsSection(pipeline.findings ?? [], {
        scopeKey: `pipeline:${pipeline.id}`,
        allowCreateNote: !readOnly,
        fixTarget: readOnly
          ? null
          : {
              busy,
              canFollowUp,
              latestId: newestId,
              agentName: pipeline.stages?.[0]?.agent ?? null,
            },
      }),
    );
    detailBody.replaceChildren(...sections);
  }

  // ---- Inline Single-Run / Stage Inspector (replaces modal popups!) --------------------------

  function renderSingleRunDetail(node, liveRuns) {
    const runId = node.meta?.runId;
    if (!runId) {
      if (stillDrawn(`pending-stage:${node.key}`)) return;

      drawView(hero({ tone: "rest", icon: "bolt", title: node.label, sub: "Not started yet" }));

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
    if (stillDrawn(sig)) return;

    const tools = [];
    const acts = [];
    const more = [];
    appendStopButton(acts, view);
    if (hasBeforeSnapshot(view)) {
      tools.push(changesTool(view.id, view.id, `diff:${view.id}`));
      if (changeMapState() === "ready") more.push(changeMapAction(view.id, view.id));
    }

    const sections = [];
    appendAttentionCards(sections, view);
    if (view.problem) sections.push(banner(view.problem, "error"));
    if (view.effort?.notice) sections.push(banner(view.effort.notice, "info"));
    if (view.memoryNotice) sections.push(banner(view.memoryNotice, "info"));
    const steps = runSteps(view);
    if (steps) sections.push(steps);
    sections.push(...tabPanel(singleRunTabs(view, node.key), scopeKey));

    const said = [view.id, ...(fill ? [contextMeter(fill)] : [])];
    const head = runHero(view, { who: node.label || view.agent, said });
    drawView(head, { tools, acts, more }, sections);
  }

  const singleRunTabs = (view, parentKey) =>
    runTabs(view, [{ turn: view, index: view.followUp ? 1 : 0, summed: true }], parentKey);

  // ---- Peer Review Inspector (sub-work of a Note Thread) -------------------------------------

  function renderPeerReviewDetail(threadId, knownViews) {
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
    const live = review?.stages.find((stage) => isLive(stage)) ?? null;
    ui.activePermissionRunId = live?.id ?? null;
    pickFor(root.id);

    const sig = JSON.stringify([
      "thread-review",
      root.id,
      latest.id,
      notStartedWarning(latest),
      reviewKey(review),
      // What a judge at work says is written in place: a view built anew with each word of it
      // would take Stop from under the pointer.
      live ? null : (review?.findings ?? []).map((f) => f.verdict?.text ?? null),
      prLiveRunKey(live),
      record?.state ?? null,
      record?.mode ?? null,
      busy,
      reviewers(),
      reviewerChoices(),
      ui.fixingFindings.has(`thread:${root.id}:review:${review?.stages?.[0]?.id ?? ""}`),
      pickKey(ui.reviewPick, root.id),
    ]);
    if (stillDrawn(sig)) {
      writeRulings(ui.dom.detailBody, review?.findings ?? []);

      return;
    }

    if (!review) {
      drawView(hero({ tone: "rest", icon: "shieldCheck", title: "Reading the review…" }));

      return;
    }

    const sections = [];
    const acts = [];
    if (live) appendStopButton(acts, live);
    appendAttentionCards(sections, live);
    if (review.stages?.length) sections.push(reviewersSection(root.id, review));
    const canFollowUp = isOpenWork(record);
    // Fixing the findings is a follow-up to the thread's latest run.
    if (canFollowUp) sections.push(...notStartedBanner(latest));
    sections.push(
      buildFindingsSection(review.findings ?? [], {
        live: Boolean(live),
        scopeKey: `thread:${root.id}:review:${review.stages?.[0]?.id ?? ""}`,
        fixTarget: {
          busy,
          canFollowUp,
          latestId: latest.id,
          agentName: root.agent,
        },
      }),
    );

    const outcome = reviewOutcome(review);
    const tools = hasBeforeSnapshot(root) ? [changesTool(root.id, latest.id)] : [];
    const again = controlsFor(root.id, { reviewed: true, busy });
    drawView(
      hero({
        tone: toneOf(outcome.tone),
        icon: "shieldCheck",
        title: outcome.label,
        sub: [`Review of ${root.agent}`, root.id],
        busy: outcome.tone === "busy" || outcome.tone === "live",
      }),
      { tools, acts: [...acts, again.button], drawer: again.picker },
      sections,
    );
  }

  // The reviewers of `review`, of thread `threadId`: each opens its own run.
  function reviewersSection(threadId, review) {
    const grid = el("div", "runs-stage-grid");
    for (const stage of review.stages) {
      const { reviewer } = stage.review ?? {};
      const judges = review.reviewers > 1 && reviewer === review.reviewers;
      const name = stage.agent || "Reviewer";
      const card = plainButton("runs-stage-card");
      card.title = `Inspect ${stage.id} (${name}) log`;
      const top = el("div", "runs-stage-card-top");
      top.append(statusIcon(iconKind(stage)), el("span", "run-id", stage.id));
      const logo = agentLogoIcon(stage.agent);
      if (logo) top.append(logo);
      const part = judges ? "judges and fixes" : "proposes";
      top.append(
        el("span", "runs-stage-label", `${reviewer ?? ""}. ${name} · ${part}`),
        el("span", `run-entry-status tone-${statusLine(stage).tone}`, statusWord(stage)),
        el("span", "run-chevron", "›"),
      );
      card.append(top);
      const reason = stageReason(stage);
      if (reason) card.append(el("div", "runs-stage-reason", reason));
      card.addEventListener("click", () =>
        selectKey(`thread:${threadId}:review-stage:${stage.id}`),
      );
      grid.append(card);
    }

    return section(
      "Reviewers",
      grid,
      ...(review.notices ?? []).map((notice) => banner(notice, "info")),
      ...(review.problems ?? []).map((problem) =>
        banner(`A reviewer's findings could not be read: ${problem}`, "error"),
      ),
    );
  }

  // ---- Picking the reviewers -----------------------------------------------------------------

  // Keeps the picker on thread `rootId`, and what it offers.
  const pickFor = (rootId) => pickOptions(ui.reviewPick, rootId, reviewerChoices(), redrawDetail);

  // The button that has the work of thread `rootId` reviewed, and what it has open in the drawer.
  const controlsFor = (rootId, { reviewed, busy }) =>
    reviewControls(pickFor(rootId), {
      reviewed,
      busy,
      start: (slots) => runs.startReview(rootId, slots).finally(redrawDetail),
    });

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
      pickKey(ui.reviewPick, root.id),
    ]);
    if (stillDrawn(sig)) return;

    const tools = [];
    const acts = [];
    const more = [];
    const drawer = [];
    const sections = [];
    appendStopButton(acts, activeRun);
    appendAttentionCards(sections, live);
    if (latest.problem) sections.push(banner(latest.problem, "error"));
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
        const controls = controlsFor(root.id, {
          reviewed: Boolean(review),
          busy: Boolean(busy),
        });
        reviewControl = controls.button;
        drawer.push(...controls.picker);
      }

      if (record) {
        parts = threadParts(root, latest.id, record, Boolean(busy), {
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
    if (!root.review && !root.analysis && !root.remember) drawFollowUp(root, latest.id, busy);
    else ui.dom.drawFind();

    const turns = thread.map((turn, index) => ({ turn, index, summed: turn === latest }));
    const steps = runSteps(activeRun);
    if (steps) sections.push(steps);
    sections.push(...tabPanel(runTabs(root, turns, `thread:${root.id}`), scopeKey));
    detailBody.replaceChildren(...sections);
  }

  // ---- Draft Protection ----------------------------------------------------------------------

  function pruneWorkItemUi(id) {
    ui.followDrafts.delete(id);
    ui.gateState.delete(id);
    ui.planEdits.delete(id);
    ui.prExtras.delete(id);
    ui.prViewTab.delete(id);
    ui.askedOpen.delete(id);
    ui.applyConflict.delete(id);
    ui.stepPick.delete(id);
    ui.forceAtByRun.delete(id);
    for (const key of ui.findingSelection.keys()) {
      if (isKeyOf(key, id)) ui.findingSelection.delete(key);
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

    const edited = pipelines.find(
      (p) => isEditingPlan(p) && isLaneEditDirty(ui.planEdits.get(p.id)),
    );
    if (edited) return { key: `pipeline:${edited.id}` };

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
    const pipelineIds = new Set(pipelines.map((p) => p.id));
    const goneRun = (id) => !knownRunIds.has(id);
    const goneItem = (id) => !live.has(id) && goneRun(id);
    const gonePipeline = (id) => !pipelineIds.has(id);
    const forget = (kept, isGone) => {
      for (const key of kept.keys()) if (isGone(key)) kept.delete(key);
    };

    forget(ui.prExtras, (id) => {
      const { checks, comments, actionBusy } = ui.prExtras.get(id);
      return goneItem(id) && !checks.loading && !comments.loading && !actionBusy;
    });
    forget(ui.gateState, gonePipeline);
    forget(ui.planEdits, gonePipeline);
    forget(ui.prViewTab, gonePipeline);
    forget(ui.askedOpen, gonePipeline);
    forget(ui.followDrafts, goneItem);
    forget(ui.applyConflict, goneItem);
    forget(ui.stepPick, goneRun);
    forget(ui.forceAtByRun, goneRun);

    // By a tree key: `pipeline:R1`, `thread:R2:review`, or a note's, whose drawer may stay known.
    const keyOf = (key) => /^(pipeline|thread):([^:]+)/.exec(key) ?? [];
    forget(ui.threadOverflowOpen, (key) => {
      const [, , id] = keyOf(key);
      return id && goneItem(id);
    });
    forget(ui.findingSelection, (key) => {
      const [, kind, id] = keyOf(key);
      return id && (kind === "pipeline" ? gonePipeline(id) : goneItem(id));
    });
  }

  // The parts of the thread of run `root`: `turns`, oldest first, are `{ turn, index, summed }`
  // each (`buildTurnSection`), and `parentKey` is where a note opened from here leads back to.
  function runTabs(root, turns, parentKey) {
    const bare = turns.length === 1;
    const latest = turns.at(-1)?.turn ?? root;
    const draw = (shown, tab) =>
      shown.map(({ turn, index, summed }) => renderTurnSection(turn, index, summed, tab, bare));
    const stepsOf = ({ turn }) => foldRun(turn.entries).items.filter(isStep).length;
    const tabs = [
      {
        key: "conversation",
        label: "Conversation",
        draw: () => draw([...turns].reverse(), "conversation"),
      },
    ];
    const steps = turns.reduce((sum, each) => sum + stepsOf(each), 0);
    if (steps > 0) {
      tabs.push({
        key: "steps",
        label: "Steps",
        count: steps,
        draw: () =>
          draw(
            turns.filter((each) => stepsOf(each) > 0),
            "steps",
          ),
      });
    }

    if (turns.some(({ turn }) => reportOf(turn)?.report?.checks?.length)) {
      tabs.push({
        key: "checks",
        label: "Checks",
        draw: () => turns.map(({ turn }) => buildChecksList(turn, !bare)).filter(Boolean),
      });
    }

    if (root.notes?.length || foldRun(latest.entries).plan?.length || root.prompt) {
      tabs.push({
        key: "context",
        label: "Context",
        count: root.notes?.length ?? 0,
        draw: () =>
          [
            notesList(root, latest, parentKey),
            buildPlanList(latest),
            root.prompt && section("Prompt", prose(root.prompt, "hub-insp-desc hub-prose")),
          ].filter(Boolean),
      });
    }

    return tabs;
  }

  function notesList(root, latest, parentKey) {
    if (!root.notes?.length) return null;

    const row = el("div", "runs-notes-row");
    for (const id of root.notes) {
      const note = noteOf(id);
      const btn = plainButton("runs-note-chip");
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

    return section(`Notes (${root.notes.length})`, row);
  }

  function renderTurnSection(turn, index, summed, tab, bare = false) {
    const { streamed } = ui;

    return buildTurnSection({ turn, index, summed, tab, runs, streamed, drawHeld, bare });
  }

  // The warning over a follow-up to `latest` while its agent is not started in its repository,
  // as the run dialog's box says it (`notStartedWarning`): none otherwise.
  function notStartedBanner(latest) {
    const warning = notStartedWarning(latest);
    return warning ? [banner(warning)] : [];
  }

  // What answers the decision `pipeline`, whose thread is `root`, asks for, or null when it asks
  // for none: `{ section, act }`, the question with its options and the main button, null while
  // nothing can be sent. A picked option goes into the box, for the engineer to add to and send.
  function answerParts(pipeline, root, latestId, busy, canFollowUp) {
    const { decision } = pipeline;
    if (pipeline.status !== "needsDecision" || !decision) return null;
    if (!canFollowUp || busy) return { section: buildDecisionSection(decision), act: null };

    const toBox = () => ui.dom.shell.querySelector(".runs-followup-input")?.focus();
    const section = buildDecisionSection(decision, (option) => {
      const draft = ui.followDrafts.get(root.id) ?? "";
      ui.followDrafts.set(root.id, answerWith(decision, option, draft));
      drawFollowUp(root, latestId, busy, true);
      toBox();
    });
    const answer = () => {
      const text = (ui.followDrafts.get(root.id) ?? "").trim();
      if (text) void sendFollowUp(root, latestId, text);
      else toBox();
    };
    const act = mainPill("Answer", "arrowUp", answer, "you");
    act.title = "Send your answer: pick an option, or write your own";
    // What is sent is not changed any more.
    if (ui.followSending.has(root.id)) {
      act.disabled = true;
      for (const button of section.querySelectorAll(".decision-option")) button.disabled = true;
    }

    return { section, act };
  }

  async function sendFollowUp(root, latestId, text) {
    if (ui.followSending.has(root.id)) return;

    ui.followSending.add(root.id);
    const key = ui.selectedKey;
    redrawDetail();
    try {
      const after = await followUp(latestId, text);
      ui.followDrafts.delete(root.id);
      ui.followSent = { key, after, turn: null, at: null };
    } catch (error) {
      onError(errorText(error));
    } finally {
      ui.followSending.delete(root.id);
      redrawDetail();
    }
  }

  // The dock's box as the one to go on with: `busy` is why nothing can be sent now, or null or
  // empty (`busyThread`) when it can; `asks` when the agent waits for an answer.
  function drawFollowUp(root, latestId, busy, asks = false) {
    const sending = ui.followSending.has(root.id);
    const label = `${asks ? "Answer" : "Write to"} ${root.agent}`;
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
        run: (text) => sendFollowUp(root, latestId, text),
      },
    });
  }

  // ---- Selection Helpers ---------------------------------------------------------------------

  function selectKey(key) {
    notesView.clearUnchangedEdit(key?.startsWith("note:") ? key.slice(5) : null);
    ui.selectedKey = key;
    redrawDetail();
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

  function readBadgeState() {
    return workBadgeState({
      pipelines: pipelineGate.pipelines(),
      liveRuns: runs.liveRuns(),
      notes: state.notes ?? [],
      liveThread: (id) => runs.liveThread(id),
    });
  }

  function badgeState() {
    const drawn = cachedBadgeSnapshot;
    cachedBadgeSnapshot = null;

    return drawn ?? readBadgeState();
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
    selectPrReview(id) {
      ui.prViewTab.set(id, "review");
      selectKey(`pipeline:${id}`);
    },
    activePermissionRunId: () => (isRendered() ? ui.activePermissionRunId : undefined),
    selectRun,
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
