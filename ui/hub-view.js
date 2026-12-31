// The Hub, the app's first view: the timeline of everything open (line-view.js), or the board of
// it (board-view.js), and, once one
// item is picked, that item alone (hub-item-page.js): its stages in a row (spine-view.js) and under
// them what the stage shown needs. The dock at the bottom holds the actions of what is on screen,
// the main one at its right end. This file joins the Hub's parts and draws them.

import { issueStanding } from "./hub-model.js";
import { errorText, nothingFocused } from "./dom.js";
import { effortAsk, settleEfforts } from "./effort.js";
import { itemKey } from "./hub.js";
import { answerSheet } from "./hub-answer.js";
import { hubBar } from "./hub-bar.js";
import { HOME_VIEW_KEY, RANGE_KEY, hubHome } from "./hub-home.js";
import { itemActions } from "./hub-item-actions.js";
import { itemPage, writesInPage } from "./hub-item-page.js";
import { laneChoices } from "./hub-lane.js";
import { launchParts } from "./hub-launch.js";
import { hubLoading } from "./hub-load.js";
import { showToast } from "./toast.js";
import { pullItemOf, stageMerges } from "./hub-merge.js";
import { pullOpening } from "./hub-open-pr.js";
import { hubSelection } from "./hub-selection.js";
import { hubShell } from "./hub-shell.js";
import { stagePages } from "./hub-stage-page.js";
import { hubState } from "./hub-state.js";
import { triageParts } from "./hub-triage.js";
import { hubWork, isListed } from "./hub-work.js";
import { issueWriting } from "./hub-writing.js";
import { morphed } from "./motion.js";
import { isPipelineActive } from "./runs-overview.js";
import { forgetArmed } from "./second-click.js";
import { modelReports } from "./settings-requests.js";
import { saveChoice } from "./storage.js";
import { buildItemTimeline } from "./timeline-model.js";

export function hubView({
  hubEl,
  issueDialogEl,
  reposDialogEl,
  autopilotDialogEl,
  eventsDialogEl,
  // The sheet that answers over the Hub what waits in another repository (issue #302).
  answerDialogEl = null,
  // Where the top bar keeps the bell.
  activityEl,
  openMenu,
  openPalette,
  // Brings the Hub in view.
  showSelf,
  clearDone = null,
  getSettingsView,
  setAutopilotEnabled,
  openSettings,
  publishProject,
  openRepo,
  openPipeline,
  chooseFolderForHub,
  launchLane,
  // `startInRepo(repoPath, route, body)`: work on a pipeline of another repository in its
  // runner, the open project left as it is (issue #301), such as a retry.
  startInRepo = null,
  onPlanIssue,
  findPlanForIssue,
  getActiveRepoPath = () => null,
  // The open project, as `api/repo` gives it, or null with none open.
  getActiveRepo = () => null,
  getPipelines = () => [],
  // Why the open project's pipelines could not be read again, or null.
  getPipelinesFailure = () => null,
  getThreads = () => ({}),
  getRuns = () => [],
  getRunIndex = () => [],
  // Reads run `id` in full, so that it is among `getRuns()` once it is there.
  requestRun = null,
  getPlans = () => [],
  getDraftPlanIds = () => [],
  getNotes = () => [],
  requestThread = null,
  getRunsMain = () => null,
  getPlanView = () => null,
  onCreatePlan = null,
  onBadgeChange,
  // The Hub (`{ repos, items }`) as each read of it, or a change made here, draws it.
  onItems = null,
  // What waits may have changed while the Hub is hidden: `nextKey` and `nextButton` say it.
  onHiddenChange = null,
  onNotice,
  onError,
}) {
  const ui = hubState();
  const work = hubWork({
    ui,
    getActiveRepoPath,
    getPipelines,
    getThreads,
    getRuns,
    getRunIndex,
    getPlans,
    getDraftPlanIds,
    getNotes,
    getRunsMain,
    requestThread,
    requestRun,
  });
  const { shownItem } = work;

  const models = modelReports({
    onChange: () => {
      ui.modelsSeq += 1;
      if (ui.customStages) ui.customStages = settleEfforts(ui.customStages, models.models);
      if (ui.shown) render();
    },
    onError: () => {},
  });

  const loading = hubLoading({
    ui,
    render,
    renderTopBar: (dom) => renderTopBar(dom),
    flushPendingSelections: () => selection.flushPendingSelections(),
    drawBell: (unread) => drawBell(unread),
    syncAnswers: () => answers?.sync(ui.data?.items ?? []),
    setAutopilotEnabled,
    openSettings,
    onItems: (hub) => {
      tellEnded(hub);
      onItems?.(hub);
    },
    onBadgeChange,
    onError,
  });
  const { load, syncPoll, refreshInBackground, mutateRepo } = loading;

  const lanes = laneChoices({ ui, models, launchLane, syncPoll, render, onError });
  const selection = hubSelection({
    ui,
    hubEl,
    work,
    lanes,
    getPipelines,
    getSettingsView,
    getRunsMain,
    requestThread,
    render,
  });
  const { openLane, backToLine, revealItem, selectStageForItem } = selection;
  const actions = itemActions({
    ui,
    work,
    loading,
    issueDialogEl,
    startInRepo,
    revealItem,
    render,
    onItems,
    onNotice,
    onError,
  });
  const { retryElsewhere, stopElsewhere, openItemOf } = actions;

  const newPlan = (typed) => onCreatePlan(typed);
  const { openCreateIssueDialog, writeIssue, resumeIssues, stopIssue, writingLanes } = issueWriting(
    {
      ui,
      issueDialogEl,
      selectedItem: shownItem,
      newPlan: onCreatePlan && newPlan,
      render,
      takeHub: loading.takeHub,
      onNotice,
      onError,
    },
  );

  const { drawBell, openSheet, renderTopBar, leavesSpace } = hubBar({
    ui,
    reposDialogEl,
    autopilotDialogEl,
    eventsDialogEl,
    activityEl,
    showSelf,
    getSettingsView,
    getActiveRepo,
    getPipelinesFailure,
    openRepo,
    openSettings,
    publishProject,
    chooseFolderForHub,
    mutateRepo,
    mutateAutopilot: loading.mutateAutopilot,
    openItemOf,
    openEvent: actions.openEvent,
    markEventsRead: loading.markEventsRead,
  });
  const {
    focusHome,
    nextLane,
    wireClear,
    currentLanes,
    renderHome,
    paletteButton,
    nextKey,
    nextButton,
    paletteEntries,
  } = hubHome({
    ui,
    clearDone,
    getActiveRepoPath,
    getRunsMain,
    gatherRunsForModel: work.gatherRunsForModel,
    buildModel: work.buildModel,
    writingLanes,
    render,
    load,
    showSelf,
    openSheet,
    openMenu,
    openPalette,
    chooseFolderForHub,
    openCreateIssueDialog,
    newPlan: onCreatePlan && newPlan,
    openLane,
    selectStageForItem,
    showHomeView,
  });

  const triage = triageParts({
    ui,
    startInRepo,
    goToPipeline,
    retryElsewhere,
    revealItem,
    openCloseIssueDialog: actions.openCloseIssueDialog,
    reEvaluate: lanes.reEvaluate,
    redraw: redrawPage,
  });
  const launch = launchParts({
    ui,
    models,
    openSettings,
    onPlanIssue,
    findPlanForIssue,
    goToActive,
    goToPipeline,
    stopElsewhere,
    revealItem,
    discardGate: loading.discardGate,
    render,
    lanes,
  });

  // Opens active pipeline `pipe` of `item`: at its Plan Gate, or at the run under way.
  function goToActive(item, pipe) {
    const runId = pipe.status === "awaitingGate" ? null : (pipe.activeRunId ?? pipe.id);
    goToPipeline(item.repoPath, pipe.id, runId);
  }

  function goToPipeline(repoPath, pipelineId, runId) {
    if (!openPipeline) return;
    void Promise.resolve(openPipeline({ repoPath, pipelineId, runId })).catch((error) =>
      onError(errorText(error)),
    );
  }

  // Answers in place what waits in another repository (issue #302): a sheet over the Hub,
  // whose answer goes to the runner that holds the run. Closed, it gives the focus back to
  // the button that opened it, or to the item's main button drawn again in its place.
  const answers = answerDialogEl
    ? answerSheet({
        dialogEl: answerDialogEl,
        onSwitch: goToPipeline,
        onAnswered: (text) => {
          onNotice?.(text);
          refreshInBackground();
        },
        onError: (text) => onError(text),
        focusBack: () => hubEl.querySelector(".hub-stage-workbench > .dock .dock-main")?.focus(),
      })
    : null;
  const answerElsewhere = (what) =>
    answers ? (event) => void answers.open(what, event?.currentTarget ?? null) : null;

  const { stageMerge, mergeSays, tellEnded, tellGone, endOf, awaitMerge } = stageMerges({
    ui,
    getActiveRepoPath,
    getThreads,
    getRunsMain,
    load,
    refreshInBackground,
    render,
    say: showToast,
  });
  const { openPrThere, openPrSays } = pullOpening({ load, render });
  const { renderStagePage, itemLinks, mergeQuestion } = stagePages({
    ui,
    getRunsMain,
    openRepo,
    onPlanIssue,
    goToPipeline,
    answerElsewhere,
    retryElsewhere,
    stopElsewhere,
    selectStageForItem,
    revealItem,
    linkedOpenIssuesForPr: work.linkedOpenIssuesForPr,
    markHubPrReady: actions.markHubPrReady,
    stageMerge,
    openPrThere,
    paletteButton,
    nextButton,
    render,
    lanes,
    triage,
    launch,
  });

  const { renderItem, clearEmbeddedWork } = itemPage({
    ui,
    work,
    getRunsMain,
    getPlanView,
    findPlanForIssue,
    renderStagePage,
    mergeSays,
    openPrSays,
    nextKey,
    backToLine,
    render,
  });

  // Shows the home as `view`, "timeline" or "board": each lane in sight turns into its card, or
  // back. From an item it goes home first.
  function showHomeView(view) {
    const dom = ensureShell();
    if (ui.selectedId) backToLine();
    if (ui.homeView === view) return;

    saveChoice(HOME_VIEW_KEY, view);
    morphed(dom.home, () => {
      ui.homeView = view;
      render();
    });
  }

  function ensureShell() {
    ui.dom ??= hubShell(hubEl, {
      onOpen: openLane,
      onClear: clearDone ? wireClear : null,
      onStop: (lane) => stopIssue(lane.writing),
      onRange(rangeId) {
        ui.rangeId = rangeId;
        saveChoice(RANGE_KEY, rangeId);
        render();
      },
      onView: showHomeView,
      onSync: () => void load({ sync: true }),
      onRepos: () => openSheet("repos"),
      onStage: (stageId) => selectStageForItem(ui.selectedId, stageId),
    });

    return ui.dom;
  }

  // Keeps the time a running item says it has run up to date. Its words alone are written: the
  // Hub is drawn again only as the minute turns, for the ages it shows.
  function tickTimeline() {
    if (!ui.shown || document.hidden) return;

    const nowMs = Date.now();
    if (Math.floor(nowMs / 60_000) !== ui.drawnMinute) {
      render();

      return;
    }

    const { stages } = buildItemTimeline(ui.clockItem, { nowMs });
    ui.dom.spine.tell(stages.find((stage) => stage.id === ui.shownStage?.stageId));
  }

  function syncTimelineClock(item) {
    ui.clockItem = item?.timeline?.isActive ? item : null;
    if (!ui.clockItem || !ui.shown) {
      clearInterval(ui.timelineClock);
      ui.timelineClock = null;
      return;
    }
    if (!ui.timelineClock) {
      ui.timelineClock = setInterval(tickTimeline, 1000);
    }
  }

  function scheduleLiveRefresh() {
    if (ui.liveRaf !== null) return;
    ui.liveRaf = requestAnimationFrame(() => {
      ui.liveRaf = null;
      render();
    });
  }

  // Draws the open item's page again too, which `render` leaves alone while the item is the same.
  function redrawPage() {
    ui.wbDigest = null;
    render();
  }

  function render() {
    const localPipelineIds = work.getLocalPipelineIds();
    if (requestThread) {
      for (const id of localPipelineIds) requestThread(id);
    }

    const nowMs = Date.now();
    const model = work.buildModel(nowMs);
    ui.model = model;
    work.followPrs(model, localPipelineIds);
    if (!ui.shown) {
      ui.lanes = currentLanes(model, nowMs);
      onHiddenChange?.();

      return;
    }

    const dom = ensureShell();
    const settingsView = getSettingsView?.() ?? null;
    if (settingsView?.settings) {
      // The effort of the roster's models, while it is open to be changed.
      const open = ui.chosenLane === "custom" || ui.rosterExpanded;
      const roster = open ? (lanes.activeStages() ?? []) : [];
      const slots = roster.map((stage) => ({ name: stage.agent, model: stage.model ?? null }));
      models.request(settingsView.settings, effortAsk(slots));
    }

    const active = work.activeUnifiedItem(model);
    const selected = keptWhileWriting(dom, active) ?? active;
    if (selected !== ui.keptItem) ui.keptItem = null;
    work.pruneItemMaps(model);
    ui.drawnItem = selected;
    tellIfGone(ui.keptItem ? null : selected);
    keepSelection(selected);
    if (selected) work.requestThreadsForItem(selected, localPipelineIds);
    if (selected?.hubItem) settleLane(selected.hubItem, settingsView);
    syncTimelineClock(selected);

    const minuteBucket = Math.floor(nowMs / 60_000);
    ui.drawnMinute = minuteBucket;
    ui.lanes = currentLanes(model, nowMs);
    renderTopBar(dom);

    // The item on screen went away under the focus, as one merged from its Merge stage leaves
    // the Hub: the focus is not left on the page's body.
    const orphaned =
      !selected &&
      !dom.itemView.hidden &&
      (nothingFocused() || dom.itemView.contains(document.activeElement));
    dom.home.hidden = Boolean(selected);
    dom.itemView.hidden = !selected;
    if (selected) {
      dom.stopViews();
      renderItem(dom, selected, settingsView, minuteBucket, localPipelineIds);
    } else {
      clearEmbeddedWork();
      renderHome(dom);
      if (orphaned) focusHome(dom);
    }
  }

  // The item of the open page when GitHub lists it no more while the engineer writes in it: its
  // page stays until they leave it. Taken away, the keys they go on typing would press what comes
  // in its place. Null while they write nothing. `active` is what is left of the item, or null:
  // the work here on it, whose own page has no place for a review, but the box of its agent; or an
  // issue whose pull request, reviewed on its page, is listed no more.
  function keptWhileWriting(dom, active) {
    const item = ui.drawnItem;
    if (!item || item.id !== ui.selectedId) return null;

    const lostPull = Boolean(item.linkedPrItem && active && !active.linkedPrItem);
    // Kept already, whether or not its box still has the keyboard: how it ended may be read since.
    // The issue itself goes on, with the pull request it lost.
    if (item === ui.keptItem && (active === item || lostPull)) {
      const { linkedPrItem } = item;
      const grafted = lostPull && { ...active, linkedPrItem };
      if (grafted) grafted.timeline = buildItemTimeline(grafted);
      ui.keptItem = withEnd(grafted || item);

      return ui.keptItem;
    }

    if (active && !lostPull && (isListed(active) || !isListed(item))) return null;

    const box = document.activeElement;
    if (!box?.matches("textarea, input") || !dom.itemView.contains(box)) return null;
    if (active && !writesInPage(dom)) return null;

    // It stays on the stage and the side it shows, with the box, once the box is left too.
    if (ui.keptItem !== item && ui.shownStage?.id === item.id && writesInPage(dom)) {
      ui.manualStageByItem.set(item.id, ui.shownStage.stageId);
      ui.reviewSubModeByItem.set(item.id, "ci");
    }

    ui.keptItem = withEnd(item);

    return ui.keptItem;
  }

  // The kept `item` with how its pull request ended, so its stages offer no merge or review of one
  // that is over; `isKept` leaves on its page the box that is written in. As it is while no end is
  // known.
  function withEnd(item) {
    const pull = pullItemOf(item);
    const says = pull && endOf(pull);
    if (!says) return item;

    const endedAs =
      { "PR merged": "merged", "PR closed without merging": "closed" }[says] ?? "gone";
    if (pull.endedAs === endedAs) return item;

    const field = item.kind === "pr" ? "hubItem" : "linkedPrItem";
    const ended = { ...item, [field]: { ...pull, endedAs, isKept: true } };

    return { ...ended, timeline: buildItemTimeline(ended) };
  }

  // Says how the item of the open page ended, once, as GitHub lists it no more. The page goes
  // with it, or stays for the work here on it. One the engineer left is not the selected one.
  function tellIfGone(selected) {
    const { id, item } = ui.listedItem ?? {};
    const listed = selected?.hubItem?.synthetic ? null : (selected?.hubItem ?? null);
    if (item && !listed && ui.selectedId === id) tellGone(item);

    ui.listedItem = listed && { id: selected.id, item: listed };
  }

  // What is kept of the item open, as `selected` has it now, or null once none is.
  function keepSelection(selected) {
    const id = selected?.id ?? null;
    if (selected && ui.selectedId !== id) ui.manualStageByItem.delete(id);
    ui.selectedId = id;

    // Another item, or none: what was armed in the one left is not armed here.
    if (ui.armedFor !== id) {
      ui.armedFor = id;
      forgetArmed();
    }

    const synthesized = selected?.hubItem?.synthetic && selected.pipeline?.id;
    ui.selectedSynthesizedPipeId = synthesized || null;
    if (!selected?.hubItem) ui.selectedKey = null;
  }

  // The lane offered for `item`, the one open, and the stages it would run.
  function settleLane(item, settingsView) {
    if (ui.selectedKey !== itemKey(item)) {
      lanes.choose(item, settingsView);
      void lanes.autoEvaluateIfStale(item);
    } else {
      lanes.follow(item);
    }

    if (isPipelineActive(item.pipeline)) return;

    const lane = ui.chosenLane ?? item.recommendedLane;
    const isFix = item.kind === "pullRequest" && ui.prMode === "fix";
    void lanes.fetchStagePreview(lane, item.kind, isFix, item);
  }

  return {
    openCreateIssue: openCreateIssueDialog,
    writeIssue,
    show() {
      ui.shown = true;
      document.body.classList.add("hub-mode");
      hubEl.hidden = false;
      render();
      void resumeIssues();

      // What is known shows at once and is read again: while the Hub was hidden nothing told of
      // what another Postil's runs did.
      void load({ background: ui.data !== null });
    },
    hide() {
      ui.shown = false;
      syncPoll();
      clearInterval(ui.timelineClock);
      ui.timelineClock = null;
      ui.dom?.stopViews();
      clearEmbeddedWork();
      document.body.classList.remove("hub-mode");
      hubEl.hidden = true;
    },
    isShown: () => ui.shown,
    // A plan of another repository changed by hand in the sheet over the Hub, and not saved.
    hasDraft: () => answers?.hasDraft() ?? false,
    revealDraft: () => answers?.revealDraft(),
    leavesSpace,
    // Goes to the timeline's lanes by `key`, an arrow; not while an item is open.
    enterLine: (key) => !ui.selectedId && Boolean(ui.dom?.enterLine(key)),
    onLiveWorkChange() {
      if (ui.pendingSelectPlan || ui.pendingSelectWork) {
        selection.flushPendingSelections();
      }
      scheduleLiveRefresh();
    },
    // Back to the timeline from an item. False when the timeline is what shows.
    back() {
      if (!ui.selectedId) return false;
      backToLine();
      return true;
    },
    // Opens the first thing that waits for the engineer, after the one on screen.
    openNext() {
      const next = nextLane();
      if (next) openLane(next);
    },
    paletteEntries,
    findButton: paletteButton,
    nextButton,
    nextKey,
    dockLinks() {
      const selected = shownItem();
      return selected ? itemLinks(selected) : [];
    },
    preferredRepoPath() {
      const selected = shownItem();
      const repos = ui.data?.repos ?? [];
      if (selected?.repoPath) {
        const match = repos.find((r) => r.path === selected.repoPath && r.exists);
        if (match) return match.path;
      }

      const firstSelected = repos.find((r) => r.selected && r.exists);
      if (firstSelected) return firstSelected.path;

      return repos.find((r) => r.exists)?.path ?? null;
    },
    issueStanding: (repoPath, number) => issueStanding(ui.model, repoPath, number),
    monitoredRepos() {
      return ui.data?.repos ?? [];
    },
    async ensureLoaded() {
      if (!ui.data) await load({ background: true });
    },
    selectIssue(repoPath, number, stageId = null) {
      selection.selectIssue({ repoPath, number, stageId });
    },
    selectPlan: (planId) => selection.selectPlan(planId),
    selectWorkKey: selection.selectWorkKey,
    // Shows stage `id` of the item on screen.
    pickStage(id) {
      if (ui.selectedId) selectStageForItem(ui.selectedId, id);
    },
    // The Hub changed on the server: it is read again, shown or not.
    changed: refreshInBackground,
    // What the engineer wrote in another window was read: it is drawn, with nothing read again.
    redraw: redrawPage,
    recentRemoved: loading.recentRemoved,
    findPrItem: work.findPrItem,
    awaitMerge,
    mergeQuestion,
    draftReviewStep: actions.draftReviewStep,
    async addMonitoredRepo(path) {
      await mutateRepo({ action: "add", path });
    },
    invalidateStages() {
      ui.stagePreviewSeq += 1;
      ui.stagePreviewKey = null;
      models.reset();
      if (ui.shown) {
        render();
        void load({ background: true });
      }
    },
  };
}
