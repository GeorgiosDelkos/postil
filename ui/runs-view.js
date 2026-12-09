// The dedicated Runs main view: a full-canvas 2-pane session overview and handling surface
// for active & historical runs, lane pipelines, permissions, questions, plan gates, worktree
// threads, and follow-ups.
//
// Builds its 2-pane shell, search input, and follow-up box once so streaming updates never
// drop focus, caret position, draft text, or scroll offsets.

import {
  fillMarkdown,
  keepPick,
  reviewButton,
  reviewPicker,
  summaryBox,
  tabBar,
} from "./dialog-parts.js";
import {
  actOnSecondClick,
  agentLogoIcon,
  el,
  keepFocus,
  postilCheckbox,
  statusIcon,
  uiIcon,
  webUrl,
} from "./dom.js";
import { laneLabel } from "./hub.js";
import { shortPlace } from "./note-place.js";
import { BIG_STEP, STEP } from "./panes.js";
import { keptQuestion } from "./question-form.js";
import { reviewCandidates } from "./settings.js";
import {
  RUNS_PANE_DEFAULTS,
  checkState,
  checkTone,
  collectAttentionItems,
  collectRunThreads,
  collectSessionSummary,
  dragRunsPane,
  filterRunsAndPipelines,
  fitRunsPanes,
  isPipelineActive,
  pullWorkText,
  resetRunsPane,
  stepRunsPane,
} from "./runs-overview.js";
import {
  elapsed,
  evidence,
  foldRun,
  iconKind,
  isLive,
  keyFor,
  openPermission,
  permissionKeys,
  statusLine,
  statusWord,
  toolRow,
  worstEvidence,
} from "./run.js";
import {
  noteStatus,
  planProgress,
  replyShown,
  reportOf,
  pipelineSummary,
  reviewKey,
  reviewOf,
  runSummary,
  threadKey,
  threadOf,
} from "./status.js";

const RUNS_LAYOUT_KEY = "postil.runs.layout";

const CHECK_MARKS = { failed: "×", "not-seen": "?", stale: "~", unfinished: "…", passed: "✓" };
const CHECK_TITLES = {
  failed: "A check the agent claims failed in the log",
  "not-seen": "A check the agent claims is not in the log",
  stale: "A check passed, then a file was edited after it",
  unfinished: "A check the agent claims had not ended",
  passed: "Every check the agent claims passed in the log",
};
const CHECK_WORDS = {
  passed: "passed",
  failed: "failed",
  stale: "passed, an edit after it",
  unfinished: "unfinished",
  "not-seen": "not found in the log",
};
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
  { id: "completed", label: "Completed" },
];

function loadRunsLayout() {
  try {
    const raw = localStorage.getItem(RUNS_LAYOUT_KEY);
    if (!raw) return { ...RUNS_PANE_DEFAULTS };
    const parsed = JSON.parse(raw);
    const list = Number(parsed?.list);
    return { list: Number.isFinite(list) ? list : RUNS_PANE_DEFAULTS.list };
  } catch {
    return { ...RUNS_PANE_DEFAULTS };
  }
}

function saveRunsLayout(layout) {
  try {
    localStorage.setItem(RUNS_LAYOUT_KEY, JSON.stringify(layout));
  } catch {
    // Ignore storage quota / privacy mode errors.
  }
}

const checksCache = new WeakMap();
function checksOf(turn) {
  if (!turn?.entries) return null;
  if (checksCache.has(turn.entries)) return checksCache.get(turn.entries);
  const report = reportOf(turn)?.report;
  const result = report ? worstEvidence(evidence(report, foldRun(turn.entries).items)) : null;
  checksCache.set(turn.entries, result);
  return result;
}

function pipelineStatusLabel(status) {
  if (status === "awaitingGate") return "Plan Gate";
  if (status === "running") return "Working";
  if (status === "completed") return "Completed";
  if (status === "failed") return "Failed";
  return "Stopped";
}

function hasBeforeSnapshot(run) {
  return Boolean(
    run?.entries?.some((entry) => entry.kind === "snapshot" && entry.point === "before"),
  );
}

export function runsView({
  viewEl,
  runs,
  pipelineGate,
  noteOf,
  openNote,
  openFile,
  reviewers,
  reviewerChoices,
  showChanges,
  changeMapState,
  showChangeMap,
  openPrReview,
  openHub,
  openWorkspace,
  repoRoot,
  onError,
}) {
  const ui = {
    shown: false,
    filter: "all",
    query: "",
    // `{ kind: "pipeline" | "run", id: string } | null`
    selected: null,
    layout: loadRunsLayout(),
    dom: null,
    listDigest: null,
    detailDigest: null,
    // The tab a run's detail shows, kept while it shows the same thread, and the reviewers
    // picked for its next review (dialog-parts.js, `reviewButton`).
    detailTab: { root: null, key: "conversation" },
    reviewPick: { root: null, open: false, picked: new Set() },
    clock: null,
    // Kept question form and follow-up box so streaming never drops user input.
    asking: null,
    followBox: null,
    followDrafts: new Map(),
    followSending: new Set(),
    // When Stop starts to force-kill a cancelling run, keyed by run id.
    forceAtByRun: new Map(),
    // Plan Gate inline state keyed by pipeline id.
    gateState: new Map(),
    gateBusy: false,
    // PR CI checks & incoming PR comments panels keyed by thread id.
    prExtras: new Map(),
  };

  function ensureShell() {
    if (ui.dom) return;

    const shell = el("div", "runs-shell");

    // Left pane: session overview, filters, attention items, pipelines & threads list
    const listPane = el("section", "pane runs-list-pane");
    const listHeader = el("header", "pane-header");
    listHeader.setAttribute("data-drag", "");
    const listTitle = el("span", "hub-pane-title", "Runs");
    const listMeta = el("span", "meta");
    const refreshBtn = el("button", "icon-button");
    refreshBtn.type = "button";
    refreshBtn.title = "Refresh runs and pipelines";
    refreshBtn.setAttribute("aria-label", "Refresh runs and pipelines");
    refreshBtn.append(uiIcon("refresh"));
    refreshBtn.addEventListener("click", () => {
      void Promise.all([runs.sync(), pipelineGate.sync()]);
    });
    const listHeaderRight = el("div", "runs-header-right");
    listHeaderRight.append(listMeta, refreshBtn);
    listHeader.append(listTitle, listHeaderRight);

    const summaryBar = el("div", "runs-summary-strip");
    const filterBar = el("div", "runs-filter-bar");
    const filterTabs = el("div", "runs-filter-tabs");
    const filterButtons = new Map();
    for (const item of FILTERS) {
      const btn = el("button", "runs-filter-btn", item.label);
      btn.type = "button";
      btn.dataset.filter = item.id;
      btn.addEventListener("click", () => {
        ui.filter = item.id;
        syncFilterButtons();
        ui.listDigest = null;
        render();
      });
      filterButtons.set(item.id, btn);
      filterTabs.append(btn);
    }

    const searchInput = el("input", "field runs-search");
    searchInput.type = "search";
    searchInput.placeholder = "Filter runs, agents, notes, pipelines…";
    searchInput.setAttribute("aria-label", "Filter runs and pipelines");
    searchInput.addEventListener("input", () => {
      ui.query = searchInput.value;
      ui.listDigest = null;
      render();
    });
    filterBar.append(filterTabs, searchInput);

    const listBody = el("div", "runs-list-body");
    listPane.append(listHeader, summaryBar, filterBar, listBody);

    // Resizable divider
    const divider = el("div", "hub-divider");
    divider.setAttribute("role", "separator");
    divider.setAttribute("aria-orientation", "vertical");
    divider.setAttribute("aria-label", "Runs list width");
    divider.tabIndex = 0;
    divider.title = "Drag to resize · double-click to reset";
    divider.addEventListener("pointerdown", (event) => {
      if (event.button !== 0) return;
      event.preventDefault();
      divider.classList.add("active");
      document.body.classList.add("resizing");
      const rect = shell.getBoundingClientRect();
      let dragRaf = 0;
      let latestX = event.clientX;
      const onMove = (moveEvent) => {
        latestX = moveEvent.clientX;
        if (dragRaf) return;
        dragRaf = requestAnimationFrame(() => {
          dragRaf = 0;
          ui.layout = dragRunsPane(ui.layout, latestX - rect.left, rect.width);
          applyLayout(rect.width);
        });
      };
      const onUp = () => {
        if (dragRaf) {
          cancelAnimationFrame(dragRaf);
          dragRaf = 0;
          ui.layout = dragRunsPane(ui.layout, latestX - rect.left, rect.width);
          applyLayout(rect.width);
        }
        divider.classList.remove("active");
        document.body.classList.remove("resizing");
        saveRunsLayout(ui.layout);
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", onUp);
        window.removeEventListener("pointercancel", onUp);
        window.removeEventListener("blur", onUp);
      };
      window.addEventListener("pointermove", onMove);
      // A drag also ends when the system takes the pointer or the window loses focus
      // (Cmd-Tab mid-drag), where no pointerup comes: otherwise the listeners and the
      // "resizing" state would stay, and the divider follow the mouse.
      window.addEventListener("pointerup", onUp);
      window.addEventListener("pointercancel", onUp);
      window.addEventListener("blur", onUp);
    });
    divider.addEventListener("dblclick", () => {
      ui.layout = resetRunsPane();
      applyLayout();
      saveRunsLayout(ui.layout);
    });
    divider.addEventListener("keydown", (event) => {
      if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
      event.preventDefault();
      const step = event.shiftKey ? BIG_STEP : STEP;
      const delta = event.key === "ArrowRight" ? step : -step;
      const rect = shell.getBoundingClientRect();
      ui.layout = stepRunsPane(ui.layout, delta, rect.width);
      applyLayout();
      saveRunsLayout(ui.layout);
    });

    // Right pane: full session / run / pipeline detail
    const detailPane = el("section", "pane runs-detail-pane");
    const detailHeader = el("header", "pane-header runs-detail-header");
    detailHeader.setAttribute("data-drag", "");
    const detailBody = el("div", "runs-detail-body");
    const detailFooter = el("footer", "runs-detail-footer");
    detailFooter.hidden = true;
    // The box for a follow-up under the header, above what it follows (owner, 2026-12-09).
    detailPane.append(detailHeader, detailFooter, detailBody);

    shell.append(listPane, divider, detailPane);
    viewEl.replaceChildren(shell);

    ui.dom = {
      shell,
      listMeta,
      summaryBar,
      filterButtons,
      searchInput,
      listBody,
      detailHeader,
      detailBody,
      detailFooter,
    };
    syncFilterButtons();
    applyLayout();
  }

  function syncFilterButtons() {
    if (!ui.dom) return;
    for (const [id, btn] of ui.dom.filterButtons) {
      btn.classList.toggle("active", ui.filter === id);
      btn.setAttribute("aria-pressed", String(ui.filter === id));
    }
  }

  function applyLayout(knownWidth) {
    if (!ui.dom) return;
    const width =
      knownWidth || ui.dom.shell.getBoundingClientRect().width || window.innerWidth - 48;
    const fitted = fitRunsPanes(ui.layout, width);
    ui.dom.shell.style.setProperty("--runs-list-width", `${fitted.list}px`);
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
    const pipelines = pipelineGate.pipelines();
    const liveRuns = runs.liveRuns();
    const knownViews = runs.knownViews();
    const threads = collectRunThreads({
      ids: runs.ids(),
      run: runs.run(),
      byId: runs.byId,
      knownViews,
      liveRuns,
      liveThread: runs.liveThread,
      failure: runs.failure,
    });
    const attention = collectAttentionItems({ liveRuns, pipelines });
    const summary = collectSessionSummary({ liveRuns, pipelines, threads });
    return { pipelines, liveRuns, knownViews, threads, attention, summary };
  }

  function resolveSelection(filteredPipelines, filteredThreads, allPipelines, allThreads) {
    if (ui.selected?.kind === "pipeline") {
      if (allPipelines.some((p) => p.id === ui.selected.id)) return ui.selected;
    } else if (ui.selected?.kind === "run") {
      if (allThreads.some((t) => t.id === ui.selected.id) || runs.byId(ui.selected.id)) {
        return ui.selected;
      }
    }
    const activePipe = filteredPipelines.find(isPipelineActive);
    if (activePipe) return { kind: "pipeline", id: activePipe.id };
    const liveThread = filteredThreads.find((t) => t.live);
    if (liveThread) return { kind: "run", id: liveThread.id };
    if (filteredPipelines.length > 0) return { kind: "pipeline", id: filteredPipelines[0].id };
    if (filteredThreads.length > 0) return { kind: "run", id: filteredThreads[0].id };
    return null;
  }

  function render() {
    if (!ui.shown) return;
    ensureShell();
    const { pipelines, liveRuns, knownViews, threads, attention, summary } = gatherData();
    forgetGoneExtras(pipelines, threads);
    const filtered = filterRunsAndPipelines({
      pipelines,
      threads,
      filter: ui.filter,
      query: ui.query,
    });
    ui.selected = resolveSelection(filtered.pipelines, filtered.threads, pipelines, threads);

    // A card drawn again keeps the focus it had (Enter on it redraws the list).
    keepFocus(viewEl, () => renderListPane(summary, attention, filtered));
    keepFocus(viewEl, () => renderDetailPane(pipelines, threads, liveRuns, knownViews));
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

  function renderListPane(summary, attention, filtered) {
    const { listMeta, summaryBar, listBody } = ui.dom;
    listMeta.textContent =
      summary.liveCount > 0
        ? `${summary.liveCount} live · ${summary.threadCount + summary.pipelineCount} total`
        : `${summary.threadCount + summary.pipelineCount} total`;

    const listDigest = JSON.stringify([
      ui.filter,
      ui.query,
      ui.selected,
      summary,
      attention.map((a) => [a.key, a.kind, a.title ?? a.permission?.title ?? a.question?.message]),
      filtered.pipelines.map((p) => [
        p.id,
        p.status,
        p.lane,
        p.number,
        p.title,
        (p.stages ?? []).map((s) => `${s.index}:${s.status}`),
      ]),
      filtered.threads.map((t) => [
        t.id,
        t.latest?.id,
        t.latest?.status,
        t.latest ? statusWord(t.latest) : t.problem,
        t.live,
        t.needsAttention,
        t.followUpCount,
        checksOf(t.latest),
        (t.root?.notes ?? []).map((id) => {
          const n = noteOf(id);
          return n ? `${id}:${n.state}:${shortPlace(n)}` : `${id}:deleted`;
        }),
      ]),
    ]);
    if (listDigest === ui.listDigest) return;
    ui.listDigest = listDigest;

    // Session overview stat strip
    const stats = [
      {
        id: "live",
        label: "Live",
        value: `${summary.liveCount}/${summary.maxLive}`,
        tone: summary.liveCount > 0 ? "busy" : "idle",
      },
      {
        id: "attention",
        label: "Needs you",
        value: String(summary.attentionCount),
        tone: summary.attentionCount > 0 ? "attention" : "idle",
      },
      {
        id: "pipelines",
        label: "Pipelines",
        value: String(summary.pipelineCount),
        tone: summary.activePipelineCount > 0 ? "accent" : "idle",
      },
      {
        id: "all",
        label: "Threads",
        value: String(summary.threadCount),
        tone: "idle",
      },
    ];
    summaryBar.replaceChildren(
      ...stats.map((stat) => {
        const btn = el("button", `runs-stat tone-${stat.tone}`);
        btn.type = "button";
        btn.classList.toggle("active", ui.filter === stat.id);
        btn.append(
          el("span", "runs-stat-value", stat.value),
          el("span", "runs-stat-label", stat.label),
        );
        btn.addEventListener("click", () => {
          ui.filter = stat.id;
          syncFilterButtons();
          ui.listDigest = null;
          render();
        });
        return btn;
      }),
    );

    const children = [];

    // Pinned Needs Attention items
    if (attention.length > 0 && ui.filter !== "completed") {
      children.push(
        el("div", "runs-section-head tone-attention", `Needs you · ${attention.length}`),
      );
      for (const item of attention) {
        children.push(renderAttentionCard(item));
      }
    }

    // Pipelines section
    const pipelineRunIds = new Set();
    for (const p of pipelineGate.pipelines()) {
      pipelineRunIds.add(p.id);
      for (const st of p.stages ?? []) {
        if (st.runId) pipelineRunIds.add(st.runId);
      }
      for (const hid of p.historyRunIds ?? []) {
        pipelineRunIds.add(hid);
      }
    }
    if (filtered.pipelines.length > 0) {
      children.push(el("div", "runs-section-head", `Pipelines · ${filtered.pipelines.length}`));
      for (const pipeline of filtered.pipelines) {
        children.push(renderPipelineCard(pipeline));
      }
    }

    // Run threads section (exclude threads already represented in Pipelines)
    const standaloneThreads = filtered.threads.filter((t) => !pipelineRunIds.has(t.id));
    if (standaloneThreads.length > 0) {
      children.push(el("div", "runs-section-head", `Run Threads · ${standaloneThreads.length}`));
      for (const thread of standaloneThreads) {
        children.push(renderThreadCard(thread));
      }
    }

    if (children.length === 0) {
      const empty = el("div", "runs-empty-list");
      const msg =
        ui.query.trim() || ui.filter !== "all"
          ? "No runs or pipelines match this filter."
          : "No runs in this repository yet. Send margin notes from Code or launch a lane from Hub.";
      empty.append(el("p", "empty", msg));
      if (!ui.query.trim() && ui.filter === "all") {
        const actions = el("div", "runs-empty-actions");
        const toCode = el("button", "button", "Go to Files");
        toCode.type = "button";
        toCode.addEventListener("click", openWorkspace);
        const toHub = el("button", "button primary", "Open Hub");
        toHub.type = "button";
        toHub.addEventListener("click", openHub);
        actions.append(toCode, toHub);
        empty.append(actions);
      }
      children.push(empty);
    }

    listBody.replaceChildren(...children);
  }

  // `where` tells the card on the list from the one in the detail, for the focus keys.
  function renderAttentionCard(item, where = "list") {
    if (item.kind === "permission") {
      const card = el("div", "permission open runs-attention-card");
      card.append(
        el("div", "permission-label", `Permission · ${item.run.id} · ${item.run.agent}`),
        el("div", "permission-title", item.permission.title),
      );
      const keys = permissionKeys(item.permission.options);
      const buttons = el("div", "permission-actions");
      for (const option of item.permission.options) {
        const primary = option.kind === "allow_once";
        const btn = el("button", primary ? "button primary" : "button");
        btn.type = "button";
        btn.dataset.focusKey = `perm:${where}:${item.run.id}:${item.permission.request}:${option.id}`;
        btn.append(option.name);
        const key = keyFor(keys, option.id);
        if (key) btn.append(el("kbd", "", key));
        btn.addEventListener("click", (event) => {
          event.stopPropagation();
          void runs.answer(item.run.id, item.permission.request, option.id);
        });
        buttons.append(btn);
      }
      card.append(buttons);
      card.addEventListener("click", () =>
        selectItem("run", runs.liveThread(item.run.id) ?? item.run.id),
      );
      return card;
    }

    if (item.kind === "gate") {
      const btn = el("button", "run-card needs runs-attention-btn");
      btn.type = "button";
      btn.append(
        statusIcon("needs"),
        el("span", "hub-lane-chip lane-hard", "Plan Gate"),
        el("span", "run-card-text", item.title),
        el("span", "run-chevron", "›"),
      );
      btn.addEventListener("click", () => selectItem("pipeline", item.pipelineId));
      return btn;
    }

    const btn = el("button", "run-card needs runs-attention-btn");
    btn.type = "button";
    btn.append(statusIcon("needs"));
    const logo = agentLogoIcon(item.run.agent);
    if (logo) btn.append(logo);
    btn.append(
      el("span", "run-card-text", `${item.run.agent} asks: ${item.question.message}`),
      el("span", "run-id", item.run.id),
      el("span", "run-chevron", "›"),
    );
    btn.addEventListener("click", () =>
      selectItem("run", runs.liveThread(item.run.id) ?? item.run.id),
    );
    return btn;
  }

  function renderPipelineCard(pipeline) {
    const selected = ui.selected?.kind === "pipeline" && ui.selected.id === pipeline.id;
    const card = el("button", `runs-card runs-pipeline-card${selected ? " selected" : ""}`);
    card.type = "button";
    card.dataset.focusKey = `card:pipeline:${pipeline.id}`;
    if (pipeline.status === "running") card.classList.add("is-live");
    if (pipeline.status === "awaitingGate") card.classList.add("is-gate");

    const top = el("div", "runs-card-top");
    const kindWord =
      pipeline.kind === "pullRequest" ? `PR #${pipeline.number}` : `Issue #${pipeline.number}`;
    // Laid out as a thread card's top: what it is on the left, its status on the right.
    const idWrap = el("span", "runs-card-id-group");
    idWrap.append(
      el("span", `hub-lane-chip lane-${pipeline.lane}`, `${laneLabel(pipeline.lane)}`),
      el("span", "runs-card-kind", kindWord),
    );
    const right = el("span", "runs-card-right");
    right.append(
      el("span", `pipeline-status status-${pipeline.status}`, pipelineStatusLabel(pipeline.status)),
    );
    top.append(idWrap, right);

    // One line, so every pipeline card is the same height; the whole title is its tooltip.
    const title = el("div", "runs-card-title", pipeline.title);
    title.title = pipeline.title;

    const stages = el("div", "runs-mini-stages");
    for (const stage of pipeline.stages ?? []) {
      const dot = el("span", `runs-mini-stage stage-${stage.status}`);
      dot.title = `${stage.index + 1}. ${stage.label} (${stage.agent}${stage.model ? ` · ${stage.model}` : ""})`;
      dot.append(
        statusIcon(STAGE_TO_STATUS_ICON[stage.status] ?? "pending"),
        el("span", "runs-mini-stage-label", stage.label),
      );
      stages.append(dot);
    }

    card.append(top, title, stages);
    card.addEventListener("click", () => selectItem("pipeline", pipeline.id));
    return card;
  }

  function renderThreadCard(entry) {
    const selected = ui.selected?.kind === "run" && ui.selected.id === entry.id;
    const card = el("button", `runs-card runs-thread-card${selected ? " selected" : ""}`);
    card.type = "button";
    card.dataset.focusKey = `card:run:${entry.id}`;
    if (entry.live) card.classList.add("is-live");
    if (entry.needsAttention) card.classList.add("is-gate");

    if (!entry.root) {
      card.disabled = true;
      card.append(
        el("div", "runs-card-top", ""),
        el("div", "runs-card-title", `${entry.id} — ${entry.problem ?? "Loading…"}`),
      );
      return card;
    }

    const { root, latest } = entry;
    const top = el("div", "runs-card-top");
    const idWrap = el("span", "runs-card-id-group");
    idWrap.append(statusIcon(iconKind(latest)), el("span", "run-id", root.id));
    if (entry.followUpCount > 0) {
      idWrap.append(el("span", "runs-followup-badge", `+${entry.followUpCount}`));
    }
    const logo = agentLogoIcon(root.agent);
    if (logo) idWrap.append(logo);
    idWrap.append(el("span", "runs-card-agent", root.agent));

    const right = el("span", "runs-card-right");
    const checks = checksOf(latest);
    if (checks) {
      const mark = el("span", `run-evidence tool-state ${checks}`, CHECK_MARKS[checks]);
      mark.title = CHECK_TITLES[checks];
      right.append(mark);
    }
    right.append(
      el("span", `run-entry-status tone-${statusLine(latest).tone}`, statusWord(latest)),
    );
    top.append(idWrap, right);

    const noteSummary = root.notes?.length
      ? root.notes
          .map((id) => {
            const note = noteOf(id);
            return note ? `${id} (${shortPlace(note)})` : id;
          })
          .join(" · ")
      : "Standalone session";
    const sub = el("div", "runs-card-sub", noteSummary);

    card.append(top, sub);
    card.addEventListener("click", () => selectItem("run", entry.id));
    return card;
  }

  function selectItem(kind, id) {
    // Chosen by the engineer: a run the cache let go is read again (run-store.js, `want`).
    if (kind === "run") runs.want(id);
    ui.selected = { kind, id };
    ui.listDigest = null;
    ui.detailDigest = null;
    render();
  }

  // ---- Right Pane: Detail & Handling ---------------------------------------------------------

  function renderDetailPane(pipelines, threads, liveRuns, knownViews) {
    const { detailHeader, detailBody, detailFooter } = ui.dom;

    if (!ui.selected) {
      const emptySig = "empty";
      if (ui.detailDigest === emptySig) return;
      ui.detailDigest = emptySig;
      detailHeader.replaceChildren(el("span", "hub-pane-title", "Session Overview"));
      detailFooter.hidden = true;
      ui.followBox = null;
      detailFooter.replaceChildren();
      detailBody.replaceChildren(
        el(
          "div",
          "runs-detail-empty",
          "Select a pipeline or run thread on the left to inspect its progress, diffs, and actions.",
        ),
      );
      return;
    }

    if (ui.selected.kind === "pipeline") {
      const pipeline = pipelines.find((p) => p.id === ui.selected.id);
      if (!pipeline) return;
      renderPipelineDetail(pipeline, knownViews);
      return;
    }

    const view = runs.byId(ui.selected.id);
    if (!view) {
      // A read that failed says why, rather than loading for good.
      const failure = runs.failure(ui.selected.id);
      const loadSig = `loading:${ui.selected.id}:${failure ?? ""}`;
      if (ui.detailDigest === loadSig) return;
      ui.detailDigest = loadSig;
      detailHeader.replaceChildren(el("span", "hub-pane-title", ui.selected.id));
      detailFooter.hidden = true;
      detailBody.replaceChildren(
        el("div", "empty", failure ? `Could not read the run: ${failure}` : "Loading run…"),
      );
      return;
    }
    renderRunDetail(view, liveRuns, knownViews);
  }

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
    const extras = ui.prExtras.get(pipeline.id);
    const extrasSig = extras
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
      extrasSig,
      ui.followSending.has(pipeline.id),
    ]);
    if (sig === ui.detailDigest) return;
    ui.detailDigest = sig;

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
          await Promise.all([runs.sync(), pipelineGate.sync()]);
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
      const lastStageWithRun = [...(pipeline.stages ?? [])]
        .reverse()
        .find((s) => s.runId && !s.readOnly);
      const toId = lastStageWithRun?.runId ?? pipeline.implementRunId;
      const diffBtn = el("button", "button", "Walkthrough");
      diffBtn.type = "button";
      diffBtn.addEventListener("click", () => showChanges(pipeline.implementRunId, toId));
      actions.append(diffBtn);
    }
    if (pipeline.kind === "pullRequest" && !pipeline.writablePr) {
      const prBtn = el("button", "button primary", "PR Review & Submit");
      prBtn.type = "button";
      prBtn.addEventListener("click", () => openPrReview(pipeline));
      actions.append(prBtn);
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
      detailFooter.hidden = true;
      ui.followBox = null;
      detailFooter.replaceChildren();
      // The thread was applied or discarded: a follow-up typed on it can no longer go, and
      // must not hold a quit for a box that is gone. Its record being read again (after any
      // run's change) says nothing yet: the draft waits for it.
      if (record) ui.followDrafts.delete(root.id);
    }

    // How the pipeline stands, first: a segment per stage, and the stage under way or the one
    // that failed, with why.
    const summary = summaryBox(pipelineSummary(pipeline));
    const failed = pipeline.stages?.find((stage) => stage.status === "failed");
    if (failed?.error) summary.append(el("div", "hub-roster-error", failed.error));
    const sections = [summary];

    // Worktree / PR shipping bar for writable pipelines (Issue pipelines and writable PR pipelines)
    if (record && record.mode !== "read") {
      sections.push(renderThreadBar(root, latest, record, busy));
    }

    // Stages breakdown
    const stagesSec = el("section", "runs-detail-section");
    stagesSec.append(el("div", "hub-subhead", `Pipeline Stages (${pipeline.stages?.length ?? 0})`));
    const stageGrid = el("div", "runs-stage-grid");
    for (const stage of pipeline.stages ?? []) {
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
      if (stage.runId) who.append(el("span", "run-id", stage.runId));
      row.append(top, who);
      // A failed stage's error is under the summary above; any other stage's is here.
      if (stage.error && stage !== failed) {
        row.append(el("div", "hub-roster-error", stage.error));
      }
      if (stage.runId) {
        row.addEventListener("click", () => runs.openRun(stage.runId));
      }
      stageGrid.append(row);
    }
    stagesSec.append(stageGrid);
    sections.push(stagesSec);

    // Inline Plan Gate when awaiting approval
    if (pipeline.status === "awaitingGate") {
      sections.push(renderInlinePlanGate(pipeline));
    }

    // Findings summary when present
    if (pipeline.findings?.length) {
      const findSec = el("section", "runs-detail-section");
      findSec.append(el("div", "hub-subhead", `Findings (${pipeline.findings.length})`));
      const list = el("div", "runs-findings-list");
      for (const f of pipeline.findings) {
        const card = el("div", "runs-finding-card");
        const head = el("div", "runs-finding-head");
        const where = f.path ? `${f.path}${f.line ? `:${f.line}` : ""}` : "General";
        head.append(el("span", "run-id", f.id), el("span", "runs-finding-where", where));
        if (f.path) {
          const openBtn = el("button", "button", "Open file");
          openBtn.type = "button";
          openBtn.addEventListener("click", () => openFile(f.path, f.line ?? null));
          head.append(openBtn);
        }
        card.append(head, el("div", "runs-finding-text", f.text));
        if (f.fix) card.append(el("div", "hub-insp-hint", `Suggested fix: ${f.fix}`));
        list.append(card);
      }
      findSec.append(list);
      sections.push(findSec);
    }

    // Follow-up turns (manual follow-ups, CI fixes, PR comment fixes) sent after pipeline stages
    for (let i = 0; i < followUpTurns.length; i++) {
      sections.push(renderTurnSection(followUpTurns[i], i + 1));
    }

    detailBody.replaceChildren(...sections);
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
    planBox.append(el("div", "hub-subhead", "Architect Plan"));
    if (pipeline.plan) {
      planBox.append(el("p", "plan-summary", pipeline.plan.summary));
      if (pipeline.plan.approach) planBox.append(el("p", "hub-insp-text", pipeline.plan.approach));
      if (pipeline.plan.steps?.length) {
        const ol = el("ol", "plan-steps");
        for (const step of pipeline.plan.steps) {
          const li = el("li");
          if (step.path) li.append(el("code", "plan-path", step.path), " — ");
          li.append(step.change);
          ol.append(li);
        }
        planBox.append(ol);
      }
    } else {
      const planBody = el("div", "hub-insp-desc hub-prose");
      fillMarkdown(planBody, pipeline.planReply || "No structured plan captured.");
      planBox.append(planBody);
    }

    const judgeBox = el("section", "plan-box");
    judgeBox.append(el("div", "hub-subhead", "Plan Judge & Proposals"));
    if (pipeline.planJudge) {
      judgeBox.append(
        el("div", "plan-verdict", `Verdict: ${pipeline.planJudge.verdict.toUpperCase()}`),
      );
      if (pipeline.planJudge.critique) {
        judgeBox.append(el("p", "hub-insp-text", pipeline.planJudge.critique));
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
            el("div", "hub-insp-hint", prop.detail),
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
            // The gate is gone, and what was typed at it with it: no longer a draft.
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
      // Clear the box only once the Planner has the feedback: a failed request keeps it, so
      // the user can retry without retyping.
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
        // The Implementer has the instructions: no longer a draft that holds a quit.
        if (sent) ui.gateState.delete(pipeline.id);
      });
    });

    actions.append(discardBtn, reviseBtn, approveBtn);
    wrap.append(header, grid, inputs, actions);
    return wrap;
  }

  function renderRunDetail(view, liveRuns, knownViews) {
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
    const extras = ui.prExtras.get(root.id);
    const extrasSig = extras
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
    const sig = JSON.stringify([
      "run",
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
      extrasSig,
      reviewers(),
      reviewerChoices(),
      ui.detailTab.root === root.id ? ui.detailTab.key : null,
      ui.reviewPick.root === root.id ? [ui.reviewPick.open, [...ui.reviewPick.picked]] : null,
    ]);
    if (sig === ui.detailDigest) return;
    ui.detailDigest = sig;

    // Header
    const titleGroup = el("div", "runs-detail-title-group");
    titleGroup.append(statusIcon(iconKind(activeRun)), el("span", "run-id", root.id));
    const logo = agentLogoIcon(root.agent);
    if (logo) titleGroup.append(logo);
    titleGroup.append(
      el("span", "hub-pane-title", root.agent),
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
      stopBtn.dataset.focusKey = `stop:${root.id}`;
      stopBtn.dataset.runId = activeRun.id;
      stopBtn.disabled = stopping && !canForce;
      stopBtn.addEventListener("click", () => void runs.stopRun(activeRun.id));
      actions.append(stopBtn);
    } else {
      ui.forceAtByRun.delete(activeRun.id);
    }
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
    const dialogBtn = el("button", "button", "Full dialog");
    dialogBtn.type = "button";
    dialogBtn.dataset.focusKey = `dialog:${root.id}`;
    dialogBtn.addEventListener("click", () => runs.openRun(root.id));
    actions.append(dialogBtn);

    detailHeader.replaceChildren(titleGroup, actions);

    // Body sections
    const sections = [];

    // Open permission or question on the live run
    if (live) {
      const items = foldRun(live.entries).items;
      const perm = openPermission(items);
      if (perm) {
        sections.push(
          renderAttentionCard({ kind: "permission", run: live, permission: perm }, "detail"),
        );
      }
      ui.asking = keptQuestion(ui.asking, live, runs.answerQuestion);
      if (ui.asking) {
        sections.push(ui.asking.form);
      }
    } else {
      ui.asking = null;
    }

    // As in the run's dialog (ui/run-dialog.js, `runDetail`): how the thread stands, then what
    // can be done with its work, then tabs for each turn's outcome, its review, its steps, its
    // checks and what it was given. The box for a follow-up is under the header, above them.
    // The thread's own latest turn is summed up: a reviewer's run under way is live for this
    // thread too, but its steps and checks are not the thread's.
    const summary = summaryBox(runSummary(latest, review));
    if (latest.problem) summary.append(el("div", "hub-roster-error", latest.problem));
    sections.push(summary);

    // The thread's worktree and pull request, and Review at the start of its actions.
    const bar = record ? renderThreadBar(root, latest, record, Boolean(busy)) : null;
    // As the run's dialog: a thread that only reads, or an analysis, has nothing to review.
    if (!root.review && !root.readOnly && !root.analysis && record?.mode !== "read") {
      const choices = reviewerChoices();
      const candidates = reviewCandidates(choices.reviewers, choices.enabled);
      keepPick(ui.reviewPick, root.id, candidates, choices);
      const redraw = () => {
        ui.detailDigest = null;
        render();
      };
      const options = { candidates, pick: ui.reviewPick, redraw };
      const button = reviewButton({
        ...options,
        reviewed: Boolean(review),
        busy: Boolean(busy),
        // Drawn again once it is asked, failed or not: the button disabled itself on click.
        // A review is of the run the thread started from: a follow-up is refused.
        start: (slots) => void runs.startReview(root.id, slots).finally(redraw),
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

    const tabs = runTabs(root, thread, review, latest);
    if (ui.detailTab.root !== root.id) ui.detailTab = { root: root.id, key: "conversation" };
    if (!tabs.some((each) => each.key === ui.detailTab.key)) ui.detailTab.key = "conversation";
    const panel = el("div", "detail-tab-panel");
    panel.setAttribute("role", "tabpanel");
    panel.append(...tabs.find((each) => each.key === ui.detailTab.key).draw());
    sections.push(
      tabBar(tabs, ui.detailTab.key, (key) => {
        ui.detailTab.key = key;
        ui.detailDigest = null;
        render();
      }),
      panel,
    );

    detailBody.replaceChildren(...sections);

    // Follow-up composer in footer (for non-review threads)
    if (!root.review && !root.analysis && !root.remember) {
      detailFooter.hidden = false;
      renderFollowUpFooter(root, latest, busy);
    } else {
      detailFooter.hidden = true;
      ui.followBox = null;
      detailFooter.replaceChildren();
    }
  }

  /**
   * What holds a draft the engineer can still see and send: a follow-up typed on a thread
   * that is still listed, or text at a Plan Gate still waiting. `null` when nothing does. A
   * gate passed, or a thread gone, holds none: a quit is not refused for a box that is no
   * longer drawn.
   */
  function draftHolder() {
    const pipelines = pipelineGate.pipelines();
    for (const [id, gate] of ui.gateState) {
      const waiting = pipelines.some((p) => p.id === id && p.status === "awaitingGate");
      if (waiting && (gate.extra?.trim() || gate.feedback?.trim())) {
        return { kind: "pipeline", id };
      }
    }
    for (const [id, draft] of ui.followDrafts) {
      if (!draft.trim()) continue;
      const pipeline = pipelines.find((p) => p.id === id);
      if (pipeline) return { kind: "pipeline", id };
      // Listed by the server, not only cached: a run the cache let go still holds its draft.
      if (runs.ids().includes(id) || runs.byId(id)) return { kind: "run", id };
    }
    return null;
  }

  /**
   * Lets go of the checks and comments loaded for pipelines and threads no longer listed: a
   * page open all day must not keep them all. One still loading or acting is kept.
   */
  function forgetGoneExtras(pipelines, threads) {
    const live = new Set([...pipelines.map((p) => p.id), ...threads.map((t) => t.id)]);
    for (const [id, st] of ui.prExtras) {
      const busy = st.checksLoading || st.commentsLoading || st.actionBusy;
      if (!live.has(id) && !busy && !runs.byId(id)) ui.prExtras.delete(id);
    }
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
      ui.detailDigest = null;
      render();
      return;
    }
    st.checksOpen = true;
    st.checksLoading = true;
    st.checksError = null;
    // Only the latest load's answer counts: one asked before a hide and show may end later.
    const seq = (st.checksSeq = (st.checksSeq ?? 0) + 1);
    ui.detailDigest = null;
    render();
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
    ui.detailDigest = null;
    render();
  }

  async function toggleThreadComments(threadId, prNumber) {
    const st = prExtrasFor(threadId);
    if (st.commentsOpen) {
      st.commentsOpen = false;
      ui.detailDigest = null;
      render();
      return;
    }
    st.commentsOpen = true;
    st.commentsLoading = true;
    st.commentsError = null;
    // As for the checks: a late answer to an earlier load must not replace the comments, nor
    // the selection the engineer made of them.
    const seq = (st.commentsSeq = (st.commentsSeq ?? 0) + 1);
    ui.detailDigest = null;
    render();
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
    ui.detailDigest = null;
    render();
  }

  // Runs `act` for thread `threadId` with its actions disabled meanwhile, so a second click
  // sends nothing; one while they are is dropped.
  async function busyWhile(threadId, act) {
    const st = prExtrasFor(threadId);
    if (st.actionBusy) return;
    st.actionBusy = true;
    ui.detailDigest = null;
    render();
    try {
      await act();
    } catch (error) {
      onError(String(error?.message ?? error));
    } finally {
      st.actionBusy = false;
      ui.detailDigest = null;
      render();
    }
  }

  // `sent`, when given, runs once the action is accepted, before the thread is read again.
  function runThreadPrAction(threadId, route, payload, sent) {
    return busyWhile(threadId, async () => {
      await runs.post(route, payload);
      sent?.();
      // The thread's record says what the action changed (its pull request merged, pushed,
      // or a 3-way Apply ending it): read again, as an Apply or Open PR has it.
      runs.refreshThread(threadId);
      await runs.sync();
    });
  }

  function renderThreadBar(root, latest, record, busy) {
    const wrap = el("section", "runs-detail-section");
    const bar = el("div", "runs-thread-bar");
    const info = el("div", "runs-thread-info");
    info.append(uiIcon("branch", "hub-meta-icon"));
    const branchText = record.branch || "Thread worktree";
    info.append(el("code", "runs-branch-name", branchText));
    if (record.state) {
      info.append(el("span", "meta", record.state));
    }
    const pr = record.pullRequest;
    const prNumber = pr?.url?.match(/\/pull\/(\d+)/)?.[1] ?? null;
    const prBusy = Boolean(record.pullRequestWork && record.pullRequestWork.kind !== "failed");
    const extras = prExtrasFor(root.id);
    const actionsDisabled = busy || prBusy || extras.actionBusy;

    if (pr?.url) {
      const draftTag = pr.isDraft ? " · draft" : "";
      const link = el(
        "a",
        "md-link",
        `${prNumber ? `PR #${prNumber}` : "PR"} (${pr.state}${draftTag}) ↗`,
      );
      link.href = webUrl(pr.url);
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

    // Expandable CI Checks drawer + Fix Failing CI button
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
          const upper = checkState(chk);
          const tone = checkTone(chk);
          if (tone === "failed") hasFailing = true;
          const row = el("div", "hub-mem-hit");
          row.append(
            el("span", `run-entry-status tone-${tone}`, upper.toLowerCase()),
            el("span", "", chk.workflowName ? `${chk.workflowName} / ${chk.name}` : chk.name),
          );
          if (webUrl(chk.detailsUrl)) {
            const link = el("a", "md-link", "Log ↗");
            link.href = webUrl(chk.detailsUrl);
            link.rel = "noopener noreferrer";
            link.style.marginLeft = "auto";
            row.append(link);
          }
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

    // Expandable PR Comments drawer + Address Selected Comments button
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
        // Enabled once a comment is ticked; the ticks are cleared once the comments are sent,
        // so a second click does not send them again as a follow-up of the turn they started.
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
            el("div", "hub-insp-hint", c.body),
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

  // The tabs of a run's detail, as the run's dialog has (ui/run-dialog.js, `detailTabs`), each
  // `{ key, label, count, draw() }`; one with nothing in it is left out, but Conversation.
  function runTabs(root, thread, review, latest) {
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
    if (review && !root.review) {
      tabs.push({
        key: "review",
        label: "Review",
        count: review.findings?.length ?? 0,
        draw: () => [reviewList(root, review)],
      });
    }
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
    const checks = thread.map((turn) => checksList(turn, thread.length > 1)).filter(Boolean);
    if (checks.length) tabs.push({ key: "checks", label: "Checks", draw: () => checks });
    const context = [notesList(root, latest), planList(latest)].filter(Boolean);
    if (context.length) {
      tabs.push({
        key: "context",
        label: "Context",
        count: root.notes?.length ?? 0,
        draw: () => context,
      });
    }
    return tabs;
  }

  // The thread's review: its findings, each opening its detail.
  function reviewList(root, review) {
    const sec = el("section", "runs-detail-section");
    sec.append(
      el(
        "div",
        "hub-subhead",
        `Reviewers: ${review.stages?.length ?? 0} · Findings: ${review.findings?.length ?? 0}`,
      ),
    );
    if (!review.findings?.length) return sec;
    const list = el("div", "runs-findings-list");
    for (const f of review.findings) {
      const btn = el("button", "runs-finding-btn");
      btn.type = "button";
      const where = f.path ? `${f.path}${f.line ? `:${f.line}` : ""}` : "General";
      btn.append(
        el("span", "run-id", f.id),
        el("span", "runs-finding-where", where),
        el("span", "runs-finding-preview", f.text),
        el("span", "run-chevron", "›"),
      );
      btn.addEventListener("click", () => runs.openFinding(root.id, f.id));
      list.append(btn);
    }
    sec.append(list);
    return sec;
  }

  // The notes sent in the thread's first run, each opening its note; null with none.
  function notesList(root, latest) {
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
        btn.addEventListener("click", () => openNote(id));
      } else {
        btn.disabled = true;
        btn.append(el("span", "run-id", id), el("span", "runs-note-place", "Deleted"));
      }
      row.append(btn);
    }
    notesSec.append(row);
    return notesSec;
  }

  // The latest turn's plan, with each step's state; null with none.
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
      item.append(statusIcon(icon), el("span", "", step.content));
      list.append(item);
    }
    planSec.append(list);
    return planSec;
  }

  // The checks a turn's report claims, with what its log shows; null when it claims none.
  // `labelled`: the section names its turn, as one of several.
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

  // One turn under a tab: under Conversation, what was asked and the reply; under Steps, its
  // tools. `summed`: the turn the summary above sums up, whose problem it shows already.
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
        sec.append(el("div", "runs-followup-prompt", turn.followUp.text));
      }
      const reply = replyShown(turn);
      if (reply?.trim()) {
        const prose = el("div", "run-message runs-turn-reply");
        fillMarkdown(prose, reply);
        sec.append(prose);
      } else if (turn.problem && !summed) {
        sec.append(el("div", "hub-roster-error", turn.problem));
      } else if (isLive(turn)) {
        sec.append(el("div", "meta", "Working: Steps shows what it does."));
      }
      return sec;
    }
    const folded = foldRun(turn.entries);
    const live = isLive(turn);
    const tools = folded.items
      .map((item, idx) => ({ item, idx }))
      .filter(({ item }) => item.type === "tool");

    if (tools.length > 0) {
      const toolList = el("div", "runs-tool-list");
      const maxShown = 12;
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
      for (const { item } of visibleTools) {
        const rowData = toolRow(item, live);
        const btn = el("button", "runs-tool-row");
        btn.type = "button";
        btn.append(
          el(
            "span",
            `tool-state ${rowData.state}`,
            rowData.running ? "…" : rowData.state === "failed" ? "×" : "✓",
          ),
          el("span", "runs-tool-verb", rowData.verb),
          el("span", "runs-tool-target", rowData.target),
        );
        if (item.id) {
          btn.addEventListener("click", () => runs.openStep(turn.id, `tool:${item.id}`));
        } else {
          btn.addEventListener("click", () => runs.openRun(turn.id));
        }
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
        ui.detailDigest = null;
        render();
        try {
          await runs.post("api/run/follow", { of: box.latestId, text: body });
          ui.followDrafts.delete(root.id);
          textarea.value = "";
        } catch (error) {
          onError(String(error?.message ?? error));
        } finally {
          ui.followSending.delete(root.id);
          ui.detailDigest = null;
          render();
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

  function badgeState() {
    const liveRuns = runs.liveRuns();
    const pipelines = pipelineGate.pipelines();
    const attention = collectAttentionItems({ liveRuns, pipelines });
    return {
      liveCount: liveRuns.length + pipelines.filter((p) => p.status === "running").length,
      attentionCount: attention.length,
    };
  }

  return {
    show() {
      ui.shown = true;
      viewEl.hidden = false;
      document.body.classList.add("runs-mode");
      ui.listDigest = null;
      ui.detailDigest = null;
      ensureShell();
      applyLayout();
      render();
    },
    hide() {
      ui.shown = false;
      viewEl.hidden = true;
      document.body.classList.remove("runs-mode");
      syncClock(false);
    },
    isShown: () => ui.shown,
    hasDraft: () => draftHolder() !== null,
    // Selects what holds the draft `hasDraft` found, so the box it is in is on screen.
    revealDraft() {
      const holder = draftHolder();
      if (!holder) return;
      // A run the cache let go holds a draft too: read again, as a click on it would.
      if (holder.kind === "run") runs.want(holder.id);
      ui.selected = holder;
      ui.listDigest = null;
      ui.detailDigest = null;
      if (ui.shown) render();
    },
    render,
    badgeState,
    selectPipeline(id) {
      ui.selected = { kind: "pipeline", id };
      ui.listDigest = null;
      ui.detailDigest = null;
      if (ui.shown) render();
    },
    selectRun(id) {
      runs.want(id);
      ui.selected = { kind: "run", id };
      ui.listDigest = null;
      ui.detailDigest = null;
      if (ui.shown) render();
    },
  };
}
