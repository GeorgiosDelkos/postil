// The lane chosen for the item on screen: the one recommended or picked, the agents of its stages,
// its evaluation, and starting it.

import { fetchJson, postJson } from "./hub-load.js";
import { errorText } from "./dom.js";
import {
  briefOf,
  conflictRequest,
  editCustomStage,
  initialLaneState,
  isConflictingPr,
  issueHasReadyPr,
  itemKey,
  prQuickFixAction,
  reEvaluatedLaneState,
  syncPrMode,
  syncRecommendedLane,
} from "./hub.js";

// Whether `lane`, run with `stages` (falling back to `baseLane` while custom stages load), has a
// Plan Judge stage, which the Plan Gate follows.
export function hasPlanJudge(lane, stages, baseLane = null) {
  if (lane === "hard") return true;
  if (lane !== "custom") return false;
  if (stages) return stages.some((s) => s.kind === "planJudge");

  return baseLane === "hard";
}

export function laneChoices({ ui, models, launchLane, syncPoll, render, onError }) {
  function applyLaneState(next, { userEdit = false } = {}) {
    ui.chosenLane = next.chosenLane;
    ui.baseLane = next.baseLane;
    ui.laneCustomized = next.laneCustomized;
    ui.baseLaneCustomized = next.baseLaneCustomized;
    ui.customStages = next.customStages;
    ui.prMode = next.prMode;
    ui.prModeChosen = next.prModeChosen;
    if (userEdit) ui.laneEditSeq += 1;
  }

  // What was chosen for `item`, the one inspected, as the item now stands: its recommended lane
  // and whether it needs a fix, where the engineer picked neither.
  function follow(item) {
    applyLaneState(syncPrMode(syncRecommendedLane(ui, item.recommendedLane), item));
  }

  // Makes `item` the one inspected, with its recommended lane and the settings' gate, or with
  // what was chosen for it when it is the one shown last: a look at the timeline undoes no
  // choice. The stage preview is kept: it is read by lane and kind (`fetchStagePreview`), and by
  // item only for a pull request's review, whose agents depend on who wrote it.
  function choose(item, settingsView) {
    const key = itemKey(item);
    ui.selectedKey = key;
    if (ui.choicesFor === key) {
      follow(item);

      return;
    }

    ui.choicesFor = key;
    const needsFix = Boolean(prQuickFixAction(item));
    applyLaneState(initialLaneState(item.recommendedLane, { needsFix }), { userEdit: true });
    ui.humanGate = settingsView?.settings?.lanes?.hardHumanGate ?? true;
  }

  // A stage preview that failed is asked for again by the next draw: called when the engineer
  // picks an item or a lane, not on every draw, which would ask without end.
  function retryFailedPreview() {
    if (ui.stagePreviewError) ui.stagePreviewKey = null;
  }

  const evaluate = ({ repoPath, kind, number }, force) =>
    postJson("api/hub/evaluate", { repo: repoPath, kind, number, force });

  /**
   * Asks the backend to queue a read-only background AI evaluation when the opened item's
   * cached evaluation is missing or, an issue's, past the freshness timer (independent of
   * Autopilot).
   */
  async function autoEvaluateIfStale(item) {
    if (
      !item ||
      item.synthetic ||
      item.aiEvaluating ||
      (item.kind === "issue" ? issueHasReadyPr(item) : item.isDraft || briefOf(item))
    ) {
      return;
    }

    const key = itemKey(item);
    if (ui.autoEvaluating.has(key)) return;

    ui.autoEvaluating.add(key);
    const seq = ui.loadSeq;
    try {
      const updated = await evaluate(item, false);
      if (ui.data?.items) {
        const idx = ui.data.items.findIndex((each) => itemKey(each) === key);
        if (idx >= 0) {
          if (seq === ui.loadSeq) {
            ui.data.items[idx] = updated;
          } else if (updated.aiEvaluating) {
            ui.data.items[idx] = { ...ui.data.items[idx], aiEvaluating: true };
          }
          // Invalidate cached raw Hub JSON so a subsequent background poll sees state changes
          // (including when an evaluation fails without mutating the cached issue fields).
          ui.lastHubText = null;
        }
      }

      syncPoll();
      render();
    } catch {
      // Background auto-evaluation is best-effort; never interrupt opening an issue.
    } finally {
      ui.autoEvaluating.delete(key);
    }
  }

  async function fetchStagePreview(lane, kind, writablePr = false, item = null) {
    const previewLane = lane === "custom" ? (ui.baseLane ?? "middle") : lane;
    const modeTag = kind === "pullRequest" && writablePr ? "fix" : "review";

    // A review of a pull request Postil opened prefers agents other than those that wrote it:
    // the server says which, by the pull request's number and address, in its repository.
    const reviewOf = kind === "pullRequest" && !writablePr && item?.number != null ? item : null;
    const reviewKey = reviewOf ? `${reviewOf.repoPath ?? ""}#${reviewOf.number}` : "";
    const key = `${previewLane}:${kind}:${modeTag}:${reviewKey}`;
    // Asked already, answered or not: a draw while the answer is on its way asks nothing more.
    // Another lane, kind or mode is another key, which asks again; an item of the same three
    // keeps the answer, and one that failed is asked for again once its key is cleared
    // (`retryFailedPreview`, `invalidateStages`).
    if (ui.stagePreviewKey === key) return;

    const seq = ++ui.stagePreviewSeq;
    ui.stagePreviewKey = key;
    ui.stagePreview = null;
    ui.stagePreviewError = null;
    try {
      const extra =
        kind === "pullRequest" && writablePr
          ? "&writablePr=true"
          : reviewOf != null
            ? `&number=${encodeURIComponent(reviewOf.number)}&url=${encodeURIComponent(reviewOf.url ?? "")}`
            : "";
      const reply = await fetchJson(
        `api/lanes/preview?lane=${encodeURIComponent(previewLane)}&kind=${encodeURIComponent(kind)}${extra}`,
      );
      if (seq !== ui.stagePreviewSeq || ui.stagePreviewKey !== key) return;

      ui.stagePreview = reply;
      render();
    } catch (error) {
      if (seq !== ui.stagePreviewSeq || ui.stagePreviewKey !== key) return;
      ui.stagePreviewError = errorText(error);
      render();
    }
  }

  function activeStages() {
    if (ui.chosenLane === "custom" && ui.customStages) return ui.customStages;
    return ui.stagePreview?.stages ?? null;
  }

  function editStage(index, patch, recommendedLane = null) {
    const current = activeStages();
    if (!current || index < 0 || index >= current.length) return;

    applyLaneState(editCustomStage(ui, current, index, patch, recommendedLane, models.models), {
      userEdit: true,
    });
    render();
  }

  async function reEvaluate(item) {
    const targetKey = itemKey(item);
    if (ui.evaluatingKey === targetKey) return;

    const editSeq = ui.laneEditSeq;
    ui.evaluatingKey = targetKey;
    render();
    try {
      const updated = await evaluate(item, true);
      if (ui.data?.items) {
        const idx = ui.data.items.findIndex((each) => itemKey(each) === itemKey(updated));
        if (idx >= 0) {
          ui.data.items[idx] = updated;
          ui.lastHubText = null;
        }
      }

      // A load asked before this answer may hold the item as it was scored before: it draws
      // nothing now, and the poll it would have scheduled is scheduled here.
      ui.loadSeq += 1;
      syncPoll();
      if (ui.selectedKey === targetKey && ui.laneEditSeq === editSeq) {
        applyLaneState(reEvaluatedLaneState(ui, updated.recommendedLane));
        retryFailedPreview();
      }
    } catch (error) {
      onError(errorText(error));
    } finally {
      if (ui.evaluatingKey === targetKey) ui.evaluatingKey = null;
      render();
    }
  }

  // Starts what `request()` describes, one at a time.
  async function launch(request) {
    if (ui.launching) return;

    ui.launching = true;
    render();
    try {
      await launchLane(request());

      // The mode was picked for this start: what comes after it is for the pull request to say.
      ui.prModeChosen = false;
    } catch (error) {
      onError(errorText(error));
    } finally {
      ui.launching = false;
      render();
    }
  }

  /**
   * Starts `lane` on `item`. A writable PR run is told its failing CI by the server, as the Hub
   * read it, apart from `extraInstructions`, which are the engineer's.
   */
  function startSelected(
    item,
    lane,
    extraInstructions = null,
    { writablePr = null, resolveConflicts = null } = {},
  ) {
    return launch(() => {
      const stages = activeStages();
      const isWritablePr = writablePr ?? (item.kind === "pullRequest" && ui.prMode === "fix");
      const shouldResolveConflicts = isWritablePr && (resolveConflicts ?? isConflictingPr(item));
      const payload = {
        repoPath: item.repoPath,
        lane,
        kind: item.kind,
        number: item.number,
        title: item.title,
        body: item.body,
        url: item.url,
        labels: item.labels,
        baseBranch: item.baseRef,
        headBranch: item.headRef,
        headOid: item.headOid ?? null,
        humanGate: hasPlanJudge(lane, stages, ui.baseLane) ? ui.humanGate : false,
        memories: item.memories ?? [],
        writablePr: isWritablePr,
        resolveConflicts: shouldResolveConflicts,
        isDraft: item.kind === "pullRequest" ? Boolean(item.isDraft) : null,
      };
      if (extraInstructions) {
        payload.extraInstructions = extraInstructions;
      }

      if (lane === "custom") {
        payload.baseLane = ui.baseLane ?? "middle";
        if (ui.customStages?.length) {
          payload.stageOverrides = ui.customStages.map((st) => ({
            agent: st.agent,
            model: st.model ?? null,
            effort: st.effort ?? null,
          }));
        }
      }

      return payload;
    });
  }

  /**
   * Resolves the merge conflicts of the pull request `item`: the server asks the thread that
   * holds it, or starts one run of one stage. `lane` is never started.
   */
  const resolveConflictsOf = (item, lane) => launch(() => conflictRequest(item, lane));

  return {
    applyLaneState,
    choose,
    follow,
    retryFailedPreview,
    autoEvaluateIfStale,
    fetchStagePreview,
    activeStages,
    editStage,
    reEvaluate,
    startSelected,
    resolveConflictsOf,
  };
}
