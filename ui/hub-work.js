// The Hub's items: what GitHub and the open project's work come to together (hub-model.js), which
// of them is open, and what of it is still to be read.

import { issueLinkedPrNumbers, sameRepoPath } from "./hub.js";
import { buildUnifiedHubModel, unifiedItemId } from "./hub-model.js";
import { commitsSettled, prArrivals } from "./hub-stages.js";

// Whether GitHub's list, as last read, holds `item`, and not only the work here on it.
export const isListed = (item) => Boolean(item?.hubItem && !item.hubItem.synthetic);

// The getters and `requestThread`, `requestRun` are the Hub's own (`hubView`).
export function hubWork({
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
}) {
  // The runs read in full, and of the others what the index says.
  function gatherRunsForModel() {
    const known = getRuns?.() ?? [];
    const idx = getRunIndex?.() ?? [];
    if (idx.length === 0) return known;

    const seen = new Set(known.map((r) => r?.id).filter(Boolean));
    const merged = [...known];
    for (const entry of idx) {
      if (entry?.id && !seen.has(entry.id)) merged.push(entry);
    }

    return merged;
  }

  // The work keys whose items stay in the model though they are finished.
  function collectPinnedWorkKeys(threads) {
    // A finished plan with unsaved text stays: the text holds Quit, and is cleared on its page.
    const pinned = new Set(getDraftPlanIds().map((id) => `plan:${id}`));
    const runsMain = getRunsMain?.();
    if (runsMain?.hasDraft?.()) {
      const holder = runsMain.draftHolderInfo?.();
      if (holder?.key) pinned.add(holder.key);
    }

    if (ui.pinnedWorkKey) pinned.add(ui.pinnedWorkKey);
    // Keep the currently selected synthesized pipeline across transient `forgetThreads()`
    // re-fetches so background thread reloads never unmount an active follow-up box mid-edit.
    if (ui.selectedSynthesizedPipeId && threads?.[ui.selectedSynthesizedPipeId] === undefined) {
      pinned.add(`pipeline:${ui.selectedSynthesizedPipeId}`);
    }

    return pinned;
  }

  // `opened` are work keys whose items are in the model though they are finished.
  function buildModel(nowMs = Date.now(), opened = []) {
    const threads = getThreads?.() ?? {};
    return buildUnifiedHubModel({
      hubView: ui.data,
      activeRepoPath: getActiveRepoPath?.() ?? null,
      pipelines: getPipelines?.() ?? [],
      threads,
      runs: gatherRunsForModel(),
      plans: getPlans?.() ?? [],
      notes: getNotes?.() ?? [],
      pinnedWorkKeys: [...collectPinnedWorkKeys(threads), ...opened],
      nowMs,
    });
  }

  // The item of `model` whose page is open, or null. One kept for what is written in its page is
  // that until GitHub lists it again.
  function activeUnifiedItem(model) {
    if (!ui.selectedId) return null;

    const kept = ui.keptItem?.id === ui.selectedId ? ui.keptItem : null;
    if (model.flatItems.some((it) => it.id === ui.selectedId)) {
      const item = model.byId.get(ui.selectedId) ?? null;

      return isListed(kept) && !isListed(item) ? kept : item;
    }

    // A local thread whose pull request the Hub has read since is that pull request's item now,
    // and a plan just published its issue's (`buildUnifiedHubModel`): its page stays open.
    return (
      model.flatItems.find(
        (it) =>
          (it.thread?.id && unifiedItemId("thread", it.thread.id) === ui.selectedId) ||
          (it.plan?.id && unifiedItemId("plan", it.plan.id) === ui.selectedId),
      ) ?? kept
    );
  }

  // The item whose page is open, as the model built now has it.
  function shownItem() {
    return activeUnifiedItem(buildModel());
  }

  function getLocalPipelineIds() {
    return new Set((getPipelines?.() ?? []).map((p) => p?.id).filter(Boolean));
  }

  // Asks for the threads, and the runs, the page of `item` reads.
  function requestThreadsForItem(item, localPipelineIds = null) {
    if (!item?.isActiveRepo || !requestThread) return;

    const ids = localPipelineIds ?? getLocalPipelineIds();
    for (const pipe of [item.pipeline, item.prReviewPipeline]) {
      if (pipe?.id && !pipe.runsElsewhere && ids.has(pipe.id)) requestThread(pipe.id);
    }

    if (item.threadId) requestThread(item.threadId);
    // A review known only by its runs' summaries says nothing of what it found: its runs are
    // read, and until then it does not count as done (review-standing.js, `reviewStanding`).
    for (const review of [item.postFixReview, item.prPostFixReview]) {
      for (const stage of review?.stages ?? []) {
        if (stage?.id && !Array.isArray(stage.entries)) requestRun?.(stage.id);
      }
    }
  }

  // Forgets what was chosen for the items that are gone.
  function pruneItemMaps(model) {
    if (!ui.data) return;
    for (const map of [
      ui.manualStageByItem,
      ui.planSubModeByItem,
      ui.reviewSubModeByItem,
      ui.mergeSubModeByItem,
      ui.mergeRefusedByItem,
    ]) {
      for (const id of map.keys()) {
        if (!model.byId.has(id) && id !== ui.keptItem?.id) map.delete(id);
      }
    }
  }

  // A pull request that opens for an issue takes it to its Review stage: a stage the engineer
  // held it at, and the side of Review they chose, are of before there was one. So are the
  // Fix stage and that side once what was fixed is pushed, or dropped: what comes next is on the
  // Review stage.
  function followPrs(model, localPipelineIds) {
    if (!ui.data) return;

    const threads = getThreads?.() ?? {};
    // A thread forgotten to be read again says nothing of its pull request meanwhile.
    const reading = ({ pipeline }) =>
      Boolean(
        pipeline?.id && localPipelineIds.has(pipeline.id) && threads[pipeline.id] === undefined,
      );
    for (const id of prArrivals(ui.hadPrByItem, model.byId.values(), reading)) {
      ui.manualStageByItem.delete(id);
      ui.reviewSubModeByItem.delete(id);
    }

    // Not from under a follow-up being written: what holds the page then holds it on.
    const writes = Boolean(getRunsMain?.()?.hasDraft?.());
    for (const id of commitsSettled(ui.unpushedByItem, model.byId.values())) {
      if (writes) continue;
      if (ui.manualStageByItem.get(id) === "fix") ui.manualStageByItem.delete(id);
      ui.reviewSubModeByItem.delete(id);
    }
  }

  // The Hub's own item of pull request `number` of `repoPath`, or null.
  function findPrItem(repoPath, number) {
    return (
      (ui.data?.items ?? []).find(
        (it) =>
          it.kind === "pullRequest" && it.number === number && sameRepoPath(it.repoPath, repoPath),
      ) ?? null
    );
  }

  // The open issues pull request `prItem` is linked to: `[{ issue, closes }]`.
  function linkedOpenIssuesForPr(prItem) {
    if (prItem?.kind !== "pullRequest") return [];

    const closingNums = new Set(prItem.linkedIssues ?? []);
    const out = [];
    for (const each of ui.data?.items ?? []) {
      if (each.kind !== "issue" || each.repoPath !== prItem.repoPath) continue;
      const closes = closingNums.has(each.number);
      if (closes || issueLinkedPrNumbers(each).includes(prItem.number)) {
        out.push({ issue: each, closes });
      }
    }

    return out;
  }

  return {
    gatherRunsForModel,
    buildModel,
    activeUnifiedItem,
    shownItem,
    getLocalPipelineIds,
    requestThreadsForItem,
    pruneItemMaps,
    followPrs,
    findPrItem,
    linkedOpenIssuesForPr,
  };
}
