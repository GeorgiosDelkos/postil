// What the stage shown of an item draws when neither the Work nor the Plan view is mounted in it:
// its cards, and the dock under them with what can be done there.

import { iconButton, peekRow } from "./cockpit-parts.js";
import {
  availableEmbeddedKeyForStage,
  buildMergeChecklistStage,
  buildPlanBridgeStage,
  buildRunsElsewhereCard,
  buildPrReadiness,
  buildReviewStage,
  buildStageFallbackCard,
  buildEndedBeforeCard,
  buildEndedElsewhereCard,
  buildWaitsElsewhereCard,
  endedBeforeElsewhere,
  endedElsewhere,
  itemHasPr,
  planGateOf,
  reviewStandingOf,
  stopElsewhereActs,
} from "./hub-stages.js";
import { el, webUrl } from "./dom.js";
import { uiIcon } from "./ui-icons.js";
import { filesLabel, PRIORITY_META, issueHasOpenPr, openPrInfo } from "./hub.js";
import { isPipelineActive, prNumberOf } from "./runs-overview.js";
import { isItemLaneDiscarded } from "./timeline-model.js";

// How long Review stays "Starting…" after its request returned, for the review to show as
// running: after that it can be asked for again.
const REVIEW_START_WAIT_MS = 8000;

export function stagePages({
  ui,
  getRunsMain,
  openRepo,
  startInRepo,
  onPlanIssue,
  onOpenPlanSession,
  goToPipeline,
  answerElsewhere,
  retryElsewhere,
  stopElsewhere,
  selectStageForItem,
  revealItem,
  markHubPrReady,
  stageMerge,
  paletteButton,
  nextButton,
  render,
  lanes,
  triage,
  launch,
}) {
  const { startSelected, resolveConflictsOf } = lanes;
  const { triagePeeks, buildLastRun } = triage;
  const { buildLaunchWorkbenchSections, launchActs } = launch;

  function renderNativeStageWorkbench(dom, selected, stage, settingsView, localPipelineIds = null) {
    const show = ({ nodes, acts }) => {
      const inner = el("div", "hub-stage-wb-inner");
      inner.append(...nodes);
      dom.wbScroll.replaceChildren(inner);
      fillItemDock(dom.wbFooter, selected, acts.length > 0 ? acts : [nextButton()]);
    };

    const jumpToStage = (stageId) => selectStageForItem(selected.id, stageId);
    const onFixCi = (prItem, ciLane, fixAction) => {
      if (fixAction.resolveConflicts) {
        void resolveConflictsOf(prItem, ciLane);
        return;
      }
      void startSelected(prItem, ciLane, fixAction.extraInstructions, {
        writablePr: true,
        resolveConflicts: fixAction.resolveConflicts,
      });
    };
    // In Fix mode the main button is that fix already.
    const quickFix = ui.prMode === "fix" ? null : onFixCi;
    const onSwitchRepoPipeline = (pipe) => {
      if (!pipe) return;
      goToPipeline(selected.repoPath, pipe.id, pipe.activeRunId ?? null);
    };

    // Draft Plan track (`draft` / `judge` / `publish`)
    if (selected.kind === "plan") {
      show(
        buildPlanBridgeStage(selected, stage, {
          onOpenPlanSession: (planId) => onOpenPlanSession?.(planId),
        }),
      );

      return;
    }

    const item = selected.hubItem;
    if (!item) {
      show(
        buildStageFallbackCard({
          title: stage?.title || selected.title,
          hint: stage?.headline || "No inline details available for this item.",
        }),
      );

      return;
    }

    const pipe = selected.pipeline ?? item.pipeline ?? null;
    const activePipe = isPipelineActive(pipe);
    // Discarded, it left nothing: its issue reads as never started (#336).
    const laneLeft = pipe && !isItemLaneDiscarded({ ...selected, pipeline: pipe });
    const stopHere = (runId) => void stopElsewhere(selected, runId);

    // A run of another repository's pipeline waits for an answer, which only that
    // repository's page can give (issue #270).
    if (!selected.isActiveRepo && pipe?.waiting && stage?.state === "attention") {
      show(
        buildWaitsElsewhereCard(
          { ...selected, pipeline: pipe },
          () => goToPipeline(selected.repoPath, pipe.id, pipe.waiting.runId),
          answerElsewhere({
            kind: "request",
            repoPath: selected.repoPath,
            repoName: selected.repoName,
            pipelineId: pipe.id,
            runId: pipe.waiting.runId,
          }),
          stopHere,
        ),
      );

      return;
    }

    // Another repository's pipeline stopped or failed at this stage: nothing runs there, and it
    // is retried in place (issue #337).
    if (pipe && endedElsewhere({ ...selected, pipeline: pipe }, stage)) {
      show(
        buildEndedElsewhereCard(
          { ...selected, pipeline: pipe },
          {
            onRetry: startInRepo ? () => void retryElsewhere(selected, pipe) : null,
            onSwitchRepo: () => onSwitchRepoPipeline(pipe),
            onTriage: () => jumpToStage("triage"),
          },
        ),
      );

      return;
    }

    const lane = ui.chosenLane ?? item.recommendedLane;
    const prioMeta = PRIORITY_META[item.priority] ?? PRIORITY_META.P2;
    const tone = prioMeta.tone;

    // Issue Plan stage
    if (stage?.id === "plan") {
      const gate = planGateOf(selected, localPipelineIds);
      const planSubMode = ui.planSubModeByItem.get(selected.id) ?? "gate";
      show(
        buildPlanBridgeStage(selected, stage, {
          hasOpenPr: issueHasOpenPr(item),
          gateElsewhere: Boolean(gate && !gate.here) && planSubMode !== "plan",
          onOpenPlanSession: (planId) => onOpenPlanSession?.(planId),
          onPlanIssue: (hubIt) => onPlanIssue?.(hubIt),
          onSwitchRepo: () => onSwitchRepoPipeline(pipe),
          onReviewGate:
            pipe && !selected.isActiveRepo
              ? answerElsewhere({
                  kind: "gate",
                  repoPath: selected.repoPath,
                  repoName: selected.repoName,
                  pipelineId: pipe.id,
                })
              : null,
          onStop: stopHere,
        }),
      );

      return;
    }

    // Another repository's lane stopped or failed at a stage before this one: nothing reached
    // it, and the way back is to that stage, where Retry is (issue #359). An open pull request,
    // which another may have opened, is still what the Open PR stage shows.
    const endedBefore = pipe ? endedBeforeElsewhere({ ...selected, pipeline: pipe }, stage) : null;
    const showEndedBefore = () =>
      show(
        buildEndedBeforeCard({ ...selected, pipeline: pipe }, stage, endedBefore, {
          // Plan opens on the lane's side, where its Retry is, not on an attached plan.
          onJump: (id) => {
            if (id === "plan") ui.planSubModeByItem.set(selected.id, "gate");
            jumpToStage(id);
          },
        }),
      );

    // Issue Implement stage (only reached natively when no active-repo pipeline is mounted)
    if (stage?.id === "implement") {
      if (endedBefore) {
        showEndedBefore();

        return;
      }

      // A lane done there whose pull request is open is said by the pull request, below.
      const hasPr = Boolean(selected.linkedPrItem) || issueHasOpenPr(item);
      const doneInPr = pipe?.status === "completed" && hasPr;
      if (laneLeft && !doneInPr && !selected.isActiveRepo) {
        show(
          buildRunsElsewhereCard(
            { ...selected, pipeline: pipe },
            {
              onSwitchRepo: () => onSwitchRepoPipeline(pipe),
              onStop: stopHere,
              onTriage: () => jumpToStage("triage"),
            },
          ),
        );

        return;
      }

      if (hasPr) {
        const prNum = selected.linkedPrItem?.number ?? openPrInfo(item)?.number;
        show(
          buildStageFallbackCard({
            icon: "pr",
            title: prNum ? `Built in PR #${prNum}` : "A pull request is open",
            hint: "Its checks and its review are in the next stage.",
            primaryLabel: "Review and CI",
            onPrimary: () => jumpToStage("review_ci"),
            secondaryLabel: "Triage",
            onSecondary: () => jumpToStage("triage"),
          }),
        );

        return;
      }

      show(
        buildStageFallbackCard({
          icon: "bolt",
          title: "Nothing built yet",
          hint: "Pick a lane in Triage and start it there.",
          primaryLabel: "Pick a lane",
          onPrimary: () => jumpToStage("triage"),
        }),
      );

      return;
    }

    // PR Fix stage (only reached natively for non-active-repo pipelines). One that stopped or
    // failed there was said above, with its Retry (issue #360).
    if (stage?.id === "fix") {
      const done = pipe?.status === "completed";
      const decides = pipe?.status === "needsDecision";
      const card = buildStageFallbackCard({
        icon: "bolt",
        title: !pipe
          ? "No fix yet"
          : done
            ? `The fix is done in ${selected.repoName}`
            : decides
              ? `The fix needs your decision in ${selected.repoName}`
              : `The fix runs in ${selected.repoName}`,
        hint: !pipe
          ? "Start one from Review and CI."
          : done
            ? `Pipeline ${pipe.id} is done there. Switch to that repository to see its work.`
            : decides
              ? `Pipeline ${pipe.id} stopped there for your decision. Switch to that repository to decide.`
              : `Pipeline ${pipe.id}. Switch to that repository to follow it and push its commits.`,
        primaryLabel: pipe ? `Switch to ${selected.repoName}` : "Review and CI",
        onPrimary: () => (pipe ? onSwitchRepoPipeline(pipe) : jumpToStage("review_ci")),
      });
      // What runs there is stopped in place, as an issue's Implement stage does (issue #340).
      card.acts.unshift(...stopElsewhereActs({ ...selected, pipeline: pipe }, stopHere));
      show(card);

      return;
    }

    // Issue Open PR stage (reached natively when PR is already open, cross-repo, or upcoming)
    if (stage?.id === "open_pr") {
      const prHub = selected.linkedPrItem;
      const prMeta = prHub ?? openPrInfo(item);
      if (prMeta) {
        show(
          buildStageFallbackCard({
            icon: prMeta.isDraft ? "prDraft" : "pr",
            title: prMeta.number
              ? `PR #${prMeta.number} is open${prMeta.isDraft ? ", a draft" : ""}`
              : "A pull request is open",
            hint: prHub
              ? `${prHub.headRef || "branch"} → ${prHub.baseRef || "main"} · +${prHub.additions} −${prHub.deletions} (${filesLabel(prHub.changedFiles)})`
              : "Its checks and its review are in the next stage.",
            primaryLabel: "Review and CI",
            onPrimary: () => jumpToStage("review_ci"),
            secondaryLabel: prHub ? `Open PR #${prHub.number}` : null,
            onSecondary: prHub ? () => revealItem(prHub) : null,
          }),
        );

        return;
      }

      if (endedBefore) {
        showEndedBefore();

        return;
      }

      // Only work done there is ready for its draft; work under way leads to Build below.
      const threadState = pipe?.threadState ?? null;
      if (
        pipe &&
        !selected.isActiveRepo &&
        pipe.status === "completed" &&
        threadState !== "applied" &&
        threadState !== "discarded"
      ) {
        show(
          buildStageFallbackCard({
            icon: "pr",
            title: `Ready for a pull request in ${selected.repoName}`,
            hint: `Pipeline ${pipe.id} is done. Switch to that repository to open its draft.`,
            primaryLabel: `Switch to ${selected.repoName}`,
            onPrimary: () => onSwitchRepoPipeline(pipe),
          }),
        );

        return;
      }

      show(
        buildStageFallbackCard({
          icon: "pr",
          title: "No pull request yet",
          hint: "When the work is done, its draft is opened from here.",
          primaryLabel: laneLeft ? "See the work" : "Pick a lane",
          onPrimary: () => jumpToStage(laneLeft ? "implement" : "triage"),
        }),
      );

      return;
    }

    // Review & CI stage (native PR Readiness + CI Checks + Launch controls when no embedded run)
    if (stage?.id === "review_ci") {
      const prHub = selected.kind === "pr" ? item : selected.linkedPrItem;
      if (selected.kind !== "pr" && itemHasPr(selected)) {
        const canWork = Boolean(
          availableEmbeddedKeyForStage(selected, stage, { localPipelineIds }),
        );
        const can = reviewStageActions(selected, stage, lane, onFixCi, settingsView, canWork);
        show(buildReviewStage(selected, stage, can));

        return;
      }

      if (!prHub) {
        show(
          buildStageFallbackCard({
            icon: "shieldCheck",
            title: "Nothing to review yet",
            hint: "Checks and reviews show here once a pull request is open.",
            primaryLabel: "Pick a lane",
            onPrimary: () => jumpToStage("triage"),
          }),
        );

        return;
      }

      const prPipe = pipe;
      const prActive = isPipelineActive(prPipe);
      const readiness = buildPrReadiness(prHub, {
        activePipe: prActive,
        lane,
        launching: ui.launching,
        onFixCi: quickFix,
        onMarkReady: markHubPrReady,
        standing: stage.review,
        next: stage.next,
      });
      const options = { onJumpToStage: jumpToStage, isActiveRepo: selected.isActiveRepo };
      const launch = launchActs(prHub, prPipe, prActive, lane, options);

      // Mark ready leads when the stage's headline says so: the launch then stands by it.
      const lead = readiness.acts.find(
        (act) => act.classList.contains("mark-ready") && act.classList.contains("dock-main"),
      );
      if (lead) {
        for (const act of launch) act.classList.remove("is-main", "dock-main", "tone-cyan");
      }

      show({
        nodes: [
          ...readiness.nodes,
          ...buildLaunchWorkbenchSections(prHub, prPipe, prActive, lane, settingsView, options),
        ],
        acts: [...readiness.acts.filter((act) => act !== lead), ...launch, ...(lead ? [lead] : [])],
      });

      return;
    }

    // Merge stage (Merge Readiness Checklist)
    if (stage?.id === "merge") {
      const mergeKey = availableEmbeddedKeyForStage(selected, stage, { localPipelineIds });
      show(
        buildMergeChecklistStage(selected, {
          launching: ui.launching,
          canOpenEmbedded: Boolean(mergeKey),
          merge: stageMerge(selected, mergeKey),
          onMarkReady: markHubPrReady,
          onReview: () => jumpToStage("review_ci"),
          onFixConflicts: (prHub) => {
            void resolveConflictsOf(prHub, lane);
          },
          onOpenEmbeddedControls: () => {
            ui.mergeSubModeByItem.set(selected.id, "embedded");
            render();
          },
          onSwitchRepo: () => onSwitchRepoPipeline(pipe),
        }),
      );

      return;
    }

    // Triage: how much care it needs, then what there is to know, behind an icon each.
    const options = { onJumpToStage: jumpToStage, isActiveRepo: selected.isActiveRepo };
    const readiness = buildPrReadiness(item, {
      activePipe,
      lane,
      launching: ui.launching,
      onFixCi: quickFix,
      onMarkReady: markHubPrReady,
      standing: reviewStandingOf(selected),
    });
    const last = buildLastRun(item, pipe, activePipe, { selected, ...options });
    show({
      nodes: [
        ...readiness.nodes.slice(0, 1),
        ...(last ? [last] : []),
        ...buildLaunchWorkbenchSections(item, pipe, activePipe, lane, settingsView, options),
        ...peekRow(triagePeeks(item, pipe, activePipe, tone), ui.triagePeek, (key) => {
          ui.triagePeek = key;
          ui.wbDigest = null;
          render();
        }),
      ],
      acts: [...readiness.acts, ...launchActs(item, pipe, activePipe, lane, options)],
    });
  }

  // What the Review stage `stage` of issue `selected` can do (`buildReviewStage`). The thread
  // that built the issue speaks for the pull request only when that is the one it opened: the
  // Hub links an issue to any pull request that names it. A review by the settings' reviewers
  // needs them, and that work here, done and still at hand; otherwise the review is started
  // from the pull request's own item, in a lane. `canWork` is whether the stage has a Work side.
  function reviewStageActions(selected, stage, lane, onFixCi, settingsView, canWork) {
    const jump = (stageId) => () => selectStageForItem(selected.id, stageId);
    const prHub = selected.linkedPrItem ?? null;
    const pipe = selected.pipeline ?? null;
    const thread = selected.thread ?? null;
    const runsMain = getRunsMain?.() ?? null;
    const opened = Number(prNumberOf(thread?.pullRequest?.url)) || null;
    const ownPr = !prHub || opened === prHub.number;
    const here =
      ownPr && selected.isActiveRepo && pipe?.id && !pipe.runsElsewhere && thread?.id === pipe.id;
    const atHand = here && thread.mode !== "read" && ["open", "evicted"].includes(thread.state);
    const reviewers = settingsView?.settings?.reviewers ?? [];
    const canReview =
      atHand &&
      reviewers.length > 0 &&
      pipe.status === "completed" &&
      pipe.implementRunId &&
      runsMain?.startReview;
    const hasReview = Boolean(selected.postFixReview);
    const showWork = (key) => {
      ui.reviewSubModeByItem.set(selected.id, "embedded");
      render();
      if (key) getRunsMain?.()?.selectKey?.(key);
    };
    const markThreadReady = (button) => {
      button.disabled = true;
      void runsMain.markThreadReady(thread.id).finally(() => {
        ui.wbDigest = null;
        render();
      });
    };

    // Starting holds until the review shows as running: the request returns before its run
    // is known here, and a second click would start a second review.
    if (ui.reviewStarting === selected.id && stage?.review?.state === "live") {
      ui.reviewStarting = null;
    }

    const startedOrNot = () => {
      if (ui.reviewStarting !== selected.id) return;

      ui.reviewStarting = null;
      ui.wbDigest = null;
      render();
    };

    return {
      lane,
      launching: ui.launching,
      starting: ui.reviewStarting === selected.id,
      onFixCi,
      onMarkReady: prHub
        ? (button) => markHubPrReady(prHub, button)
        : atHand && runsMain?.markThreadReady
          ? markThreadReady
          : null,
      onReview: canReview
        ? () => {
            if (ui.reviewStarting) return;

            ui.reviewStarting = selected.id;
            render();
            void Promise.resolve(runsMain.startReview(pipe.id)).then(
              () => setTimeout(startedOrNot, REVIEW_START_WAIT_MS),
              startedOrNot,
            );
          }
        : null,
      onOpenReview: here && hasReview ? () => showWork(`thread:${pipe.id}:review`) : null,
      // Its Review stage is where a review of it starts, whatever stage it is at (#246).
      onReviewPr: prHub ? () => revealItem(prHub, "review_ci") : null,
      onChanges:
        here && pipe.implementRunId && runsMain?.showChangesOf
          ? () => runsMain.showChangesOf(pipe.id)
          : null,
      onOpenPr: prHub ? () => revealItem(prHub) : null,
      onOpenWork: canWork ? () => showWork(null) : null,
      onMerge: stage?.next === "merge" ? jump("merge") : null,
    };
  }

  // The dock under one item: where else it is, the way to anything, and `acts`, the stage's own
  // actions, the main one last.
  function fillItemDock(dock, selected, acts) {
    const tools = el("div", "dock-tools");
    tools.append(...itemLinks(selected));
    const right = el("div", "dock-acts");
    right.append(...acts);
    dock.replaceChildren(tools, paletteButton(), right);
    dock.hidden = false;
  }

  // Where else an item is: its repository in Code, and itself on GitHub.
  function itemLinks(selected) {
    const links = [];
    const item = selected.hubItem;
    if (selected.repoPath && openRepo) {
      const repo = (ui.data?.repos ?? []).find((each) => each.path === selected.repoPath);
      const label = `Open ${selected.repoName || "the project"} in Code`;
      const code = iconButton("code", label, () => openRepo(selected.repoPath));
      code.disabled = repo ? !repo.exists : false;
      links.push(code);
    }

    const url = webUrl(item?.url);
    if (url) {
      const link = el("a", "icon-button");
      link.href = url;
      link.rel = "noopener noreferrer";
      link.title = "Open on GitHub";
      link.setAttribute("aria-label", "Open on GitHub");
      link.append(uiIcon("externalLink"));
      links.push(link);
    }

    return links;
  }

  return { renderNativeStageWorkbench, itemLinks };
}
