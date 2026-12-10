// The dedicated Reviews main view: a full-canvas 2-pane review workspace bringing together
// margin notes, agent peer-review findings, and PR review pipelines with inline editing,
// code navigation, note creation from findings, and GitHub PR review submission.
//
// Builds its 2-pane shell and search input once so live run updates never drop focus,
// caret position, inline note edits, PR review drafts, or scroll offsets.

import { fillMarkdown, filterPill, searchBox } from "./dialog-parts.js";
import {
  actOnSecondClick,
  agentLogoIcon,
  el,
  focusUnlessTyping,
  isComposing,
  keepFocus,
  postilCheckbox,
  showToast,
  statusIcon,
  uiIcon,
  webUrl,
} from "./dom.js";
import { laneLabel } from "./hub.js";
import { fullPlace } from "./note-place.js";
import { listDivider, loadListLayout, saveListLayout } from "./panes.js";
import { parsePatch } from "./patch.js";
import { findingPlace } from "./runs-overview.js";
import {
  REVIEWS_PANE_DEFAULTS,
  collectPrPipelines,
  collectReviewRuns,
  collectReviewSummary,
  dragReviewsPane,
  draftsLeftAfterPost,
  filterReviews,
  fitReviewsPanes,
  movedSinceReview,
  draftsLeftOut,
  noteDetailDigest,
  pruneStale,
  resetReviewsPane,
  shownCommit,
  stepReviewsPane,
} from "./reviews-overview.js";
import {
  hasBeforeSnapshot,
  iconKind,
  isAsk,
  isResolved,
  statusLine,
  statusWord,
  toolMark,
  waitsToSend,
} from "./run.js";
import {
  agentSaid,
  changedFiles,
  fileStats,
  noteHistory,
  replyShown,
  reviewKey,
  reviewOutcome,
  stageReason,
} from "./status.js";

const REVIEWS_LAYOUT_KEY = "postil.reviews.layout";

const CATEGORIES = [
  { id: "all", label: "All" },
  { id: "notes", label: "Notes" },
  { id: "agent", label: "Agent Reviews" },
  { id: "prs", label: "PR Reviews" },
];

const findingsWord = (count) => (count === 1 ? "1 finding" : `${count} findings`);

const NOTE_FILTERS = [
  { id: "all", label: "All statuses" },
  { id: "open", label: "Open" },
  { id: "inRun", label: "In run" },
  { id: "done", label: "Done" },
  { id: "resolved", label: "Resolved" },
];

export function reviewsView({
  viewEl,
  state,
  runs,
  tray,
  pipelineGate,
  openNoteInCode,
  openFileAtLine,
  openRunInRuns,
  openPipelineInRuns,
  showChanges,
  openMemory,
  editNote,
  resolveNote,
  reopenNote,
  deleteNote,
  rememberNote,
  makeNoteFromAsk,
  createNoteFromFinding,
  sendNoteAlone,
  openSendInWorkspace,
  reviewers,
  openWorkspace,
  onPrSubmitted,
  onError,
}) {
  const ui = {
    shown: false,
    category: "all",
    noteFilter: "all",
    query: "",
    // `{ kind: "note" | "agent" | "pr", id: string } | null`
    selected: null,
    layout: loadListLayout(REVIEWS_LAYOUT_KEY, REVIEWS_PANE_DEFAULTS),
    dom: null,
    listDigest: null,
    detailDigest: null,
    // Inline note edit state: `{ noteId, text, saving } | null`
    editing: null,
    // Inline PR review draft state keyed by pipeline id
    prDrafts: new Map(),
    prSubmitting: new Set(),
    prErrors: new Map(),
    // Pipelines whose review was posted but not recorded by the server: posting again would
    // post it twice, so Post stays off for them until the page reloads.
    prPostedUnrecorded: new Set(),
    // Loaded PR diff + manual draft comments keyed by PR number
    prDiffs: new Map(),
  };

  function ensureShell() {
    if (ui.dom) return;

    const shell = el("div", "reviews-shell");

    // Left pane: summary strip, filters, search, grouped review queue
    const listPane = el("section", "pane reviews-list-pane");
    const listHeader = el("header", "pane-header");
    listHeader.setAttribute("data-drag", "");
    const listTitle = el("span", "hub-pane-title", "Reviews");
    const listHeaderRight = el("div", "runs-header-right");
    const listMeta = el("span", "meta");
    const sendOpenBtn = el("button", "button primary", "Send open…");
    sendOpenBtn.type = "button";
    sendOpenBtn.hidden = true;
    sendOpenBtn.addEventListener("click", () => openSendInWorkspace());
    listHeaderRight.append(listMeta, sendOpenBtn);
    listHeader.append(listTitle, listHeaderRight);

    const filterBar = el("div", "runs-filter-bar");

    const catTabs = el("div", "runs-filter-tabs");
    const catButtons = new Map();
    for (const item of CATEGORIES) {
      const btn = filterPill(item.label);
      btn.addEventListener("click", () => {
        ui.category = item.id;
        syncFilterControls();
        ui.listDigest = null;
        render();
      });
      catButtons.set(item.id, btn);
      catTabs.append(btn);
    }

    const noteStatusTabs = el("div", "runs-filter-tabs reviews-sub-tabs");
    const noteFilterButtons = new Map();
    for (const item of NOTE_FILTERS) {
      const btn = filterPill(item.label);
      btn.addEventListener("click", () => {
        ui.noteFilter = item.id;
        syncFilterControls();
        ui.listDigest = null;
        render();
      });
      noteFilterButtons.set(item.id, btn);
      noteStatusTabs.append(btn);
    }

    const searchInput = searchBox({
      placeholder: "Filter by file, note, finding, PR…",
      label: "Filter reviews",
      onQuery: (query) => {
        ui.query = query;
        ui.listDigest = null;
        render();
      },
    });

    filterBar.append(catTabs, noteStatusTabs, searchInput);

    const listBody = el("div", "runs-list-body");
    listPane.append(listHeader, filterBar, listBody);

    // Resizable divider
    const divider = listDivider({
      shell,
      label: "Reviews list width",
      drag: (x, width) => (ui.layout = dragReviewsPane(ui.layout, x, width)),
      step: (delta, width) => (ui.layout = stepReviewsPane(ui.layout, delta, width)),
      reset: () => (ui.layout = resetReviewsPane()),
      apply: applyLayout,
      save: () => saveListLayout(REVIEWS_LAYOUT_KEY, ui.layout),
    });

    // Right pane: detail inspector
    const detailPane = el("section", "pane reviews-detail-pane");
    const detailHeader = el("header", "pane-header runs-detail-header");
    detailHeader.setAttribute("data-drag", "");
    const detailBody = el("div", "runs-detail-body");
    detailPane.append(detailHeader, detailBody);

    shell.append(listPane, divider, detailPane);
    viewEl.replaceChildren(shell);

    ui.dom = {
      shell,
      listMeta,
      sendOpenBtn,
      catButtons,
      noteStatusTabs,
      noteFilterButtons,
      searchInput,
      listBody,
      detailHeader,
      detailBody,
    };
    syncFilterControls();
    applyLayout();
  }

  function syncFilterControls() {
    if (!ui.dom) return;
    for (const [id, btn] of ui.dom.catButtons) {
      btn.classList.toggle("active", ui.category === id);
      btn.setAttribute("aria-pressed", String(ui.category === id));
    }
    const showNoteSub = ui.category === "all" || ui.category === "notes";
    ui.dom.noteStatusTabs.hidden = !showNoteSub;
    for (const [id, btn] of ui.dom.noteFilterButtons) {
      btn.classList.toggle("active", ui.noteFilter === id);
      btn.setAttribute("aria-pressed", String(ui.noteFilter === id));
    }
  }

  function applyLayout(knownWidth) {
    if (!ui.dom) return;
    const width =
      knownWidth || ui.dom.shell.getBoundingClientRect().width || window.innerWidth - 20;
    const fitted = fitReviewsPanes(ui.layout, width);
    ui.dom.shell.style.setProperty("--reviews-list-width", `${fitted.list}px`);
  }

  let resizeRaf = 0;
  window.addEventListener("resize", () => {
    if (!ui.shown || resizeRaf) return;
    resizeRaf = requestAnimationFrame(() => {
      resizeRaf = 0;
      if (ui.shown) applyLayout();
    });
  });

  function gatherData() {
    const notes = state.notes;
    const liveRuns = runs.liveRuns();
    const cards = new Map(notes.map((n) => [n.id, tray.cardOf(n, liveRuns)]));
    const statusOf = (note) => cards.get(note.id).status;
    const reviewRuns = collectReviewRuns({ knownViews: runs.knownViews() });
    const prPipelines = collectPrPipelines(pipelineGate.pipelines());
    const summary = collectReviewSummary({ notes, statusOf, reviewRuns, prPipelines });
    return { notes, cards, statusOf, reviewRuns, prPipelines, summary };
  }

  function resolveSelection(filtered, all) {
    if (ui.selected?.kind === "note") {
      if (all.notes.some((n) => n.id === ui.selected.id)) return ui.selected;
    } else if (ui.selected?.kind === "agent") {
      if (all.reviewRuns.some((r) => r.id === ui.selected.id)) return ui.selected;
    } else if (ui.selected?.kind === "pr") {
      if (all.prPipelines.some((p) => p.id === ui.selected.id)) return ui.selected;
    }
    if (filtered.prPipelines.length > 0) return { kind: "pr", id: filtered.prPipelines[0].id };
    if (filtered.reviewRuns.length > 0) return { kind: "agent", id: filtered.reviewRuns[0].id };
    if (filtered.noteGroups.inRun.length > 0) {
      return { kind: "note", id: filtered.noteGroups.inRun[0].id };
    }
    if (filtered.noteGroups.open.length > 0) {
      return { kind: "note", id: filtered.noteGroups.open[0].id };
    }
    if (filtered.notes.length > 0) return { kind: "note", id: filtered.notes[0].id };
    return null;
  }

  // An edit held for a note since deleted (from the tray, or by a run) goes with it: no
  // editor can show it again, and as a draft it would hold every quit.
  function dropEditOfGoneNote() {
    if (ui.editing && !state.notes.some((note) => note.id === ui.editing.noteId)) {
      ui.editing = null;
    }
  }

  // What holds a draft a quit or a project switch would lose, as `{ kind, id }` to select:
  // a note's changed edit, a review's summary or a finding being edited, or a diff comment
  // being written. A review no longer listed (discarded, or pruned) holds none: it cannot be
  // shown, nor posted.
  function draftHolder() {
    dropEditOfGoneNote();
    // A review being posted: leaving now would cancel the request, and its sent diff comments
    // would stay saved, to be posted again.
    const posting = ui.prSubmitting.values().next();
    if (!posting.done) return { kind: "pr", id: posting.value };
    // An editor opened and left as the note was is no draft.
    const edit = ui.editing;
    if (edit?.text?.trim() && edit.text !== edit.original) return { kind: "note", id: edit.noteId };
    const listed = new Set(collectPrPipelines(pipelineGate.pipelines()).map((p) => p.id));
    for (const [id, draft] of ui.prDrafts) {
      if (!listed.has(id)) continue;
      if (draft.summary?.trim() || draft.editingFinding !== null) return { kind: "pr", id };
    }
    for (const [number, diff] of ui.prDiffs) {
      const composer = diff.composer;
      if (composer?.text?.trim() && listed.has(composer.pipeline)) {
        return { kind: "pr", id: composer.pipeline, diffOf: number };
      }
    }
    return null;
  }

  function render() {
    if (!ui.shown) return;
    dropEditOfGoneNote();
    ensureShell();
    const data = gatherData();
    forgetGonePrs(data.prPipelines);
    const filtered = filterReviews({
      notes: data.notes,
      statusOf: data.statusOf,
      reviewRuns: data.reviewRuns,
      prPipelines: data.prPipelines,
      category: ui.category,
      noteFilter: ui.noteFilter,
      query: ui.query,
    });
    ui.selected = resolveSelection(filtered, data);

    // A card drawn again keeps the focus it had (Enter on it redraws the list).
    keepFocus(viewEl, () => renderListPane(data, filtered));
    keepFocus(viewEl, () => renderDetailPane(data));
  }

  /** Lets go of what was kept for pull request reviews no longer listed. */
  function forgetGonePrs(prPipelines) {
    const ids = new Set(prPipelines.map((p) => p.id));
    const numbers = new Set(prPipelines.map((p) => p.number));
    pruneStale(ui.prDrafts, ids, (draft) => Boolean(draft.summary?.trim()));
    const loading = (diff) => [...diff.views.values()].some((view) => view.loading);
    pruneStale(
      ui.prDiffs,
      numbers,
      (diff) => loading(diff) || Boolean(diff.composer?.text?.trim()),
    );
    for (const diff of ui.prDiffs.values()) {
      pruneStale(diff.views, ids, (view) => view.loading);
    }
    pruneStale(ui.prErrors, ids);
  }

  function selectItem(kind, id) {
    // An edit left as the note was goes; a changed one is kept for when its note is shown
    // again, and holds a quit meanwhile (`hasDraft`, `revealDraft`).
    const edit = ui.editing;
    if (edit && edit.text === edit.original && (kind !== "note" || edit.noteId !== id)) {
      ui.editing = null;
    }
    ui.selected = { kind, id };
    ui.listDigest = null;
    ui.detailDigest = null;
    render();
  }

  function renderListPane(data, filtered) {
    const { listMeta, sendOpenBtn, catButtons, noteFilterButtons, listBody } = ui.dom;
    const { summary, cards } = data;
    const sendableOpen = data.notes.filter(waitsToSend).length;
    sendOpenBtn.hidden = !(state.projectOpen && sendableOpen > 0 && !runs.full());
    sendOpenBtn.textContent = sendableOpen === 1 ? "Send 1 open…" : `Send ${sendableOpen} open…`;

    listMeta.textContent = `${summary.totalNotes} notes · ${summary.findingsCount} findings`;

    const listDigest = JSON.stringify([
      ui.category,
      ui.noteFilter,
      ui.query,
      ui.selected,
      summary,
      sendableOpen,
      runs.full(),
      filtered.prPipelines.map((p) => [
        p.id,
        p.status,
        p.lane,
        p.number,
        p.title,
        p.findings?.length ?? 0,
        Boolean(p.prReviewSubmitted),
      ]),
      filtered.reviewRuns.map((r) => [r.id, r.root.agent, r.findingsCount, reviewKey(r.review)]),
      filtered.notes.map((n) => cards.get(n.id)),
    ]);
    if (listDigest === ui.listDigest) return;
    ui.listDigest = listDigest;

    // What each filter holds, on its pill (as Runs counts its filters).
    const count = (n) => (n > 0 ? String(n) : "");
    const catCounts = {
      notes: count(summary.totalNotes),
      agent: count(summary.runFindingsCount),
      prs: count(summary.prCount),
    };
    for (const [id, btn] of catButtons) {
      btn.querySelector(".runs-filter-count").textContent = catCounts[id] ?? "";
      btn.classList.toggle("tone-attention", id === "prs" && summary.pendingPrCount > 0);
    }
    const noteCounts = { open: count(summary.openCount), inRun: count(summary.inRunCount) };
    for (const [id, btn] of noteFilterButtons) {
      btn.querySelector(".runs-filter-count").textContent = noteCounts[id] ?? "";
    }

    const children = [];

    // PR Reviews
    if (filtered.prPipelines.length > 0) {
      children.push(el("div", "runs-section-head", `PR Reviews · ${filtered.prPipelines.length}`));
      for (const pr of filtered.prPipelines) {
        children.push(renderPrCard(pr));
      }
    }

    // Agent Peer Reviews
    if (filtered.reviewRuns.length > 0) {
      children.push(
        el("div", "runs-section-head", `Agent Peer Reviews · ${filtered.reviewRuns.length}`),
      );
      for (const item of filtered.reviewRuns) {
        children.push(renderAgentReviewCard(item));
      }
    }

    // Margin Notes (grouped)
    const { noteGroups } = filtered;
    const appendNoteGroup = (title, items) => {
      if (!items.length) return;
      children.push(el("div", "runs-section-head", `${title} · ${items.length}`));
      for (const note of items) {
        children.push(renderNoteListCard(note, cards.get(note.id)));
      }
    };
    appendNoteGroup("In Run", noteGroups.inRun);
    appendNoteGroup("Open Notes", noteGroups.open);
    appendNoteGroup("Done", noteGroups.done);
    appendNoteGroup("Resolved", noteGroups.resolved);

    if (children.length === 0) {
      const empty = el("div", "runs-empty-list");
      const msg =
        ui.query.trim() || ui.category !== "all" || ui.noteFilter !== "all"
          ? "No reviews or notes match this filter."
          : "No notes or reviews yet. Select lines in Files and press c to write a margin note.";
      empty.append(el("p", "empty", msg));
      if (!ui.query.trim() && ui.category === "all" && ui.noteFilter === "all") {
        const actions = el("div", "runs-empty-actions");
        const toCode = el("button", "button primary", "Go to Files");
        toCode.type = "button";
        toCode.addEventListener("click", openWorkspace);
        actions.append(toCode);
        empty.append(actions);
      }
      children.push(empty);
    }

    listBody.replaceChildren(...children);
  }

  function renderPrCard(pr) {
    const selected = ui.selected?.kind === "pr" && ui.selected.id === pr.id;
    const card = el("button", `runs-card${selected ? " selected" : ""}`);
    card.type = "button";
    card.dataset.focusKey = `card:pr:${pr.id}`;
    const top = el("div", "runs-card-top");
    const left = el("span", "runs-card-id-group");
    left.append(
      uiIcon("pr", "hub-meta-icon"),
      el("span", "run-id", `PR #${pr.number}`),
      el("span", `hub-lane-chip lane-${pr.lane}`, laneLabel(pr.lane)),
    );
    const right = el("span", "runs-card-right");
    right.append(el("span", "meta", findingsWord(pr.findings?.length ?? 0)));
    if (pr.prReviewSubmitted) {
      right.append(el("span", "run-entry-status tone-done", "Submitted"));
    }
    top.append(left, right);
    card.append(top, el("div", "runs-card-title", pr.title));
    card.addEventListener("click", () => selectItem("pr", pr.id));
    return card;
  }

  function renderAgentReviewCard(item) {
    const selected = ui.selected?.kind === "agent" && ui.selected.id === item.id;
    const card = el("button", `runs-card${selected ? " selected" : ""}`);
    card.type = "button";
    card.dataset.focusKey = `card:agent:${item.id}`;
    const top = el("div", "runs-card-top");
    const outcome = reviewOutcome(item.review);
    const left = el("span", "runs-card-id-group");
    left.append(statusIcon(outcome.icon), el("span", "run-id", item.id));
    const logo = agentLogoIcon(item.root.agent);
    if (logo) left.append(logo);
    left.append(el("span", "runs-card-agent", item.root.agent));

    const right = el("span", "runs-card-right");
    right.append(el("span", `run-entry-status tone-${outcome.tone}`, outcome.label));
    top.append(left, right);

    const stages = (item.review.stages ?? [])
      .map((s) => s.agent)
      .filter(Boolean)
      .join(" → ");
    const sub = stages ? `Reviewers: ${stages}` : "Peer review";
    card.append(top, el("div", "runs-card-sub", sub));
    card.addEventListener("click", () => selectItem("agent", item.id));
    return card;
  }

  function renderNoteListCard(note, card) {
    const selected = ui.selected?.kind === "note" && ui.selected.id === note.id;
    const row = el("div", `reviews-note-row${selected ? " selected" : ""}`);
    const btn = el("button", `runs-card reviews-note-card${selected ? " selected" : ""}`);
    btn.type = "button";
    btn.dataset.focusKey = `card:note:${note.id}`;
    const top = el("div", "runs-card-top");
    const left = el("span", "runs-card-id-group");
    const said = card.outdated ? `${card.status.label} · outdated` : card.status.label;
    const statusEl = el("span", `note-status tone-${card.status.tone}`);
    statusEl.append(statusIcon(card.status.kind), said);
    left.append(statusEl);
    const right = el("span", "runs-card-right");
    right.append(el("span", "note-place", card.place), el("span", "note-id", note.id));
    top.append(left, right);

    btn.append(top, el("div", "runs-card-title reviews-note-preview", note.body));
    btn.addEventListener("click", () => selectItem("note", note.id));
    row.append(btn);

    if (card.sendable) {
      const sendBtn = el("button", "note-send reviews-quick-send", "↗");
      sendBtn.type = "button";
      sendBtn.title = `Send ${note.id} alone · Shift-click to preview prompt`;
      sendBtn.setAttribute("aria-label", `Send note ${note.id} alone`);
      sendBtn.addEventListener("click", (event) => {
        event.stopPropagation();
        void sendNoteAlone(note, { review: event.shiftKey });
      });
      row.append(sendBtn);
    }
    return row;
  }

  // ---- Right Pane: Detail Inspectors ---------------------------------------------------------

  function renderDetailPane(data) {
    const { detailHeader, detailBody } = ui.dom;

    if (!ui.selected) {
      const sig = "empty";
      if (ui.detailDigest === sig) return;
      ui.detailDigest = sig;
      detailHeader.replaceChildren(el("span", "hub-pane-title", "Review Inspector"));
      delete detailBody.dataset.prId;
      detailBody.replaceChildren(
        el(
          "div",
          "runs-detail-empty",
          "Select a margin note, agent peer review, or pull request review on the left to inspect and act on it.",
        ),
      );
      return;
    }

    if (ui.selected.kind === "note") {
      const note = data.notes.find((n) => n.id === ui.selected.id);
      if (!note) return;
      renderNoteDetail(note, data.cards.get(note.id));
      return;
    }

    if (ui.selected.kind === "agent") {
      const item = data.reviewRuns.find((r) => r.id === ui.selected.id);
      if (!item) return;
      renderAgentReviewDetail(item);
      return;
    }

    if (ui.selected.kind === "pr") {
      const pr = data.prPipelines.find((p) => p.id === ui.selected.id);
      if (!pr) return;
      renderPrDetail(pr);
    }
  }

  // What a note's detail shows of its run `run`, as plain data, or null without one: what the
  // agent said of the note, an ask's answer, the changes on the note's target, and its last
  // steps. The detail is drawn again when this changes, not on every entry the run logs
  // (reviews-overview.js, `noteDetailDigest`). Kept for the run's entries and the note it was
  // read from in the state it had, as every draw of the view asks for it.
  let lastRunShown = null;
  // Writes an ask's answer, as it is now, into the note detail drawn last; null when that
  // detail shows none.
  let streamReply = null;
  function runShown(note, run) {
    if (!run) return null;
    const last = lastRunShown;
    if (last?.note === note && last.entries === run.entries && last.status === run.status) {
      return last.shown;
    }
    const said = agentSaid(run, note.id);
    const shown = {
      said,
      reply: !said && isAsk(note) ? replyShown(run).trim() : "",
      stats: fileStats(note, run),
      filesChanged: changedFiles(note, run),
      history: noteHistory(note, run).slice(-10),
      snapshot: hasBeforeSnapshot(run),
    };
    lastRunShown = { note, entries: run.entries, status: run.status, shown };
    return shown;
  }

  function renderNoteDetail(note, card) {
    const { detailHeader, detailBody } = ui.dom;
    const run = tray.runFor(note);
    const isEditing = ui.editing?.noteId === note.id;
    const shown = isEditing ? null : runShown(note, run);
    const sig = noteDetailDigest({
      note,
      card,
      run,
      // An ask's answer is written in place as it streams (`streamReply`): whether it shows
      // is what the detail is built from, not its text.
      shown: shown && { ...shown, reply: shown.reply !== "" },
      isEditing,
      saving: isEditing ? ui.editing.saving : false,
    });
    if (sig === ui.detailDigest) {
      if (shown) streamReply?.(shown.reply);
      return;
    }
    ui.detailDigest = sig;
    streamReply = null;

    // Header
    const titleGroup = el("div", "runs-detail-title-group");
    titleGroup.append(
      statusIcon(card.status.kind),
      el("span", "run-id", note.id),
      el("span", "hub-pane-title", fullPlace(note)),
      el("span", "runs-followup-badge", isAsk(note) ? "Question" : "Change"),
    );

    const actions = el("div", "runs-detail-actions");
    const openCodeBtn = el("button", "button", "Open in Code");
    openCodeBtn.type = "button";
    openCodeBtn.addEventListener("click", () => openNoteInCode(note));
    actions.append(openCodeBtn);

    if (card.sendable) {
      const sendBtn = el("button", "button primary", "Send alone");
      sendBtn.type = "button";
      sendBtn.title = "Send now · Shift-click to preview prompt";
      sendBtn.addEventListener("click", (event) => {
        void sendNoteAlone(note, { review: event.shiftKey });
      });
      actions.append(sendBtn);
    }

    if (!isResolved(note)) {
      const resBtn = el("button", "button", "Resolve");
      resBtn.type = "button";
      resBtn.addEventListener("click", () => void resolveNote(note));
      actions.append(resBtn);
    } else {
      const reopenBtn = el("button", "button", "Reopen");
      reopenBtn.type = "button";
      reopenBtn.addEventListener("click", () => void reopenNote(note));
      actions.append(reopenBtn);
    }

    detailHeader.replaceChildren(titleGroup, actions);

    // Body
    const sections = [];

    if (note.anchor === "lost") {
      sections.push(
        el(
          "div",
          "send-warning",
          "This note's original lines moved or changed since it was written. You can still send it or jump to its file.",
        ),
      );
    }

    // Snippet
    if (note.snippet) {
      const snipSec = el("section", "runs-detail-section");
      snipSec.append(
        el("div", "hub-subhead", `Code Context · ${fullPlace(note)}`),
        el("pre", "run-code reviews-snippet", note.snippet),
      );
      sections.push(snipSec);
    }

    // Note Body (with inline edit!)
    const bodySec = el("section", "runs-detail-section");
    const bodyHead = el("div", "reviews-section-bar");
    bodyHead.append(el("div", "hub-subhead", isAsk(note) ? "Question" : "Note"));
    const bodyBtns = el("div", "runs-detail-actions");
    if (!isEditing) {
      const editBtn = el("button", "button", "Edit");
      editBtn.type = "button";
      editBtn.addEventListener("click", () => {
        // One edit at a time: a changed one of another note is saved or cancelled first.
        dropEditOfGoneNote();
        const other = ui.editing;
        if (other && other.noteId !== note.id && other.text !== other.original) {
          showToast(`Save or cancel your edit of ${other.noteId} first.`);
          selectItem("note", other.noteId);
          return;
        }
        ui.editing = { noteId: note.id, text: note.body, original: note.body, saving: false };
        ui.detailDigest = null;
        render();
      });
      bodyBtns.append(editBtn);

      if (isAsk(note)) {
        const makeBtn = el("button", "button", "Make Change Note");
        makeBtn.type = "button";
        // One note per click: a second click while the first is on its way is not another.
        makeBtn.addEventListener("click", async () => {
          makeBtn.disabled = true;
          try {
            const problem = await makeNoteFromAsk(note);
            if (problem) onError(problem);
          } finally {
            makeBtn.disabled = false;
          }
        });
        bodyBtns.append(makeBtn);
      }

      const memBtn = el("button", "button", note.memory ? "View Memory" : "Remember");
      memBtn.type = "button";
      memBtn.addEventListener("click", () => {
        if (note.memory) openMemory(note.memory);
        else rememberNote(note);
      });
      bodyBtns.append(memBtn);

      const delBtn = el("button", "button", "Delete");
      delBtn.type = "button";
      actOnSecondClick(delBtn, {
        arm: () => {
          delBtn.textContent = "Confirm Delete";
        },
        disarm: () => {
          delBtn.textContent = "Delete";
        },
        act: () => void deleteNote(note),
      });
      bodyBtns.append(delBtn);
    }
    bodyHead.append(bodyBtns);
    bodySec.append(bodyHead);

    if (isEditing) {
      const editor = el("div", "reviews-note-editor");
      const textarea = el("textarea", "field");
      textarea.dataset.focusKey = `note-edit:${note.id}`;
      textarea.rows = 4;
      textarea.value = ui.editing.text;
      textarea.disabled = ui.editing.saving;
      textarea.addEventListener("input", () => {
        if (ui.editing) ui.editing.text = textarea.value;
      });
      const saveEdit = async () => {
        const nextBody = ui.editing?.text.trim() ?? "";
        if (!nextBody || ui.editing.saving) return;
        ui.editing.saving = true;
        ui.detailDigest = null;
        render();
        const saved = await editNote(note, nextBody);
        // Only this note's edit: another may have been opened while the save was on its way.
        if (ui.editing?.noteId === note.id) {
          if (saved) ui.editing = null;
          else ui.editing.saving = false;
        }
        ui.detailDigest = null;
        render();
      };
      textarea.addEventListener("keydown", (event) => {
        // A key that ends an input method's composition is the method's, not a command.
        if (isComposing(event)) return;
        if (event.key === "Enter" && event.metaKey) {
          event.preventDefault();
          void saveEdit();
        } else if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          // A changed text is kept: Escape is too easy a key to lose it by (Cancel drops it).
          const edit = ui.editing;
          if (edit.text.trim() && edit.text !== edit.original) {
            showToast("Save or cancel your edit of this note.");
            return;
          }
          ui.editing = null;
          ui.detailDigest = null;
          render();
        }
      });
      const editActions = el("div", "plan-gate-actions");
      const cancelBtn = el("button", "button", "Cancel");
      cancelBtn.type = "button";
      cancelBtn.disabled = ui.editing.saving;
      cancelBtn.addEventListener("click", () => {
        ui.editing = null;
        ui.detailDigest = null;
        render();
      });
      const saveBtn = el("button", "button primary", ui.editing.saving ? "Saving…" : "Save");
      saveBtn.type = "button";
      saveBtn.disabled = ui.editing.saving;
      saveBtn.addEventListener("click", () => void saveEdit());
      editActions.append(cancelBtn, saveBtn);
      editor.append(textarea, editActions);
      bodySec.append(editor);
      queueMicrotask(() => focusUnlessTyping(textarea));
    } else {
      bodySec.append(el("div", "reviews-note-body-card", note.body));
    }
    sections.push(bodySec);

    // Linked Run & Agent Response
    if (run) {
      const runSec = el("section", "runs-detail-section runs-turn-section");
      const runHead = el("div", "reviews-section-bar");
      const runInfo = el("div", "runs-detail-title-group");
      runInfo.append(
        statusIcon(card.status.kind),
        el("span", "run-id", run.id),
        el("span", "runs-card-agent", run.agent),
        el("span", `run-entry-status tone-${statusLine(run).tone}`, statusWord(run)),
      );
      const runBtns = el("div", "runs-detail-actions");
      const openRunBtn = el("button", "button", "Open in Runs");
      openRunBtn.type = "button";
      openRunBtn.addEventListener("click", () => openRunInRuns(run.id));
      runBtns.append(openRunBtn);
      if (hasBeforeSnapshot(run)) {
        const diffBtn = el("button", "button", "Walkthrough");
        diffBtn.type = "button";
        diffBtn.addEventListener("click", () => showChanges(run.id, run.id));
        runBtns.append(diffBtn);
      }
      runHead.append(runInfo, runBtns);
      runSec.append(runHead);

      // Read again when the note is edited: `shown` is left out of the redraw check then.
      const { said, reply, stats, filesChanged, history } = shown ?? runShown(note, run);
      if (said) {
        runSec.append(el("div", "runs-followup-prompt", said));
      } else if (reply) {
        const prose = el("div", "run-message");
        fillMarkdown(prose, reply);
        runSec.append(prose);
        streamReply = (now) => fillMarkdown(prose, now);
      }

      if (stats) {
        runSec.append(el("div", "meta", `Changes on target: +${stats.added} −${stats.removed}`));
      }
      if (filesChanged.length > 0) {
        const list = el("div", "runs-notes-row");
        for (const f of filesChanged) {
          const chip = el("button", "runs-note-chip");
          chip.type = "button";
          chip.append(el("span", "", f.path), el("span", "meta", `+${f.added} −${f.removed}`));
          chip.addEventListener("click", () => openFileAtLine(f.path, null));
          list.append(chip);
        }
        runSec.append(list);
      }

      if (history.length > 0) {
        const list = el("div", "runs-tool-list");
        for (const step of history) {
          const row = el("div", "runs-check-row");
          if (step.kind === "tool") {
            row.append(
              el("span", `tool-state ${step.state}`, toolMark(step)),
              el("span", "runs-tool-verb", step.verb),
              el("span", "runs-tool-target", step.target),
            );
          } else {
            row.append(
              statusIcon(step.status === "completed" ? "resolved" : "pending"),
              el("span", "", step.text),
            );
          }
          list.append(row);
        }
        runSec.append(list);
      }

      sections.push(runSec);
    }

    delete detailBody.dataset.prId;
    detailBody.replaceChildren(...sections);
  }

  function renderAgentReviewDetail(item) {
    const { detailHeader, detailBody } = ui.dom;
    const { root, latest, review } = item;
    const busy = Boolean(runs.busyThread(root.id));
    const sig = JSON.stringify(["agent", root.id, latest.id, reviewKey(review), busy, reviewers()]);
    if (sig === ui.detailDigest) return;
    ui.detailDigest = sig;

    const outcome = reviewOutcome(review);
    const titleGroup = el("div", "runs-detail-title-group");
    titleGroup.append(
      statusIcon(outcome.icon),
      el("span", "run-id", root.id),
      el("span", "hub-pane-title", `Peer Review · ${root.agent}`),
      el("span", `run-entry-status tone-${outcome.tone}`, outcome.label),
    );

    const actions = el("div", "runs-detail-actions");
    const openRunBtn = el("button", "button", "Open in Runs");
    openRunBtn.type = "button";
    openRunBtn.addEventListener("click", () => openRunInRuns(root.id));
    actions.append(openRunBtn);

    if (hasBeforeSnapshot(root)) {
      const diffBtn = el("button", "button", "Walkthrough");
      diffBtn.type = "button";
      diffBtn.addEventListener("click", () => showChanges(root.id, latest.id));
      actions.append(diffBtn);
    }

    const againBtn = el("button", "button primary", "Review again");
    againBtn.type = "button";
    againBtn.disabled = busy || reviewers().length === 0;
    // Off once clicked, so a second click asks for no second review; drawn again once it is
    // asked, failed or not.
    againBtn.addEventListener("click", () => {
      againBtn.disabled = true;
      void runs.startReview(root.id).finally(() => {
        ui.detailDigest = null;
        render();
      });
    });
    actions.append(againBtn);

    detailHeader.replaceChildren(titleGroup, actions);

    const sections = [];

    // Reviewer stages (clickable to open the stage's run log)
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
        card.addEventListener("click", () => runs.openRun(stage.id));
        grid.append(card);
      }
      stagesSec.append(grid);
      for (const notice of review.notices ?? []) {
        stagesSec.append(el("div", "run-notice", notice));
      }
      for (const problem of review.problems ?? []) {
        stagesSec.append(
          el("div", "run-notice", `A reviewer's findings could not be read: ${problem}`),
        );
      }
      sections.push(stagesSec);
    }

    // Findings
    const findings = review.findings ?? [];
    const findSec = el("section", "runs-detail-section");
    findSec.append(el("div", "hub-subhead", `Findings (${findings.length})`));
    if (findings.length === 0) {
      findSec.append(el("p", "empty", outcome.emptyMessage || "No issues raised by reviewers."));
    } else {
      const list = el("div", "runs-findings-list");
      for (const f of findings) {
        const card = el("div", "runs-finding-card");
        const head = el("div", "runs-finding-head");
        head.append(el("span", "run-id", f.id), el("span", "runs-finding-where", findingPlace(f)));
        if (f.verdict?.word) {
          head.append(el("span", "runs-followup-badge", f.verdict.word));
        }
        if (f.memory) {
          const memBtn = el("button", "button", `Memory ${f.memory}`);
          memBtn.type = "button";
          memBtn.addEventListener("click", () => openMemory(f.memory));
          head.append(memBtn);
        }
        if (f.path) {
          const openBtn = el("button", "button", "Open in Code");
          openBtn.type = "button";
          openBtn.addEventListener("click", () => openFileAtLine(f.path, f.line ?? null));
          head.append(openBtn);

          const noteBtn = el("button", "button primary", "Create Note");
          noteBtn.type = "button";
          noteBtn.addEventListener("click", async () => {
            noteBtn.disabled = true;
            const err = await createNoteFromFinding(f);
            if (err) {
              onError(err);
              noteBtn.disabled = false;
            }
          });
          head.append(noteBtn);
        }
        card.append(head, el("div", "runs-finding-text", f.text));
        if (f.fix) card.append(el("div", "hub-insp-hint", `Suggested fix: ${f.fix}`));
        if (f.verdict?.text) card.append(el("div", "hub-insp-hint", `Judge: ${f.verdict.text}`));
        list.append(card);
      }
      findSec.append(list);
    }
    sections.push(findSec);

    delete detailBody.dataset.prId;
    detailBody.replaceChildren(...sections);
  }

  // A pull request's manual diff comments, saved by its number (`api/pr/draft-comments`), and
  // the one being written; each review's diff is kept apart, in `views` by the review's id
  // (`diffViewOf`), as two reviews of one pull request may have read different diffs.
  function prDiffStateFor(number) {
    let st = ui.prDiffs.get(number);
    if (!st) {
      st = {
        views: new Map(),
        draftComments: [],
        // Whether `draftComments` holds the saved ones: the detail makes this state before
        // the diff is ever opened, and the post must not take its empty list for them.
        draftsLoaded: false,
        // `{ pipeline, path, line, side, text }`: shown only on that review's diff.
        composer: null,
        // The last save of `draftComments` asked (`persistPrDraftComments`): the next waits.
        saving: Promise.resolve(),
      };
      ui.prDiffs.set(number, st);
    }
    return st;
  }

  // Review `id`'s diff in `st`: whether it is open, and its read.
  function diffViewOf(st, id) {
    let view = st.views.get(id);
    if (!view) {
      view = { open: false, loading: false, error: null, detail: null, expandedFiles: new Set() };
      st.views.set(id, view);
    }
    return view;
  }

  // The diff of `pr`, review `pr.id` of pull request `pr.number`: the one that review read,
  // which its comments are posted against, though the pull request moved on since
  // (`reviewedOid`, src/site.rs `pr_diff_detail`). One read for another review of the same
  // pull request is read again.
  async function togglePrDiff(pr) {
    const { number } = pr;
    const st = diffViewOf(prDiffStateFor(number), pr.id);
    if (st.open) {
      st.open = false;
      ui.detailDigest = null;
      render();
      return;
    }
    st.open = true;
    if (!st.detail && !st.loading) {
      st.loading = true;
      st.error = null;
      ui.detailDigest = null;
      render();
      try {
        const query = `number=${encodeURIComponent(number)}&pipeline=${encodeURIComponent(pr.id)}`;
        // The saved comments are read once for the pull request, whichever of its reviews
        // opens first: read again, they would replace those added since, or sent and not yet
        // cleared (a second review of it shares them).
        const drafts = prDiffStateFor(number);
        const [diffRes, draftRes] = await Promise.all([
          fetch(`api/pr/diff?${query}`),
          drafts.draftsLoaded
            ? null
            : fetch(`api/pr/draft-comments?number=${encodeURIComponent(number)}`),
        ]);
        if (!diffRes.ok) throw new Error(await diffRes.text());
        // Not read, the saved comments would be replaced by the next one added.
        const saved = draftRes ? await savedDraftComments(draftRes) : null;
        st.detail = await diffRes.json();
        if (saved && !drafts.draftsLoaded) {
          drafts.draftComments = saved;
          drafts.draftsLoaded = true;
        }
      } catch (error) {
        st.error = String(error?.message ?? error);
      } finally {
        st.loading = false;
        ui.detailDigest = null;
        render();
      }
    } else {
      ui.detailDigest = null;
      render();
    }
  }

  /** The saved diff comments `response` holds, or an error saying they could not be read. */
  async function savedDraftComments(response) {
    if (!response.ok) {
      const why = (await response.text()) || `HTTP ${response.status}`;
      throw new Error(`The saved diff comments could not be read: ${why}`);
    }
    const saved = await response.json();
    return Array.isArray(saved) ? saved : [];
  }

  /**
   * After a review of `number` was posted: its summary cleared, and the diff comments it sent
   * taken from the drafts. Any added while it was posted stay.
   */
  function clearPosted(draft, number, sent) {
    draft.summary = "";
    const diffState = ui.prDiffs.get(number);
    if (!diffState || sent.length === 0) return;
    // Saved in turn behind any save still on its way, which could otherwise land after and
    // write the posted comments back, to be posted again.
    void persistPrDraftComments(number, draftsLeftAfterPost(diffState.draftComments, sent));
  }

  /**
   * Whether the diff comment being written in `diffState` has text, which Escape or opening
   * another line's box would lose: the engineer is told to add or cancel it instead.
   */
  function holdsComment(diffState) {
    if (!diffState.composer?.text?.trim()) return false;
    showToast("Add or cancel the comment you are writing first.");
    return true;
  }

  function persistPrDraftComments(number, comments) {
    const st = prDiffStateFor(number);
    st.draftComments = comments;
    ui.detailDigest = null;
    render();
    // One save at a time, each of the comments as they are when it is sent: two quick changes
    // saved at once could land in either order, and the older list be kept.
    st.saving = st.saving.then(() => saveDraftComments(number, st));
    return st.saving;
  }

  async function saveDraftComments(number, st) {
    // The comments stay in memory either way, and Submit sends them; what a failed save
    // loses is the draft across a restart, so the engineer hears of it.
    // None left: the file goes, so none of the comments a post sent comes back with it.
    try {
      const response =
        st.draftComments.length > 0
          ? await fetch("api/pr/draft-comments", {
              method: "POST",
              body: JSON.stringify({ number, comments: st.draftComments }),
            })
          : await fetch(`api/pr/draft-comments?number=${encodeURIComponent(number)}`, {
              method: "DELETE",
            });
      if (!response.ok) throw new Error((await response.text()) || `HTTP ${response.status}`);
    } catch (error) {
      showToast(`The draft comments on PR #${number} were not saved: ${error?.message ?? error}`);
    }
  }

  function prDraftFor(pr) {
    const findingIds = (pr.findings ?? []).map((f) => f.id);
    let draft = ui.prDrafts.get(pr.id);
    if (!draft) {
      draft = {
        included: new Set(findingIds),
        knownFindings: new Set(findingIds),
        edits: new Map(),
        editingFinding: null,
        verdictTouched: false,
        verdict:
          pr.status === "running" ? "comment" : findingIds.length ? "requestChanges" : "approve",
        summary: "",
      };
      ui.prDrafts.set(pr.id, draft);
    } else {
      for (const id of findingIds) {
        if (!draft.knownFindings.has(id)) {
          draft.knownFindings.add(id);
          draft.included.add(id);
        }
      }
      if (!draft.verdictTouched && pr.status !== "running") {
        draft.verdict = findingIds.length ? "requestChanges" : "approve";
      }
    }
    return draft;
  }

  const parsedDiffCache = new WeakMap();

  function parsedDiffFor(detail) {
    if (!detail) return [];
    let cached = parsedDiffCache.get(detail);
    if (!cached) {
      cached = parsePatch(detail.diff ?? "");
      parsedDiffCache.set(detail, cached);
    }
    return cached;
  }

  function eligibleNotes() {
    return state.notes.filter(
      (n) =>
        n.target === "lines" &&
        n.intent !== "ask" &&
        !isResolved(n) &&
        n.anchor !== "lost" &&
        n.lines?.end,
    );
  }

  async function submitPrReview(pr) {
    if (ui.prSubmitting.has(pr.id) || ui.prPostedUnrecorded.has(pr.id)) return;
    const draft = prDraftFor(pr);
    ui.prSubmitting.add(pr.id);
    ui.prErrors.delete(pr.id);
    ui.detailDigest = null;
    render();
    try {
      await postPrReview(pr, draft);
    } catch (error) {
      ui.prErrors.set(pr.id, String(error?.message ?? error));
    } finally {
      ui.prSubmitting.delete(pr.id);
      ui.detailDigest = null;
      render();
    }
  }

  async function postPrReview(pr, draft) {
    const comments = [];
    const generalFindings = [];
    for (const finding of pr.findings ?? []) {
      if (!draft.included.has(finding.id)) continue;
      const customText = draft.edits.get(finding.id);
      let body = customText !== undefined ? customText : finding.text;
      if (customText === undefined && finding.fix) body += `\n\nSuggested fix: ${finding.fix}`;
      if (finding.memory) body += `\n\n_(Team memory: \`${finding.memory}\`)_`;
      if (finding.path && finding.line && finding.line >= 1) {
        comments.push({ path: finding.path, line: finding.line, body });
      } else {
        generalFindings.push(`- **${finding.id}**: ${body}`);
      }
    }
    const diffState = prDiffStateFor(pr.number);
    if (!diffState.draftsLoaded) {
      // The saved manual diff comments go with the review though the diff was never opened.
      // Not read, the review is not posted: it would go without them.
      const res = await fetch(`api/pr/draft-comments?number=${encodeURIComponent(pr.number)}`);
      const saved = await savedDraftComments(res);
      // The diff, opened meanwhile, may have read them first and had one added since: that
      // list is the newer one.
      if (!diffState.draftsLoaded) {
        diffState.draftComments = saved;
        diffState.draftsLoaded = true;
      }
    }
    // Each with the commit it was written on: the server puts one written on another commit
    // than the review's in its body (src/github.rs, `partition_comments`).
    const sent = [...diffState.draftComments];
    const firstDraft = comments.length;
    for (const { path, line, side, body, commit } of sent) {
      comments.push({ path, line, side: side || "RIGHT", body, ...(commit ? { commit } : {}) });
    }
    for (const note of eligibleNotes()) {
      if (!draft.included.has(note.id)) continue;
      comments.push({ path: note.path, line: note.lines.end, body: note.body });
    }
    let finalBody = draft.summary.trim();
    if (generalFindings.length > 0) {
      const section = `### Additional Findings\n${generalFindings.join("\n")}`;
      finalBody = finalBody ? `${finalBody}\n\n${section}` : section;
    }

    const response = await fetch("api/pr/submit-review", {
      method: "POST",
      body: JSON.stringify({
        pipeline: pr.id,
        number: pr.number,
        verdict: draft.verdict,
        body: finalBody,
        comments,
        // The posting this page showed: one made since, in another window, is refused.
        lastSubmittedAt: pr.prReviewSubmitted?.submittedAt ?? null,
      }),
    });
    if (!response.ok) {
      const message = await response.text();
      throw new Error(message || `HTTP ${response.status}`);
    }
    const outcome = await response.json().catch(() => null);
    // A draft the body had no room for was posted nowhere: it stays a draft.
    const kept = draftsLeftOut(sent, firstDraft, outcome?.leftOut);
    clearPosted(
      draft,
      pr.number,
      sent.filter((comment) => !kept.includes(comment)),
    );
    if (outcome?.notRecorded) {
      // On GitHub already, though its pipeline does not say so: posting again would post it
      // twice.
      ui.prPostedUnrecorded.add(pr.id);
      throw new Error(outcome.notRecorded);
    }
    const inlineCount = outcome?.inlinePosted ?? comments.length;
    const foldedCount = outcome?.foldedIntoBody ?? 0;
    const detail =
      foldedCount > 0
        ? `${inlineCount} inline, ${foldedCount} folded into body`
        : `${inlineCount} inline comments`;
    const leftOut = outcome?.leftOut?.length ?? 0;
    const unposted =
      leftOut > 0
        ? ` ${leftOut} did not fit in its body${kept.length > 0 ? `; ${kept.length} kept as drafts` : ""}.`
        : "";
    onPrSubmitted(`Submitted review to PR #${pr.number} (${detail}).${unposted}`);
  }

  function renderPrDiffSection(pr, diffState) {
    const view = diffViewOf(diffState, pr.id);
    const sec = el("section", "runs-detail-section");
    const head = el("div", "hub-roster-head");
    head.append(el("div", "hub-subhead", `PR #${pr.number} Diff`));
    if (view.detail?.baseRef && view.detail?.headRef) {
      head.append(el("span", "meta", `${view.detail.headRef} → ${view.detail.baseRef}`));
    }
    sec.append(head);

    if (view.loading) {
      sec.append(el("p", "hub-insp-hint", "Loading PR diff from GitHub…"));
      return sec;
    }
    if (view.error) {
      sec.append(el("div", "hub-banner", `Could not load PR diff: ${view.error}`));
      return sec;
    }
    const moved = movedSinceReview(view.detail);
    if (moved) sec.append(el("p", "hub-insp-hint", moved));
    const files = parsedDiffFor(view.detail);
    if (files.length === 0) {
      sec.append(el("p", "hub-insp-hint", "No changed files in this PR diff."));
      return sec;
    }

    sec.append(
      el(
        "p",
        "hub-insp-hint",
        "Click any diff line number to attach a manual inline comment to this GitHub review.",
      ),
    );

    // Progressive line budget matching `changes-view.js` + delegated click handling and
    // in-place inline comment composer so large PR diffs never stall or rebuild on click.
    const INITIAL_LINE_BUDGET = 800;
    const FILE_LINE_CAP = 300;
    let remainingBudget = INITIAL_LINE_BUDGET;
    let activeComposerEl = null;

    function closeComposerInPlace() {
      if (activeComposerEl) {
        activeComposerEl.remove();
        activeComposerEl = null;
      }
      diffState.composer = null;
    }

    function buildComposerEl(path, lineNum, side) {
      const comp = el("div", "reviews-pr-diff-composer");
      const area = el("textarea", "field");
      area.rows = 2;
      area.dataset.focusKey = `diff-comment:${pr.id}:${path}:${lineNum}:${side}`;
      area.placeholder = `Comment on ${path}:${lineNum} (${side})…`;
      area.value = diffState.composer?.text ?? "";
      area.addEventListener("input", () => {
        if (diffState.composer) diffState.composer.text = area.value;
      });
      area.addEventListener("keydown", (event) => {
        if (isComposing(event)) return;
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          if (holdsComment(diffState)) return;
          closeComposerInPlace();
        }
      });
      queueMicrotask(() => focusUnlessTyping(area));
      const compActs = el("div", "plan-gate-actions");
      const cancelBtn = el("button", "button", "Cancel");
      cancelBtn.type = "button";
      cancelBtn.addEventListener("click", closeComposerInPlace);
      const addBtn = el("button", "button primary", "Add Comment");
      addBtn.type = "button";
      addBtn.addEventListener("click", () => {
        const body = (diffState.composer?.text ?? area.value).trim();
        if (!body) return;
        // Saved with the commit it was written on, which places it when posted.
        const commit = shownCommit(view.detail);
        const next = [
          ...diffState.draftComments,
          {
            path,
            line: lineNum,
            side,
            body,
            ...(commit ? { commit } : {}),
          },
        ];
        closeComposerInPlace();
        void persistPrDraftComments(pr.number, next);
      });
      compActs.append(cancelBtn, addBtn);
      comp.append(area, compActs);
      return comp;
    }

    function buildLineRow(filePath, line) {
      const isDel = line.kind === "del";
      const lineNum = isDel ? line.old : line.new;
      const side = isDel ? "LEFT" : "RIGHT";
      const row = el("div", `changes-line ${line.kind}`);
      let oldCell;
      if (isDel && line.old !== null) {
        oldCell = el("button", "changes-number new", String(line.old));
        oldCell.type = "button";
        oldCell.title = `Add PR comment on ${filePath}:${line.old} (LEFT)`;
        oldCell.dataset.commentPath = filePath;
        oldCell.dataset.commentLine = String(line.old);
        oldCell.dataset.commentSide = "LEFT";
      } else {
        oldCell = el("span", "changes-number", line.old === null ? "" : String(line.old));
      }
      let newCell;
      if (!isDel && line.new !== null) {
        newCell = el("button", "changes-number new", String(line.new));
        newCell.type = "button";
        newCell.title = `Add PR comment on ${filePath}:${line.new} (RIGHT)`;
        newCell.dataset.commentPath = filePath;
        newCell.dataset.commentLine = String(line.new);
        newCell.dataset.commentSide = "RIGHT";
      } else {
        newCell = el("span", "changes-number", line.new === null ? "" : String(line.new));
      }
      const prefix = line.kind === "add" ? "+" : line.kind === "del" ? "-" : " ";
      row.append(
        oldCell,
        newCell,
        el("span", "changes-sign", prefix),
        el("span", "changes-text", line.text),
      );
      return { row, lineNum, side };
    }

    function appendHunks(fileBox, file, startIndex, maxLines) {
      const flat = [];
      for (const hunk of file.hunks) {
        flat.push({ kind: "hunk", header: hunk.header });
        for (const line of hunk.lines) flat.push({ kind: "line", line });
      }
      let drawnLines = 0;
      let idx = startIndex;
      let currentHunk = null;
      while (idx < flat.length && drawnLines < maxLines) {
        const entry = flat[idx];
        idx += 1;
        if (entry.kind === "hunk") {
          currentHunk = el("div", "changes-hunk-block");
          const hunkHead = el("div", "changes-hunk");
          hunkHead.append(el("span", "changes-hunk-header", entry.header));
          currentHunk.append(hunkHead);
          fileBox.append(currentHunk);
          continue;
        }
        if (!currentHunk) {
          currentHunk = el("div", "changes-hunk-block");
          fileBox.append(currentHunk);
        }
        const { row, lineNum, side } = buildLineRow(file.path, entry.line);
        currentHunk.append(row);
        drawnLines += 1;
        if (
          diffState.composer &&
          diffState.composer.pipeline === pr.id &&
          diffState.composer.path === file.path &&
          diffState.composer.line === lineNum &&
          diffState.composer.side === side
        ) {
          activeComposerEl = buildComposerEl(file.path, lineNum, side);
          currentHunk.append(activeComposerEl);
        }
      }
      const hiddenLines = flat.slice(idx).filter((entry) => entry.kind === "line").length;
      if (hiddenLines > 0) {
        const moreBtn = el(
          "button",
          "button changes-more",
          `Show remaining ${hiddenLines} line${hiddenLines === 1 ? "" : "s"}`,
        );
        moreBtn.type = "button";
        moreBtn.addEventListener("click", () => {
          view.expandedFiles.add(file.path);
          moreBtn.remove();
          appendHunks(fileBox, file, idx, Number.POSITIVE_INFINITY);
        });
        fileBox.append(moreBtn);
      }
      return drawnLines;
    }

    sec.addEventListener("click", (event) => {
      const btn = event.target.closest("button[data-comment-path]");
      if (!btn || !sec.contains(btn)) return;
      if (holdsComment(diffState)) return;
      const path = btn.dataset.commentPath;
      const lineNum = Number(btn.dataset.commentLine);
      const side = btn.dataset.commentSide;
      if (!path || !Number.isFinite(lineNum) || !side) return;
      closeComposerInPlace();
      diffState.composer = { pipeline: pr.id, path, line: lineNum, side, text: "" };
      const row = btn.closest(".changes-line");
      if (row) {
        activeComposerEl = buildComposerEl(path, lineNum, side);
        row.after(activeComposerEl);
      }
    });

    for (const file of files) {
      const fileBox = el("div", "changes-file");
      const fileHead = el("header", "changes-file-head");
      fileHead.append(
        el("span", "changes-path", file.path),
        el("span", "changes-stats", `+${file.added} -${file.removed}`),
      );
      fileBox.append(fileHead);
      const forceExpanded =
        view.expandedFiles.has(file.path) ||
        (diffState.composer?.pipeline === pr.id && diffState.composer?.path === file.path);
      if (forceExpanded) {
        appendHunks(fileBox, file, 0, Number.POSITIVE_INFINITY);
      } else {
        const fileBudget = remainingBudget > 0 ? Math.min(FILE_LINE_CAP, remainingBudget) : 0;
        if (fileBudget === 0) {
          const totalLines = file.hunks.reduce((sum, h) => sum + h.lines.length, 0);
          const expandBtn = el(
            "button",
            "button changes-more",
            `Show diff (${totalLines} line${totalLines === 1 ? "" : "s"})`,
          );
          expandBtn.type = "button";
          expandBtn.addEventListener("click", () => {
            view.expandedFiles.add(file.path);
            expandBtn.remove();
            appendHunks(fileBox, file, 0, Number.POSITIVE_INFINITY);
          });
          fileBox.append(expandBtn);
        } else {
          const drawn = appendHunks(fileBox, file, 0, fileBudget);
          remainingBudget = Math.max(0, remainingBudget - drawn);
        }
      }
      sec.append(fileBox);
    }

    if (diffState.draftComments.length > 0) {
      const draftsWrap = el("div", "runs-findings-list");
      draftsWrap.append(
        el("div", "hub-subhead", `Manual PR Diff Comments (${diffState.draftComments.length})`),
      );
      diffState.draftComments.forEach((c, idx) => {
        const row = el("div", "proposal-item reviews-pr-finding-row");
        const info = el("div", "proposal-text");
        info.append(
          el("div", "proposal-title", `${c.path}:${c.line} (${c.side || "RIGHT"})`),
          el("div", "hub-insp-hint", c.body),
        );
        const delBtn = el("button", "button", "Remove");
        delBtn.type = "button";
        delBtn.addEventListener("click", () => {
          const next = diffState.draftComments.filter((_, i) => i !== idx);
          void persistPrDraftComments(pr.number, next);
        });
        row.append(info, delBtn);
        draftsWrap.append(row);
      });
      sec.append(draftsWrap);
    }
    return sec;
  }

  function renderPrDetail(pr) {
    const { detailHeader, detailBody } = ui.dom;
    const draft = prDraftFor(pr);
    const diffState = prDiffStateFor(pr.number);
    const diffView = diffViewOf(diffState, pr.id);
    const submitting = ui.prSubmitting.has(pr.id);
    const submitError = ui.prErrors.get(pr.id) ?? null;
    const lineNotes = eligibleNotes();

    const sig = JSON.stringify([
      "pr",
      pr.id,
      pr.status,
      pr.findings,
      pr.prReviewSubmitted,
      lineNotes.map((n) => [n.id, n.path, n.lines?.end, n.body]),
      draft.editingFinding,
      draft.editingFinding === null ? draft.edits.size : null,
      diffView.open,
      diffView.loading,
      diffView.error,
      diffState.draftComments.length,
      diffState.composer
        ? `${diffState.composer.path}:${diffState.composer.line}:${diffState.composer.side}`
        : null,
      submitting,
      submitError,
      ui.prPostedUnrecorded.has(pr.id),
    ]);
    if (sig === ui.detailDigest) return;
    ui.detailDigest = sig;

    const titleGroup = el("div", "runs-detail-title-group");
    titleGroup.append(
      el("span", `hub-lane-chip lane-${pr.lane}`, `${laneLabel(pr.lane)} Lane`),
      uiIcon("pr", "hub-meta-icon"),
      el("span", "hub-pane-title", `PR #${pr.number}: ${pr.title}`),
    );
    const actions = el("div", "runs-detail-actions");
    const diffOpen = diffView.open;
    const diffBtn = el("button", "button", diffOpen ? "Hide PR Diff" : "View PR Diff");
    diffBtn.type = "button";
    diffBtn.addEventListener("click", () => void togglePrDiff(pr));
    actions.append(diffBtn);
    if (webUrl(pr.url)) {
      const ghLink = el("a", "button", "GitHub ↗");
      ghLink.href = webUrl(pr.url);
      ghLink.rel = "noopener noreferrer";
      actions.append(ghLink);
    }
    const openRunsBtn = el("button", "button", "Open in Runs");
    openRunsBtn.type = "button";
    openRunsBtn.addEventListener("click", () => openPipelineInRuns(pr.id));
    actions.append(openRunsBtn);
    detailHeader.replaceChildren(titleGroup, actions);

    const sections = [];
    if (diffOpen) {
      sections.push(renderPrDiffSection(pr, diffState));
    }
    if (pr.status === "running") {
      sections.push(
        el(
          "div",
          "hub-banner",
          "This PR review pipeline is still running. Wait for all stages to finish before approving, or post a comment now.",
        ),
      );
    }
    if (pr.prReviewSubmitted) {
      sections.push(
        el(
          "div",
          "hub-banner",
          `Previously submitted (${pr.prReviewSubmitted.verdict}, ${pr.prReviewSubmitted.commentsCount} comments).`,
        ),
      );
    }

    // Findings selection (with inline edit before posting)
    const findings = pr.findings ?? [];
    const findSec = el("section", "runs-detail-section");
    findSec.append(el("div", "hub-subhead", `Agent Findings (${findings.length})`));
    if (findings.length === 0) {
      findSec.append(el("p", "hub-insp-hint", "No structured agent findings recorded yet."));
    } else {
      const list = el("div", "proposal-list");
      for (const f of findings) {
        const hasLine = Boolean(f.path && f.line && f.line >= 1);
        const row = el("div", "proposal-item reviews-pr-finding-row");
        const cb = postilCheckbox({
          checked: draft.included.has(f.id),
          disabled: submitting,
          ariaLabel: `Include finding ${f.id}`,
          onChange: (checked) => {
            if (checked) draft.included.add(f.id);
            else draft.included.delete(f.id);
          },
        });
        const where = hasLine ? `${f.path}:${f.line}` : "(included in summary)";
        const info = el("div", "proposal-text");
        const currentText =
          draft.edits.get(f.id) ?? (f.fix ? `${f.text}\n\nSuggested fix: ${f.fix}` : f.text);
        info.append(
          el("div", "proposal-title", `${f.id} · ${where}${f.memory ? ` · ${f.memory}` : ""}`),
        );
        if (draft.editingFinding === f.id) {
          const area = el("textarea", "field");
          area.rows = 3;
          area.dataset.focusKey = `finding-edit:${pr.id}:${f.id}`;
          area.value = currentText;
          area.addEventListener("input", () => {
            draft.edits.set(f.id, area.value);
          });
          area.addEventListener("keydown", (event) => {
            if (isComposing(event)) return;
            if (event.key === "Escape") {
              event.preventDefault();
              event.stopPropagation();
              draft.editingFinding = null;
              ui.detailDigest = null;
              render();
            }
          });
          queueMicrotask(() => focusUnlessTyping(area));
          const doneBtn = el("button", "button primary", "Done");
          doneBtn.type = "button";
          doneBtn.addEventListener("click", () => {
            draft.editingFinding = null;
            ui.detailDigest = null;
            render();
          });
          info.append(area, doneBtn);
        } else {
          info.append(el("div", "hub-insp-hint", currentText));
        }
        row.append(cb, info);
        if (draft.editingFinding !== f.id) {
          const editBtn = el("button", "button", "Edit");
          editBtn.type = "button";
          editBtn.disabled = submitting;
          editBtn.addEventListener("click", () => {
            draft.editingFinding = f.id;
            ui.detailDigest = null;
            render();
          });
          row.append(editBtn);
        }
        if (f.path) {
          const openBtn = el("button", "button", "Open");
          openBtn.type = "button";
          openBtn.addEventListener("click", () => openFileAtLine(f.path, f.line ?? null));
          row.append(openBtn);
        }
        list.append(row);
      }
      findSec.append(list);
    }
    sections.push(findSec);

    // Eligible open margin notes
    if (lineNotes.length > 0) {
      const notesSec = el("section", "runs-detail-section");
      notesSec.append(el("div", "hub-subhead", `Your Open Margin Notes (${lineNotes.length})`));
      const list = el("div", "proposal-list");
      for (const n of lineNotes) {
        const row = el("label", "proposal-item");
        const cb = postilCheckbox({
          checked: draft.included.has(n.id),
          disabled: submitting,
          ariaLabel: `Include note ${n.id}`,
          onChange: (checked) => {
            if (checked) draft.included.add(n.id);
            else draft.included.delete(n.id);
          },
        });
        const info = el("div", "proposal-text");
        info.append(
          el("div", "proposal-title", `${n.id} · ${n.path}:${n.lines.end}`),
          el("div", "hub-insp-hint", n.body),
        );
        row.append(cb, info);
        list.append(row);
      }
      notesSec.append(list);
      sections.push(notesSec);
    }

    // Verdict + Summary + Submit
    const submitSec = el("section", "runs-detail-section runs-turn-section");
    const verdictRow = el("div", "pr-verdict-row");
    verdictRow.append(el("span", "hub-subhead", "GitHub Verdict"));
    const select = el("select", "select");
    select.setAttribute("aria-label", "GitHub review verdict");
    select.disabled = submitting;
    for (const [val, label] of [
      ["comment", "Comment"],
      ["approve", "Approve"],
      ["requestChanges", "Request Changes"],
    ]) {
      const opt = el("option", "", label);
      opt.value = val;
      opt.selected = draft.verdict === val;
      select.append(opt);
    }
    select.addEventListener("change", () => {
      draft.verdict = select.value;
      draft.verdictTouched = true;
    });
    verdictRow.append(select);

    const sumLabel = el("label", "plan-gate-field");
    sumLabel.append(el("span", "hub-subhead", "Overall review summary"));
    const sumArea = el("textarea", "field");
    sumArea.dataset.focusKey = `pr-summary:${pr.number}`;
    sumArea.rows = 3;
    sumArea.value = draft.summary;
    sumArea.disabled = submitting;
    sumArea.placeholder = "Optional overall summary posted with the review…";
    sumArea.addEventListener("input", () => {
      draft.summary = sumArea.value;
    });
    sumLabel.append(sumArea);

    const foot = el("div", "plan-gate-actions");
    if (submitError) {
      foot.append(el("span", "settings-status failed", submitError));
    }
    const postBtn = el("button", "button primary hub-icon-btn");
    postBtn.type = "button";
    const posted = ui.prPostedUnrecorded.has(pr.id);
    postBtn.disabled = submitting || posted;
    let postLabel = `Post Review to PR #${pr.number}`;
    if (submitting) postLabel = "Posting…";
    else if (posted) postLabel = `Posted to PR #${pr.number}`;
    postBtn.append(el("span", "", postLabel), uiIcon("arrowRight"));
    postBtn.addEventListener("click", () => void submitPrReview(pr));
    foot.append(postBtn);

    submitSec.append(verdictRow, sumLabel, foot);
    sections.push(submitSec);

    const prKey = String(pr.id);
    const samePr = detailBody.dataset.prId === prKey;
    const scrollTop = samePr ? detailBody.scrollTop : 0;
    detailBody.dataset.prId = prKey;
    detailBody.replaceChildren(...sections);
    detailBody.scrollTop = scrollTop;
  }

  function badgeState() {
    const openNotesCount = state.notes.filter(waitsToSend).length;
    const pendingPrCount = collectPrPipelines(pipelineGate.pipelines()).filter(
      (p) => !p.prReviewSubmitted,
    ).length;
    return { openNotesCount, pendingPrCount };
  }

  return {
    show() {
      ui.shown = true;
      viewEl.hidden = false;
      document.body.classList.add("reviews-mode");
      ui.listDigest = null;
      ui.detailDigest = null;
      ensureShell();
      applyLayout();
      render();
    },
    hide() {
      ui.shown = false;
      // An inline edit is kept for when Reviews is shown again, and holds a quit meanwhile
      // (`hasDraft`): leaving the view must not drop it without a word.
      viewEl.hidden = true;
      document.body.classList.remove("reviews-mode");
    },
    isShown: () => ui.shown,
    hasDraft() {
      return draftHolder() !== null;
    },
    // Shows what holds the draft `hasDraft` found, so its editor is on screen.
    revealDraft() {
      const holder = draftHolder();
      if (!holder) return;
      // A diff comment's box is drawn only in its diff, which "Hide PR Diff" may have closed.
      if (holder.diffOf !== undefined) {
        diffViewOf(prDiffStateFor(holder.diffOf), holder.id).open = true;
      }
      selectItem(holder.kind, holder.id);
    },
    render,
    badgeState,
    selectNote(id) {
      ui.selected = { kind: "note", id };
      ui.listDigest = null;
      ui.detailDigest = null;
      if (ui.shown) render();
    },
    selectReviewRun(id) {
      ui.selected = { kind: "agent", id };
      ui.listDigest = null;
      ui.detailDigest = null;
      if (ui.shown) render();
    },
    selectPr(id) {
      ui.selected = { kind: "pr", id };
      ui.listDigest = null;
      ui.detailDigest = null;
      if (ui.shown) render();
    },
  };
}
