// What the stage shown of an item draws when neither the Work nor the Plan view is mounted in it:
// its cards, and the dock under them with what can be done there.

import { demote, iconButton, mainPill, peekRow } from "./cockpit-parts.js";
import {
  availableEmbeddedKeyForStage,
  endedBeforeElsewhere,
  endedElsewhere,
  itemHasPr,
  reviewStageOf,
  reviewStandingOf,
} from "./hub-stages.js";
import { buildMergeChecklistStage } from "./hub-merge-stage.js";
import {
  buildPlanBridgeStage,
  buildRunsElsewhereCard,
  buildStageFallbackCard,
  buildEndedBeforeCard,
  buildEndedElsewhereCard,
  buildWaitsElsewhereCard,
  decisionBanner,
  stopElsewhereActs,
} from "./hub-stage-cards.js";
import { buildPrReadiness, buildReviewStage } from "./hub-review-stage.js";
import { el, webUrl } from "./dom.js";
import { prBriefs } from "./pr-brief.js";
import { uiIcon } from "./ui-icons.js";
import { written } from "./unseen.js";
import { closedWords, filesLabel, PRIORITY_META, issueHasOpenPr, openPrInfo } from "./hub.js";
import { runToShowOf } from "./hub-model-pipelines.js";
import { autopilotAsksWhy, isPipelineActive, prNumberOf } from "./runs-overview.js";
import { isItemLaneDiscarded } from "./pipeline-rules.js";

// How long Review stays "Starting…" after its request returned, for the review to show as
// running: after that it can be asked for again.
const REVIEW_START_WAIT_MS = 8000;

// What a pull request's Fix stage says of pipeline `pipe`, the fix, in repository `repoName`.
function fixSay(pipe, repoName) {
  if (!pipe) return { title: "No fix yet", hint: "Start one from Review and CI." };

  if (pipe.status === "completed") {
    return {
      title: `The fix is done in ${repoName}`,
      hint: `Pipeline ${pipe.id} is done there. Switch to that repository to see its work.`,
    };
  }

  if (pipe.status === "needsDecision") {
    return {
      title: `The fix needs your decision in ${repoName}`,
      hint: `Pipeline ${pipe.id} stopped there for your decision. Switch to that repository to decide.`,
    };
  }

  return {
    title: `The fix runs in ${repoName}`,
    hint: `Pipeline ${pipe.id}. Switch to that repository to follow it and push its commits.`,
  };
}

// The stages of an issue where an agent works on its code before a pull request is open.
const LANE_WORK = new Set(["implement", "open_pr"]);

export function stagePages({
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
  linkedOpenIssuesForPr,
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
  const { triagePeeks, factsOf, buildLastRun } = triage;
  const { briefParts, isUnposted } = prBriefs({
    ui,
    reEvaluate: lanes.reEvaluate,
    factsOf,
    issuesOf: linkedOpenIssuesForPr,
    openIssue: revealItem,
    redraw,
  });
  const { buildLaunchWorkbenchSections, launchActs } = launch;

  // What a Merge of pull request `prItem` asks first in place of "Confirm merge", or null: its
  // page goes with the merge, and what the engineer wrote on it.
  const mergeQuestion = (prItem) =>
    prItem?.kind === "pullRequest" && isUnposted(prItem)
      ? "Your review is not posted · merge"
      : null;

  // Draws `stage` of item `selected`, and its actions in the dock: Next with none.
  function renderStagePage(dom, selected, stage, settingsView, localPipelineIds) {
    const { nodes, acts } = stagePage(selected, stage, settingsView, localPipelineIds);
    const inner = el("div", "hub-stage-wb-inner");
    inner.append(...nodes);
    dom.wbScroll.replaceChildren(inner);
    fillItemDock(dom.wbFooter, selected, acts.length > 0 ? acts : [nextButton()]);
  }

  // What the reviewer of pull request `prItem`, the one of `selected`, is told (pr-brief.js).
  function briefOfPull(prItem, selected) {
    if (prItem?.kind !== "pullRequest") return { head: [], rest: [] };

    const { reviewed, review, next } = reviewStageOf(selected) ?? {};

    return briefParts(prItem, {
      reviewed: Boolean(reviewed),
      // One that found something before the last commits asks for another by `next` alone.
      isContested: review?.state === "open" || ["review", "fix"].includes(next),
      isBusy: isPipelineActive(prItem.pipeline),
      within: selected.hubItem,
      // Of a repository that is not open, only the pipeline the Hub names is known.
      review: selected.foundReview ?? prItem.pipeline,
    });
  }

  // What `stage` of `selected` shows and can do, `{ nodes, acts }`, as every function here that
  // draws one returns it.
  function stagePage(selected, stage, settingsView, localPipelineIds) {
    const item = selected.hubItem;
    if (!item) {
      return buildStageFallbackCard({
        title: stage?.title || selected.title,
        hint: stage?.headline || "No inline details available for this item.",
      });
    }

    const pipe = selected.pipeline ?? item.pipeline ?? null;
    const at = {
      selected,
      stage,
      settingsView,
      localPipelineIds,
      item,
      pipe,
      // The item with the pipeline its cards speak of.
      work: { ...selected, pipeline: pipe },
      lane: ui.chosenLane ?? item.recommendedLane,
      jump: (stageId) => selectStageForItem(selected.id, stageId),
      switchRepo: () => {
        if (!pipe) return;

        goToPipeline(selected.repoPath, pipe.id, runToShowOf(pipe));
      },
      stop: (runId) => void stopElsewhere(selected, runId),
    };

    // A run of another repository's pipeline waits for an answer, which only that
    // repository's page can give (issue #270).
    if (!selected.isActiveRepo && pipe?.waiting && stage?.state === "attention") {
      return waitsPage(at);
    }

    // Another repository's pipeline stopped or failed at this stage: nothing runs there, and it
    // is retried in place (issue #337).
    if (pipe && endedElsewhere(at.work, stage)) {
      return buildEndedElsewhereCard(at.work, {
        onRetry: () => void retryElsewhere(selected, pipe),
        onSwitchRepo: at.switchRepo,
        onTriage: () => at.jump("triage"),
      });
    }

    const page = {
      plan: planPage,
      implement: implementPage,
      fix: fixPage,
      open_pr: openPrPage,
      review_ci: reviewPage,
      merge: mergePage,
    }[stage?.id];

    return (page ?? triagePage)(at);
  }

  function waitsPage({ selected, pipe, work, stop }) {
    const { repoPath, repoName } = selected;
    const { runId } = pipe.waiting;
    const answer = answerElsewhere({
      kind: "request",
      repoPath,
      repoName,
      pipelineId: pipe.id,
      runId,
    });

    return buildWaitsElsewhereCard(
      work,
      () => goToPipeline(repoPath, pipe.id, runId),
      answer,
      stop,
    );
  }

  // An issue's Plan stage.
  function planPage({ selected, item, pipe, switchRepo, stop }) {
    const { repoPath, repoName, isActiveRepo } = selected;

    return buildPlanBridgeStage(selected, {
      hasOpenPr: issueHasOpenPr(item),
      onPlanIssue,
      onSwitchRepo: switchRepo,
      onReviewGate:
        pipe && !isActiveRepo
          ? answerElsewhere({ kind: "gate", repoPath, repoName, pipelineId: pipe.id })
          : null,
      onStop: stop,
    });
  }

  // Another repository's lane stopped or failed at a stage before this one: nothing reached
  // it, and the way back is to that stage, where Retry is (issue #359). Null when none did.
  function endedBeforePage({ selected, stage, pipe, work, jump }) {
    const ended = pipe && endedBeforeElsewhere(work, stage);
    if (!ended) return null;

    return buildEndedBeforeCard(work, stage, ended, {
      // Plan opens on the lane's side, where its Retry is, not on an attached plan.
      onJump: (id) => {
        if (id === "plan") ui.planSubModeByItem.set(selected.id, "gate");
        jump(id);
      },
    });
  }

  // Whether the lane of an item left anything: discarded, it did not, and its issue reads as
  // never started (#336).
  const laneLeft = ({ pipe, work }) => Boolean(pipe) && !isItemLaneDiscarded(work);

  // An issue's Implement stage (only reached natively when no active-repo pipeline is mounted).
  function implementPage(at) {
    const { selected, item, pipe, work, jump } = at;
    const endedBefore = endedBeforePage(at);
    if (endedBefore) return endedBefore;

    // A lane done there whose pull request is open is said by the pull request, below.
    const hasPr = Boolean(selected.linkedPrItem) || issueHasOpenPr(item);
    const doneInPr = pipe?.status === "completed" && hasPr;
    if (laneLeft(at) && !doneInPr && !selected.isActiveRepo) {
      return buildRunsElsewhereCard(work, {
        onSwitchRepo: at.switchRepo,
        onStop: at.stop,
        onTriage: () => jump("triage"),
      });
    }

    if (hasPr) {
      const number = selected.linkedPrItem?.number ?? openPrInfo(item)?.number;

      return buildStageFallbackCard({
        icon: "pr",
        title: number ? `Built in PR #${number}` : "A pull request is open",
        hint: "Its checks and its review are in the next stage.",
        primaryLabel: "Review and CI",
        primaryTone: "review",
        onPrimary: () => jump("review_ci"),
        secondaryLabel: "Triage",
        onSecondary: () => jump("triage"),
      });
    }

    return buildStageFallbackCard({
      icon: "bolt",
      title: "Nothing built yet",
      hint: "Pick a lane in Triage and start it there.",
      primaryLabel: "Pick a lane",
      primaryTone: "run",
      onPrimary: () => jump("triage"),
    });
  }

  // A pull request's Fix stage (only reached natively for non-active-repo pipelines). One that
  // stopped or failed there was said before, with its Retry (issue #360).
  function fixPage({ selected, pipe, work, jump, switchRepo, stop }) {
    const card = buildStageFallbackCard({
      icon: "bolt",
      ...fixSay(pipe, selected.repoName),
      primaryLabel: pipe ? `Switch to ${selected.repoName}` : "Review and CI",
      primaryTone: pipe ? null : "review",
      onPrimary: pipe ? switchRepo : () => jump("review_ci"),
    });
    card.nodes.push(...decisionBanner(pipe));
    // What runs there is stopped in place, as an issue's Implement stage does (issue #340).
    card.acts.unshift(...stopElsewhereActs(work, stop));

    return card;
  }

  // An issue's Open PR stage (reached natively when PR is already open, cross-repo, or upcoming).
  // An open pull request, which another may have opened, shows even after a lane that ended.
  function openPrPage(at) {
    const { selected, item, pipe, jump } = at;
    const prHub = selected.linkedPrItem;
    const pr = prHub ?? openPrInfo(item);
    // Kept as it ended: it has no page of its own to open any more.
    const isOver = Boolean(prHub?.endedAs);
    const state = `is open${pr?.isDraft ? ", a draft" : ""}`;
    if (pr) {
      return buildStageFallbackCard({
        icon: pr.isDraft ? "prDraft" : "pr",
        title: pr.number
          ? `PR #${pr.number} ${isOver ? `· ${closedWords(prHub)}` : state}`
          : "A pull request is open",
        hint: prHub
          ? `${written(`${prHub.headRef || "branch"} → ${prHub.baseRef || "main"}`)} · +${prHub.additions} −${prHub.deletions} (${filesLabel(prHub.changedFiles)})`
          : "Its checks and its review are in the next stage.",
        primaryLabel: "Review and CI",
        primaryTone: "review",
        onPrimary: () => jump("review_ci"),
        secondaryLabel: prHub && !isOver ? `Open PR #${prHub.number}` : null,
        onSecondary: prHub ? () => revealItem(prHub) : null,
      });
    }

    const endedBefore = endedBeforePage(at);
    if (endedBefore) return endedBefore;

    // Only work done there is ready for its draft; work under way leads to Build below.
    const doneThere = !selected.isActiveRepo && pipe?.status === "completed";
    const asks = autopilotAsksWhy(pipe);
    if (doneThere && !["applied", "discarded"].includes(pipe.threadState)) {
      return buildStageFallbackCard({
        icon: "pr",
        tone: asks ? "you" : "rest",
        title: asks
          ? "Autopilot stopped to ask you"
          : `Ready for a pull request in ${selected.repoName}`,
        sub: asks ? `${asks[0].toUpperCase()}${asks.slice(1)}.` : null,
        hint: `Pipeline ${pipe.id} is done. Switch to that repository to open its draft.`,
        primaryLabel: `Switch to ${selected.repoName}`,
        onPrimary: at.switchRepo,
      });
    }

    const left = laneLeft(at);

    return buildStageFallbackCard({
      icon: "pr",
      title: "No pull request yet",
      hint: "When the work is done, its draft is opened from here.",
      primaryLabel: left ? "See the work" : "Pick a lane",
      primaryTone: "run",
      onPrimary: () => jump(left ? "implement" : "triage"),
    });
  }

  // Starts `fix` (`prQuickFixAction`, hub.js) of the pull request `prItem`.
  function startFix(prItem, lane, fix) {
    if (fix.resolveConflicts) {
      void resolveConflictsOf(prItem, lane);

      return;
    }

    void startSelected(prItem, lane, fix.extraInstructions, {
      writablePr: true,
      resolveConflicts: false,
    });
  }

  // How ready the pull request `item` is; `more` says where its review stands.
  function readinessOf(item, { selected, pipe, lane }, more) {
    if (item.endedAs) return { nodes: [], acts: [] };

    return buildPrReadiness(item, {
      activePipe: isPipelineActive(pipe) || selected.isAnswered,
      lane,
      launching: ui.launching,
      // In Fix mode the main button is that fix already.
      onFixCi: ui.prMode === "fix" ? null : startFix,
      onMarkReady: markHubPrReady,
      ...more,
    });
  }

  // The Review and CI stage: an issue's says how the review of its pull request stands, a pull
  // request's own is where a review of it starts.
  function reviewPage(at) {
    const { selected, stage, localPipelineIds, item, pipe, lane, settingsView, jump } = at;
    if (selected.kind !== "pr" && itemHasPr(selected)) {
      const canWork = Boolean(availableEmbeddedKeyForStage(selected, stage, { localPipelineIds }));

      const page = buildReviewStage(selected, stage, reviewStageActions(at, canWork));
      const brief = briefOfPull(selected.linkedPrItem, selected);

      return { ...page, nodes: [...page.nodes, ...brief.head, ...brief.rest] };
    }

    const prHub = selected.kind === "pr" ? item : selected.linkedPrItem;
    if (!prHub) {
      let [primaryLabel, primaryTone, to] = ["Pick a lane", "run", "triage"];
      if (laneLeft(at)) {
        const isDone = pipe.status === "completed";
        [primaryLabel, primaryTone, to] = isDone
          ? ["Open PR", "code", "open_pr"]
          : ["See the work", "run", "implement"];
      }

      return buildStageFallbackCard({
        icon: "shieldCheck",
        title: "Nothing to review yet",
        hint: "Checks and reviews show here once a pull request is open.",
        primaryLabel,
        primaryTone,
        onPrimary: () => jump(to),
      });
    }

    const active = isPipelineActive(pipe) || selected.isAnswered;
    const readiness = readinessOf(prHub, at, {
      standing: stage.review,
      reviewed: stage.reviewed,
      next: stage.next,
    });
    const options = { onJumpToStage: jump, isActiveRepo: selected.isActiveRepo };
    const starts = launchActs(prHub, pipe, active, lane, options);

    // Mark ready leads when the stage's headline says so: the launch then stands by it.
    const lead = readiness.acts.find(
      (act) => act.classList.contains("mark-ready") && act.classList.contains("dock-main"),
    );
    // A finished fix is pushed before another starts, though failing checks open the page on Fix.
    const picksFix = ui.prMode === "fix" && stage.next !== "push";
    const there = active || lead || picksFix ? null : reviewThere(at);
    if (lead || there) {
      for (const act of starts) demote(act);
    }

    const brief = briefOfPull(prHub, selected);
    const [lights, ...checks] = readiness.nodes;

    // What the reviewer reads comes first; the checks before it only while they hold it up.
    const checksHold = ["fix-ci", "checks", "wait"].includes(stage.next);

    return {
      nodes: [
        ...(lights ? [lights] : []),
        ...(checksHold ? checks : []),
        ...brief.head,
        ...brief.rest,
        // A fix asks on its own stage, and the open project's review on its page.
        ...(selected.isActiveRepo || pipe?.writablePr ? [] : decisionBanner(pipe)),
        ...buildLaunchWorkbenchSections(prHub, pipe, active, lane, settingsView, options),
        ...(checksHold ? [] : checks),
      ],
      acts: [
        ...readiness.acts.filter((act) => act !== lead),
        ...starts,
        ...[lead ?? there].filter(Boolean),
      ],
    };
  }

  // What leads the Review stage of another repository's pull request while its own pipeline waits
  // for the engineer: only that repository's page posts what a review found. Null when
  // nothing there waits.
  function reviewThere({ selected, stage, pipe }) {
    const why = {
      submit: "choose what of the review to post",
      respond: "answer it",
      push: "push its commits",
    }[stage.next];
    if (selected.isActiveRepo || !pipe?.id || !why) return null;

    const { repoPath, repoName } = selected;
    const go = mainPill(`Switch to ${repoName}`, "arrowRight", () =>
      goToPipeline(repoPath, pipe.id, null),
    );
    go.title = `Pipeline ${pipe.id} is there. Switch to that repository to ${why}.`;

    return go;
  }

  // The Merge stage: what is still to do before the merge, and the merge.
  function mergePage({ selected, stage, localPipelineIds, lane, jump, switchRepo }) {
    const mergeKey = availableEmbeddedKeyForStage(selected, stage, { localPipelineIds });

    const prItem = selected.kind === "pr" ? selected.hubItem : selected.linkedPrItem;
    const brief = briefOfPull(prItem, selected);
    const page = buildMergeChecklistStage(selected, {
      launching: ui.launching,
      canOpenEmbedded: Boolean(mergeKey),
      merge: stageMerge(selected, mergeKey),
      mergeQuestion: () => mergeQuestion(prItem),
      onMarkReady: markHubPrReady,
      onReview: () => jump("review_ci"),
      onFixConflicts: (prHub) => void resolveConflictsOf(prHub, lane),
      onOpenEmbeddedControls: () => {
        ui.mergeSubModeByItem.set(selected.id, "embedded");
        render();
      },
      onSwitchRepo: switchRepo,
    });

    return { ...page, nodes: [...page.nodes, ...brief.head, ...brief.rest] };
  }

  // What leads the first stage while finished work waits there to be used: an issue's to be opened
  // as a pull request, a review to be posted. Work an agent still changes, a follow-up or a review
  // of it, or asks about, is led to instead. Null when nothing waits, or a fix was picked.
  function resultAct({ selected, item, pipe, jump }) {
    if (item.kind === "issue") {
      const stages = selected.timeline?.stages ?? [];
      const isDone = pipe?.status === "completed";
      const work = stages.find(
        ({ id, state }) =>
          isDone &&
          LANE_WORK.has(id) &&
          (state === "active" || (id === "implement" && state === "attention")),
      );
      if (work) return mainPill("See the work", "activity", () => jump(work.id), "run");

      // Failed is the review before the pull request: the work itself is done.
      const opens = ["attention", "failed"];
      const waits =
        isDone && stages.some((each) => each.id === "open_pr" && opens.includes(each.state));

      return waits ? mainPill("Open PR", "pr", () => jump("open_pr"), "code") : null;
    }

    if (ui.prMode === "fix" || reviewStageOf(selected)?.next !== "submit") return null;

    const toReview = () => {
      // Its Checks side, when that was looked at last, posts nothing.
      if (selected.isActiveRepo) ui.reviewSubModeByItem.set(selected.id, "embedded");
      jump("review_ci");
    };

    return mainPill("Submit review", "shieldCheck", toReview, "review");
  }

  // Triage: how much care it needs, then what there is to know, behind an icon each.
  function triagePage(at) {
    const { selected, item, pipe, lane, settingsView, jump } = at;
    const active = isPipelineActive(pipe) || selected.isAnswered;
    const { tone } = PRIORITY_META[item.priority] ?? PRIORITY_META.P2;
    const options = { onJumpToStage: jump, isActiveRepo: selected.isActiveRepo };
    const readiness = readinessOf(item, at, {
      standing: reviewStandingOf(selected),
      reviewed: reviewStageOf(selected)?.reviewed,
    });
    const last = buildLastRun(item, pipe, active, { selected, ...options });
    const brief = briefOfPull(item, selected);

    return {
      nodes: [
        ...readiness.nodes.slice(0, 1),
        ...brief.head,
        ...(last ? [last] : []),
        ...buildLaunchWorkbenchSections(item, pipe, active, lane, settingsView, options),
        ...brief.rest,
        ...peekRow(triagePeeks(item, pipe, active, tone), ui.triagePeek, (key) => {
          ui.triagePeek = key;
          redraw();
        }),
      ],
      acts: [
        ...readiness.acts,
        ...launchActs(item, pipe, active, lane, { ...options, result: resultAct(at) }),
      ],
    };
  }

  // Draws the stage again though nothing its digest holds has changed.
  function redraw() {
    ui.wbDigest = null;
    render();
  }

  // What the Review stage of an issue can do (`buildReviewStage`). The thread that built the
  // issue speaks for the pull request only when that is the one it opened: the Hub links an
  // issue to any pull request that names it. A review by the settings' reviewers needs them,
  // and that work here, done and still at hand; otherwise the review is started from the pull
  // request's own item, in a lane. `canWork` is whether the stage has a Work side.
  function reviewStageActions({ selected, stage, lane, settingsView, jump }, canWork) {
    const prHub = selected.linkedPrItem ?? null;
    // The item's own, not the one the Hub read with it (`at.pipe`).
    const pipe = selected.pipeline ?? null;
    const thread = selected.thread ?? null;
    const runsMain = getRunsMain();
    const opened = Number(prNumberOf(thread?.pullRequest?.url)) || null;
    const ownPr = !prHub || opened === prHub.number;
    const here =
      ownPr && selected.isActiveRepo && pipe?.id && !pipe.runsElsewhere && thread?.id === pipe.id;
    const atHand = here && thread.mode !== "read" && ["open", "evicted"].includes(thread.state);
    const canReview =
      atHand &&
      settingsView?.settings?.reviewers?.length > 0 &&
      pipe.status === "completed" &&
      pipe.implementRunId;
    const showWork = (key) => {
      ui.reviewSubModeByItem.set(selected.id, "embedded");
      render();
      if (key) runsMain.selectKey(key);
    };
    const markThreadReady = (button) => {
      button.disabled = true;
      void runsMain.markThreadReady(thread.id).finally(redraw);
    };

    // Starting holds until the review shows as running: the request returns before its run
    // is known here, and a second click would start a second review.
    if (ui.reviewStarting === selected.id && stage?.review?.state === "live") {
      ui.reviewStarting = null;
    }

    const startedOrNot = () => {
      if (ui.reviewStarting !== selected.id) return;

      ui.reviewStarting = null;
      redraw();
    };
    const startReview = () => {
      if (ui.reviewStarting) return;

      ui.reviewStarting = selected.id;
      render();
      void Promise.resolve(runsMain.startReview(pipe.id)).then(
        () => setTimeout(startedOrNot, REVIEW_START_WAIT_MS),
        startedOrNot,
      );
    };

    let onMarkReady = atHand ? markThreadReady : null;
    if (prHub) onMarkReady = (button) => markHubPrReady(prHub, button);

    return {
      lane,
      launching: ui.launching,
      starting: ui.reviewStarting === selected.id,
      onFixCi: startFix,
      onMarkReady,
      onReview: canReview ? startReview : null,
      onOpenReview:
        here && selected.postFixReview ? () => showWork(`thread:${pipe.id}:review`) : null,
      // Its Review stage is where a review of it starts, whatever stage it is at (#246).
      onReviewPr: prHub ? () => revealItem(prHub, "review_ci") : null,
      onChanges: here && pipe.implementRunId ? () => runsMain.showChangesOf(pipe.id) : null,
      onOpenPr: prHub ? () => revealItem(prHub) : null,
      onOpenWork: canWork ? () => showWork(null) : null,
      onMerge: stage?.next === "merge" ? () => jump("merge") : null,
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
    if (selected.repoPath) {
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

  return { renderStagePage, itemLinks, mergeQuestion };
}
