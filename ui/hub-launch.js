// Starting the work of an item: its lanes as cards, who does what in the one chosen, and the dock's
// actions; or the pipeline under way, or the pull request that is already open.

import { hero, holdButton, iconButton, pill } from "./cockpit-parts.js";
import { blockerOf } from "./blocked.js";
import { stopElsewhereActs } from "./hub-stage-cards.js";
import { el, plainButton, webUrl } from "./dom.js";
import { confirmOf } from "./confirm-keys.js";
import { agentLogoIcon, uiIcon } from "./ui-icons.js";
import {
  LANES,
  closedWords,
  laneLabel,
  laneSummary,
  openPrInfo,
  prQuickFixAction,
  resetCustomLane,
  reviewAuthorNote,
  selectLaneOption,
  switchPrMode,
} from "./hub.js";
import { effortSelect, modelSelect, picker, selectBox, toggleSwitch } from "./settings-controls.js";
import { stageWord } from "./effort.js";
import { issueStageOfPipeline, prStageOfPipeline } from "./pipeline-rules.js";
import { hasPlanJudge } from "./hub-lane.js";

// How many of a lane's three dots are lit (`.lane-size` in cockpit.css); a lane the engineer
// puts together has no size of its own.
const LANE_SIZE = { easy: 1, middle: 2, hard: 3 };

const LANE_SAYS = {
  issue: {
    easy: "One agent",
    middle: "One builds, one reviews",
    hard: "Plan first, two reviews",
    custom: "Your own team",
  },
  pullRequest: {
    easy: "One reviewer",
    middle: "A second opinion",
    hard: "Two audits and a judge",
    custom: "Your own team",
  },
};

// Whether `item` is open no more on GitHub, where nothing new starts: a pull request takes no push
// or review then, and an issue is reopened first. What was done on it stays on its stages.
export const isOver = (item) => Boolean(item.endedAs || item.closedOnGitHub);

export function launchParts({
  ui,
  models,
  openSettings,
  onPlanIssue,
  findPlanForIssue,
  goToActive,
  goToPipeline,
  stopElsewhere,
  revealItem,
  discardGate,
  render,
  lanes,
}) {
  const {
    applyLaneState,
    retryFailedPreview,
    activeStages,
    editStage,
    startSelected,
    resolveConflictsOf,
  } = lanes;

  // Who runs a stage, in the words of a tooltip: its agent, model, and effort when one is named.
  const stageWho = (stage, level) =>
    [stage.agent, stage.model || "default model", level].filter(Boolean).join(", ");

  // The steps of a lane as icons, for its card.
  function lanePath(lane, kind) {
    if (lane === "custom") return ["sliders"];

    const check = "shieldCheck";
    if (kind === "pullRequest") {
      return { easy: [check], middle: [check, check], hard: [check, check, "scale"] }[lane];
    }

    const hard = ["plan", "scale", "bolt", check, check, "scale"];

    return { easy: ["bolt"], middle: ["bolt", check, "scale"], hard }[lane];
  }

  // What the page of `item` shows of starting its work: the pipeline under way, the pull request
  // that is already open, or the lanes to choose from.
  function buildLaunchWorkbenchSections(item, pipe, activePipe, lane, settingsView, options) {
    if (activePipe) return underWay(item, pipe, options);

    if (isOver(item)) {
      const isPull = item.kind === "pullRequest";
      const icon = !isPull ? "issue" : item.endedAs === "merged" ? "gitMerge" : "pr";
      const title = `${isPull ? "PR" : "Issue"} #${item.number}`;

      return [hero({ tone: "rest", icon, title, sub: closedWords(item) })];
    }

    const pr = openPrInfo(item);

    return [pr ? openPrCard(pr) : lanePicker(item, lane, settingsView)];
  }

  function underWay(item, pipe, { onJumpToStage, isActiveRepo }) {
    const current = pipe.stages?.[pipe.currentStage];
    const waits = pipe.status === "awaitingGate";
    const end = [];
    if (waits) {
      const discardKey = `${item.repoPath}\n${pipe.id}`;
      const discard = () => {
        ui.discarding.add(discardKey);
        render();
        void discardGate(item, pipe).then((ok) => {
          ui.discarding.delete(discardKey);
          if (!ok) render();
        });
      };
      end.push(
        holdButton("trash", "Discard the plan", discard, {
          key: `discard-gate:${pipe.id}`,
          disabled: ui.discarding.has(discardKey),
          // Armed by the repository and the plan, and a double click is not two, as at the
          // open project's gate.
          ...confirmOf.gateDiscard(item.repoPath, pipe.id, {
            plan: pipe.stages?.find((stage) => stage.kind === "plan")?.runId,
          }),
        }),
      );
    }

    const jump = (kind) => {
      if (item.kind === "pullRequest") return prStageOfPipeline(pipe);
      return kind === "plan" || kind === "planJudge" ? "plan" : "implement";
    };
    const stages = el("div", "runs-stage-stepper");
    for (const stage of pipe.stages ?? []) {
      const toneName = { completed: "done", running: "work", failed: "fail" }[stage.status];
      const button = pill(stage.label, () => {
        if (isActiveRepo && onJumpToStage) onJumpToStage(jump(stage.kind));
        else goToPipeline(item.repoPath, pipe.id, stage.runId);
      });
      button.classList.add(`tone-${toneName ?? "rest"}`);
      button.disabled = !stage.runId;
      button.title = `${stage.label}: ${stageWho(stage, stage.effortRan?.level)}, ${stage.status}`;
      button.setAttribute("aria-label", `${stage.label}, ${stage.status}`);
      const logo = agentLogoIcon(stage.agent);
      if (logo) button.prepend(logo);
      stages.append(button);
    }

    return [
      hero({
        tone: waits ? "you" : "work",
        icon: waits ? "plan" : "bolt",
        agent: current?.agent,
        title: waits ? "The plan waits for you" : (current?.label ?? "Starting"),
        sub: [`${laneLabel(pipe.lane)} lane`, pipe.id],
        end,
        busy: !waits,
      }),
      stages,
    ];
  }

  function openPrCard(issuePr) {
    const name = issuePr.number ? `PR #${issuePr.number}` : "A pull request";

    return hero({
      tone: "done",
      icon: issuePr.isDraft ? "prDraft" : "pr",
      title: `${name} is ${issuePr.state === "merged" ? "merged" : "open"}`,
      sub: issuePr.isDraft ? "Draft" : [],
    });
  }

  // Whether a pull request is reviewed or fixed, the lanes, and under them who does what in the
  // one chosen.
  function lanePicker(item, lane, settingsView) {
    const factorySec = el("section", "lanes");
    const controls = el("div", "lane-controls");
    if (item.kind === "pullRequest") controls.append(modePills(item));
    controls.append(laneCards(item, lane));
    factorySec.append(controls);

    const stages = activeStages();
    if (ui.stagePreviewError && !ui.customStages) {
      factorySec.append(previewError());
    } else if (stages) {
      const showCards = lane === "custom" || ui.rosterExpanded;
      factorySec.append(teamRow(item, lane, stages, showCards));
      if (showCards) factorySec.append(teamRoster(item, stages, settingsView?.settings));
    } else {
      factorySec.append(el("div", "hub-insp-hint", "Loading stages…"));
    }

    return factorySec;
  }

  function modePills(item) {
    const modeGroup = el("div", "mode-pills");
    const prModes = [
      { id: "review", label: "Review", icon: "shieldCheck" },
      { id: "fix", label: "Fix", icon: "bolt", disabled: Boolean(item.isFork) },
    ];
    for (const m of prModes) {
      const active = ui.prMode === m.id;
      const opt = plainButton("pill");
      opt.disabled = Boolean(m.disabled);
      if (m.disabled) opt.title = "Fork PRs can only be reviewed read-only";
      opt.dataset.focusKey = `pr-mode:${m.id}`;
      opt.setAttribute("aria-pressed", String(active));
      opt.append(uiIcon(m.icon), el("span", "", m.label));
      opt.addEventListener("click", () => {
        applyLaneState(switchPrMode(ui, m.id, item.recommendedLane), { userEdit: true });
        retryFailedPreview();
        render();
      });
      modeGroup.append(opt);
    }

    return modeGroup;
  }

  function laneCards(item, lane) {
    const laneBar = el("div", "lane-cards");
    laneBar.setAttribute("role", "group");
    laneBar.setAttribute("aria-label", "Execution lane");
    const summaryKind = item.kind === "pullRequest" && ui.prMode === "fix" ? "issue" : item.kind;
    for (const candidate of LANES) {
      const active = lane === candidate;
      const rec = item.recommendedLane === candidate;
      const opt = plainButton("lane-card");
      opt.dataset.focusKey = `lane:${candidate}`;
      opt.setAttribute("aria-pressed", String(active));
      const desc = laneSummary(candidate, summaryKind);
      opt.title = rec
        ? `${laneLabel(candidate)} Lane (Recommended) — ${desc}`
        : `${laneLabel(candidate)} Lane — ${desc}`;
      const path = el("span", "lane-path");
      path.setAttribute("aria-hidden", "true");
      for (const icon of lanePath(candidate, summaryKind)) {
        const step = el("span", "lane-step");
        step.append(uiIcon(icon));
        path.append(step);
      }

      const name = el("strong", "lane-name", laneLabel(candidate));
      const size = LANE_SIZE[candidate];
      if (size) {
        // How much of a lane it is: more or less of one light, never a hue of its own.
        const dots = el("span", "lane-size");
        dots.setAttribute("aria-hidden", "true");
        for (let at = 1; at <= 3; at += 1) dots.append(el("i", at <= size ? "" : "is-off"));
        name.append(dots);
      }

      if (rec) name.append(uiIcon("sparkles", "lane-rec"));
      opt.append(path, name, el("span", "lane-says", LANE_SAYS[summaryKind]?.[candidate] ?? ""));
      opt.addEventListener("click", () => {
        applyLaneState(
          selectLaneOption(ui, candidate, item.recommendedLane, ui.stagePreview?.stages ?? null),
          { userEdit: true },
        );
        if (candidate !== "custom") retryFailedPreview();
        render();
      });
      laneBar.append(opt);
    }

    return laneBar;
  }

  function previewError() {
    const errWrap = el("div", "row-card team-row");
    errWrap.append(el("span", "hub-roster-error", ui.stagePreviewError));
    const cfg = plainButton("button", "Models…");
    cfg.addEventListener("click", () => openSettings("models"));
    errWrap.append(cfg);

    return errWrap;
  }

  // One line of who does what: the agents of the stages, the Plan Gate's switch, and the button
  // that opens the roster under it, or resets a custom one.
  function teamRow(item, lane, stages, showCards) {
    const inlineBar = el("div", "row-card team-row");
    const customize = () => {
      if (lane === "custom") return;
      ui.rosterExpanded = !ui.rosterExpanded;
      render();
    };
    const chain = el("div", "beads");
    chain.setAttribute("role", "group");
    chain.setAttribute("aria-label", "Who does what");
    for (const [index, st] of stages.entries()) {
      const bead = plainButton("bead");
      bead.title = `${st.label}: ${stageWho(st, st.effort)}`;
      bead.setAttribute("aria-label", bead.title);
      bead.dataset.focusKey = `team:${index}`;
      bead.append(agentLogoIcon(st.agent) ?? uiIcon("bolt"));
      bead.addEventListener("click", customize);
      chain.append(bead);
    }

    inlineBar.append(chain);
    const author = reviewAuthorNote(item, lane, ui.prMode, ui.stagePreview, ui.customStages);
    if (author) inlineBar.append(el("span", "team-author", author));

    const inlineRight = el("div", "row-end");
    if (hasPlanJudge(lane, stages, ui.baseLane) && (item.kind === "issue" || ui.prMode === "fix")) {
      const gateWrap = el("span", "team-gate");
      gateWrap.title = "Pause for plan approval before implementing";
      const gateSwitch = toggleSwitch(
        "hub-hard-human-gate",
        ui.humanGate,
        () => {
          ui.humanGate = !ui.humanGate;
          render();
        },
        { label: "Pause for plan approval before implementing" },
      );
      gateWrap.append(el("span", "", "Plan Gate"), gateSwitch);
      inlineRight.append(gateWrap);
    }

    if (lane === "custom") {
      const resetBtn = plainButton("icon-button");
      resetBtn.dataset.focusKey = "roster-reset";
      resetBtn.setAttribute("aria-label", "Reset custom stages");
      resetBtn.title = `Reset to ${laneLabel(ui.baseLane ?? item.recommendedLane)} Lane defaults`;
      resetBtn.append(uiIcon("refresh"));
      resetBtn.addEventListener("click", () => {
        applyLaneState(resetCustomLane(ui, item.recommendedLane), { userEdit: true });
        render();
      });
      inlineRight.append(resetBtn);
    } else {
      const toggleRosterBtn = iconButton("sliders", "Agents and models", customize, {
        key: "roster-toggle",
      });
      toggleRosterBtn.setAttribute("aria-expanded", String(showCards));
      inlineRight.append(toggleRosterBtn);
    }

    inlineBar.append(inlineRight);

    return inlineBar;
  }

  // The agent, model and effort of each stage, to be changed.
  function teamRoster(item, stages, settings) {
    const enabledAgents = settings?.enabledAgents ?? [];
    const stageList = el("div", "row-card team-roster");
    for (const [idx, st] of stages.entries()) {
      const card = el("div", "row-line team-member");
      const name = el("span", "row-name", st.label);
      name.title = st.label;
      const controlsRow = el("div", "row-end hub-wb-stage-controls");
      const agentChoices = enabledAgents.includes(st.agent)
        ? enabledAgents
        : [st.agent, ...enabledAgents];
      const agentSelect = selectBox(
        `hub-stage-${idx}-agent`,
        `Agent for ${st.label}`,
        agentChoices.map((name) => [name, name]),
        st.agent,
        (chosen) => editStage(idx, { agent: chosen, model: null }, item.recommendedLane),
      );
      const agentCell = el("span", "slot-agent hub-stage-agent");
      const logo = agentLogoIcon(st.agent);
      if (logo) agentCell.append(logo);
      agentCell.append(picker(agentSelect));

      const modelCell = modelSelect(
        `hub-stage-${idx}-model`,
        { name: st.agent, model: st.model ?? null },
        models.models[st.agent],
        (chosen) => editStage(idx, { model: chosen }, item.recommendedLane),
        { of: `stage ${idx + 1}` },
      );

      const effortCell = effortSelect(
        `hub-stage-${idx}-effort`,
        { name: st.agent, model: st.model ?? null, effort: st.effort ?? null },
        models.models[st.agent],
        stageWord(settings, st),
        (effort) => editStage(idx, { effort }, item.recommendedLane),
        { of: `stage ${idx + 1}` },
      );

      controlsRow.append(agentCell, modelCell, effortCell);
      card.append(el("span", "row-number num", `${idx + 1}`), name, controlsRow);
      stageList.append(card);
    }

    return stageList;
  }

  // The dock's actions for starting work on `item`, the main one last. `options.result` is the
  // action that uses what was done already, when that waits (`resultAct`, hub-stage-page.js).
  function launchActs(item, pipe, activePipe, lane, options) {
    if (activePipe) return runActs(item, pipe, options);
    if (isOver(item)) return [];

    const pr = openPrInfo(item);

    if (pr) return openPrActs(item, pipe, pr, options);

    // A lane that waits for a decision goes on once it is answered, and finished work is there to
    // use: that leads, not another start.
    const waits = item.kind === "issue" && pipe?.status === "needsDecision";
    const lead = waits ? decisionAct(item, pipe, options) : options.result;
    if (!lead) return startActs(item, lane);

    return [...startActs(item, lane, { leads: false }), lead];
  }

  // Leads to the lane `pipe` of issue `item`, where the decision it waits for is answered.
  function decisionAct(item, pipe, { onJumpToStage, isActiveRepo }) {
    const button = plainButton("pill dock-main is-main tone-you");
    button.append(uiIcon("alertCircle"), el("span", "", "Answer Decision"));
    button.addEventListener("click", () => {
      if (isActiveRepo && onJumpToStage) onJumpToStage("implement");
      else goToPipeline(item.repoPath, pipe.id, null);
    });

    return button;
  }

  function runActs(item, pipe, { onJumpToStage, isActiveRepo }) {
    const atGate = pipe.status === "awaitingGate";
    const goBtn = plainButton(`pill dock-main is-main tone-${atGate ? "you" : "run"}`);
    goBtn.append(
      uiIcon(atGate ? "plan" : "activity"),
      el("span", "", atGate ? `Review Plan Gate (${pipe.id})` : `Open Run (${pipe.id})`),
    );
    goBtn.addEventListener("click", () => {
      if (isActiveRepo && onJumpToStage) {
        onJumpToStage(
          item.kind === "pullRequest" ? prStageOfPipeline(pipe) : issueStageOfPipeline(pipe),
        );
      } else {
        goToActive(item, pipe);
      }
    });

    // Another repository's run is stopped in place, as on its Implement stage (issue #340).
    const there = { repoPath: item.repoPath, isActiveRepo, pipeline: pipe };

    return [...stopElsewhereActs(there, (runId) => void stopElsewhere(item, runId)), goBtn];
  }

  function openPrActs(item, pipe, issuePr, { onJumpToStage, isActiveRepo }) {
    const linkedPrHubItem =
      issuePr.number != null
        ? (ui.data?.items ?? []).find(
            (each) =>
              each.kind === "pullRequest" &&
              each.repoPath === item.repoPath &&
              each.number === issuePr.number,
          )
        : null;
    const acts = [];
    const prLabel = issuePr.number ? `PR #${issuePr.number}` : "Pull Request";
    if (pipe) {
      const pipeBtn = plainButton("pill");
      pipeBtn.append(uiIcon("terminal"), el("span", "", pipe.id));
      pipeBtn.title = `Open pipeline ${pipe.id}`;
      pipeBtn.addEventListener("click", () => {
        if (isActiveRepo && onJumpToStage) onJumpToStage("implement");
        else goToPipeline(item.repoPath, pipe.id, null);
      });
      acts.push(pipeBtn);
    }
    if (linkedPrHubItem) {
      const openPrBtn = plainButton("pill dock-main is-main tone-code");
      openPrBtn.append(uiIcon("pr"), el("span", "", `Open ${prLabel}`));
      openPrBtn.addEventListener("click", () => revealItem(linkedPrHubItem));
      acts.push(openPrBtn);
    } else if (webUrl(issuePr.url)) {
      const ghPrLink = el("a", "pill dock-main is-main tone-code");
      ghPrLink.href = webUrl(issuePr.url);
      ghPrLink.rel = "noopener noreferrer";
      ghPrLink.append(uiIcon("externalLink"), el("span", "", `View ${prLabel}`));
      acts.push(ghPrLink);
    }

    return acts;
  }

  // What starts `item` in `lane`. `leads` is whether that may be the dock's main action.
  function startActs(item, lane, { leads = true } = {}) {
    const acts = [];
    if (item.kind === "issue" && onPlanIssue) {
      const existingPlan = findPlanForIssue?.(item.repoPath, item.number);
      const planBtn = plainButton("pill");
      planBtn.title = existingPlan
        ? `Open planning session ${existingPlan.id} for #${item.number}`
        : `Collaborate on an architecture plan before implementing #${item.number}`;
      planBtn.append(uiIcon("plan"), el("span", "", existingPlan ? "Open Plan" : "Plan"));
      planBtn.addEventListener("click", () => onPlanIssue(item));
      acts.push(planBtn);
    }

    // A blocked issue is not recommended to start: its button is no main one, and says it
    // starts anyway, beside a link to what blocks it (#296). The link gives way to an action that
    // leads: a narrow window has no room for both, and the button's title names the blocker.
    const blocked = blockerOf(item);
    if (blocked && leads) acts.push(blockedLink(blocked));
    const verb =
      item.kind === "pullRequest"
        ? ui.prMode === "fix"
          ? "Fix PR"
          : "Review PR"
        : blocked
          ? "Start anyway"
          : "Implement";
    const isReview = item.kind === "pullRequest" && ui.prMode !== "fix";
    const lead = `pill dock-main is-main tone-${isReview ? "review" : "run"}`;
    const startBtn = el("button", leads && !blocked ? lead : "pill");
    if (blocked) startBtn.title = `${blocked.title}: not recommended to start`;
    startBtn.type = "button";
    startBtn.disabled = ui.launching || (Boolean(ui.stagePreviewError) && !ui.customStages);

    // What is red is named in the prompt, as the quick Fix of the review mode names it.
    const fix = ui.prMode === "fix" ? prQuickFixAction(item) : null;
    // Conflicts alone are never a lane's work: one turn of the pull request's own agent,
    // and the button says so rather than naming a lane it does not start.
    const conflictsOnly = fix?.kind === "conflicts";
    const startLabel = conflictsOnly ? fix.labelBase : `${verb} · ${laneLabel(lane)}`;
    startBtn.append(
      uiIcon(isReview ? "shieldCheck" : "play"),
      el("span", "", ui.launching ? "Starting…" : startLabel),
    );
    if (fix) {
      startBtn.title =
        fix.kind === "conflicts_and_ci" ? "Resolve Conflicts & Fix CI" : fix.labelBase;
    }

    startBtn.addEventListener(
      "click",
      () =>
        void (conflictsOnly
          ? resolveConflictsOf(item, lane)
          : startSelected(item, lane, fix?.extraInstructions ?? null)),
    );
    acts.push(startBtn);

    return acts;
  }

  // "Blocked by api#4" in an item's dock, linked to the blocking issue's page when it has one.
  function blockedLink(blocked) {
    const href = webUrl(blocked.url);
    const link = el(href ? "a" : "span", "pill hub-blocked tone-you");
    if (href) {
      link.href = href;
      link.rel = "noopener noreferrer";
    }

    link.title = blocked.title;
    link.append(uiIcon("alertCircle"), el("span", "", blocked.text));

    return link;
  }

  return { buildLaunchWorkbenchSections, launchActs };
}
