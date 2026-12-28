// Which item of the Hub is open, and at which stage: opened from the timeline, revealed by another
// view, or waited for until the Hub has read it.

import { itemKey } from "./hub.js";
import { hubItemId, unifiedItemId } from "./hub-model.js";
import { placeOfWorkKey, resolveWorkKey } from "./hub-work-keys.js";

// Runs `change`, which redraws the page, easing from what was on screen to what comes.
function eased(change) {
  const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (still || !document.startViewTransition) {
    change();

    return;
  }

  // A newer one takes over from one under way, whose promises then reject.
  const transition = document.startViewTransition(change);
  for (const step of [transition.ready, transition.finished]) step.catch(() => {});
}

// `work` is the Hub's items (hub-work.js) and `lanes` the lane chosen for one (hub-lane.js).
export function hubSelection({
  ui,
  hubEl,
  work,
  lanes,
  getPipelines,
  getSettingsView,
  getRunsMain,
  requestThread,
  render,
}) {
  const { choose, retryFailedPreview, autoEvaluateIfStale } = lanes;

  // The engineer picked something themselves: what was waited for is not opened over it, and the
  // finished work kept in sight for the last pick (`pinnedWorkKey`) may go.
  function letGoOfPending() {
    ui.pendingSelectIssue = null;
    ui.pendingSelectPlan = null;
    ui.pendingSelectWork = null;
    ui.pinnedWorkKey = null;
  }

  // An item opened, again too, is shown as it stands: not as its page was kept for what was
  // written in it (`keptWhileWriting`, hub-view.js).
  function letGoOfKept() {
    ui.keptItem = null;
    ui.drawnItem = null;
  }

  function selectUnifiedItem(unified, { resetStage = true, fromUser = false } = {}) {
    if (fromUser) letGoOfPending();
    letGoOfKept();

    const prevId = ui.selectedId;
    ui.selectedId = unified.id;
    if (resetStage && prevId !== unified.id) {
      ui.manualStageByItem.delete(unified.id);
    }

    if (unified.hubItem) {
      const key = itemKey(unified.hubItem);
      if (ui.selectedKey !== key) {
        choose(unified.hubItem, getSettingsView());
      }

      retryFailedPreview();
      void autoEvaluateIfStale(unified.hubItem);
    } else {
      ui.selectedKey = null;
    }

    work.requestThreadsForItem(unified);
    render();
  }

  // Opens `item`, on its stage `stageId` when one is named, else where its timeline is.
  function revealItem(item, stageId = null) {
    const key = itemKey(item);
    const nextId = hubItemId(item);
    letGoOfKept();
    if (ui.selectedId !== nextId) {
      ui.manualStageByItem.delete(nextId);
    }

    if (stageId) {
      ui.manualStageByItem.set(nextId, stageId);
      ui.headDigest = null;
      ui.wbDigest = null;
    }

    ui.selectedId = nextId;
    if (ui.selectedKey !== key) {
      choose(item, getSettingsView());
    }

    retryFailedPreview();
    render();
    void autoEvaluateIfStale(item);
  }

  // Focus goes to the item's name and not to a button, so Space still opens the next one.
  function openLane(lane) {
    // An issue still being written is no item yet.
    if (lane.writing) return;
    // The lane to come back to: two may open one item (the notes, and their pull request).
    ui.openedLane = lane.id;
    eased(() => {
      if (lane.item) selectUnifiedItem(lane.item, { fromUser: true });
      else selectWorkKey(lane.node.key, { pin: true });
      ui.dom.head.querySelector(".item-title")?.focus({ preventScroll: true });
    });
  }

  function backToLine() {
    const opened = ui.lanes.find((lane) => lane.id === ui.openedLane);
    const shown = ui.selectedId;
    const left = opened?.item?.id === shown ? opened.id : shown;
    eased(() => {
      ui.selectedId = null;
      ui.selectedKey = null;
      letGoOfPending();
      render();

      // The lane it was opened from, or the item's own once that one is gone.
      const nodes = [...hubEl.querySelectorAll("[data-unified-id]")];
      const lane =
        nodes.find((node) => node.dataset.unifiedId === left) ??
        nodes.find((node) => node.dataset.unifiedId === shown);
      lane?.focus({ preventScroll: true });
    });
  }

  function selectStageForItem(unifiedId, stageId) {
    if (!unifiedId) return;

    if (stageId) ui.manualStageByItem.set(unifiedId, stageId);
    else ui.manualStageByItem.delete(unifiedId);

    ui.stagePickedFor = unifiedId;
    ui.headDigest = null;
    ui.wbDigest = null;
    render();
  }

  // Opens the issue `target` names, `{ repoPath, number, stageId }`, at that stage if there is one.
  // One the Hub has not read, such as an issue just published, is opened once a read brings it.
  function selectIssue(target) {
    const found = (ui.data?.items ?? []).find(
      (it) => it.kind === "issue" && it.repoPath === target.repoPath && it.number === target.number,
    );
    ui.pendingSelectIssue = found ? null : target;
    if (!found) return;

    revealItem(found);
    if (target.stageId) selectStageForItem(hubItemId(found), target.stageId);
  }

  // Opens plan `planId`, or waits for it; `fromPending` when it is waited for already.
  function selectPlan(planId, { fromPending = false } = {}) {
    if (!planId) return;

    const model = work.buildModel();
    // Prefer an attached GitHub Issue item if Hub data has already linked this plan.
    const issue = [...model.byId.values()].find(
      (item) => item.kind !== "plan" && item.plan?.id === planId,
    );
    if (issue) {
      ui.pendingSelectPlan = null;
      ui.planSubModeByItem.set(issue.id, "plan");
      selectUnifiedItem(issue, { resetStage: false });
      selectStageForItem(issue.id, "plan");

      return;
    }

    const draftId = unifiedItemId("plan", planId);
    const draft = model.byId.get(draftId);
    if (draft) {
      // If `ui.data` hasn't loaded yet, keep pending so an issue-linked plan re-resolves on load.
      ui.pendingSelectPlan = ui.data ? null : planId;
      selectUnifiedItem(draft);

      return;
    }

    if (!fromPending) {
      ui.pendingSelectPlan = planId;
      ui.selectedId = draftId;
      render();
    }
  }

  // Opens the work `rawKey` names (hub-work-keys.js) at its stage, and the run or the note in it,
  // or waits for it as `selectPlan` does. With `pin` its item stays though the work is finished.
  function selectWorkKey(
    rawKey,
    { prViewTab = null, runId: givenRunId = null, pin = false, fromPending = false } = {},
  ) {
    if (!rawKey) return;

    const resolved = resolveWorkKey(rawKey, {
      pipelines: getPipelines() ?? [],
      runs: work.gatherRunsForModel(),
    });
    const { key } = resolved;
    const runId = givenRunId ?? resolved.runId;
    if (pin) ui.pinnedWorkKey = key;

    // Ensure thread data is requested for local pipelines/threads so they synthesize cleanly.
    const [kind, id] = key.split(":");
    if ((kind === "pipeline" || kind === "thread") && id) requestThread?.(id);

    const place = placeOfWorkKey(key, work.buildModel(), { prViewTab });
    if (!place) {
      if (!fromPending) {
        ui.pendingSelectWork = { key, prViewTab, runId, pin };
        render();
      }

      return;
    }

    const { item, stageId } = place;
    ui.pendingSelectWork = null;
    if (stageId === "review_ci") ui.reviewSubModeByItem.set(item.id, "embedded");
    if (stageId === "plan" && kind === "pipeline") ui.planSubModeByItem.set(item.id, "gate");

    selectUnifiedItem(item, { resetStage: false });
    if (stageId) selectStageForItem(item.id, stageId);

    // Forward deep sub-node selection (`note:N1`, `pipeline:R10:stage:0`, or `runId`).
    const runsMain = getRunsMain();
    if (!runsMain?.isEmbedded?.()) return;

    if (runId) runsMain.selectRun(runId);
    else if (prViewTab && kind === "pipeline") runsMain.selectPrReview(id);
    else runsMain.selectKey(key);
  }

  // Opens what is waited for, as far as it is there now.
  function flushPendingSelections() {
    if (ui.pendingSelectIssue && ui.data) selectIssue(ui.pendingSelectIssue);
    if (ui.pendingSelectPlan) selectPlan(ui.pendingSelectPlan, { fromPending: true });
    if (ui.pendingSelectWork) {
      selectWorkKey(ui.pendingSelectWork.key, { ...ui.pendingSelectWork, fromPending: true });
    }
  }

  return {
    openLane,
    backToLine,
    revealItem,
    selectStageForItem,
    selectIssue,
    selectPlan,
    selectWorkKey,
    flushPendingSelections,
  };
}
