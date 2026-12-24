// The dock of a plan's page (plan-view.js): the box to talk to the planner, the judge, what to do
// next with the plan, and the drawer with who plans, the lane and what is rarely wanted.

import { confirmPill, iconButton, pill } from "./cockpit-parts.js";
import { el } from "./dom.js";
import { agentLogoIcon } from "./ui-icons.js";
import { confirmOf } from "./confirm-keys.js";
import { laneLabel } from "./hub.js";
import { effortWord } from "./effort.js";
import {
  PLAN_QUICK_ACTIONS,
  isPlanReadyToPublish,
  primaryPublishedIssue,
  selectedUnpublishedSubIssues,
} from "./plan-helpers.js";
import { effortSelect, modelSelect, picker, selectBox } from "./settings-controls.js";

const LAUNCH_LANES = ["easy", "middle", "hard"];

export function planDock({
  ui,
  models,
  getSettingsView,
  dockLinks,
  plannerOf,
  pickModel,
  pickEffort,
  partOf,
  showPart,
  render,
  actions,
}) {
  const {
    saveEditDraft,
    queuePlanPatch,
    sendTurn,
    triggerJudge,
    stopRun,
    deletePlan,
    exportPlanToDocs,
    publishPlan,
    launchIssueLane,
  } = actions;

  // Who plans, how much care the work gets once it starts, and what is rarely wanted.
  function buildDrawer(plan) {
    const { agent, enabled } = plannerOf(plan);
    const nodes = [];
    if (agent) {
      const choices = enabled.includes(agent) ? enabled : [agent, ...enabled];
      const controls = el("div", "hub-wb-stage-controls plan-agent-controls");
      const agentSelect = selectBox(
        `plan-agent-${plan.id}`,
        "Planner agent",
        choices.map((name) => [name, name]),
        agent,
        (next) => void queuePlanPatch(plan.id, () => ({ agent: next, model: null, effort: null })),
      );
      const agentCell = el("span", "slot-agent");
      const logo = agentLogoIcon(agent);
      if (logo) agentCell.append(logo);
      agentCell.append(picker(agentSelect));
      const modelCell = modelSelect(
        `plan-model-${plan.id}`,
        { name: agent, model: plan.model ?? null },
        models.models[agent],
        (next) => pickModel(plan, agent, next),
      );
      const effortCell = effortSelect(
        `plan-effort-${plan.id}`,
        { name: agent, model: plan.model ?? null, effort: plan.effort ?? null },
        models.models[agent],
        effortWord(getSettingsView?.()?.settings, "plan"),
        (effort) => pickEffort(plan, agent, effort),
        { of: "the planner" },
      );
      controls.append(agentCell, modelCell, effortCell);
      nodes.push(controls);
    }

    const lanes = el("div", "mode-pills");
    lanes.setAttribute("role", "group");
    lanes.setAttribute("aria-label", "Lane");
    for (const lane of LAUNCH_LANES) {
      const choose = () => {
        ui.launchLane = lane;
        render();
      };
      const button = pill(laneLabel(lane), choose, { key: `plan-lane:${lane}` });
      button.title = `Start in the ${laneLabel(lane)} Lane, with this plan`;
      button.setAttribute("aria-pressed", String(ui.launchLane === lane));
      lanes.append(button);
    }

    const saving = ui.exporting.has(plan.id);
    const save = pill(saving ? "Saving…" : "Save to docs", () => void exportPlanToDocs(plan), {
      disabled: handoffBusy(plan) || !isPlanReadyToPublish(plan),
      key: "plan-export",
    });
    save.title = "Save it as Markdown in docs/plans/ of the repository";
    const remove = confirmPill("Delete", () => void deletePlan(plan), {
      icon: "trash",
      disabled: Boolean(plan.activeRunId),
      key: `plan-delete:${plan.id}`,
      ...confirmOf.planDelete(plan.repoPath, plan.id),
    });
    nodes.push(lanes, save, remove);

    return nodes;
  }

  const handoffBusy = (plan) =>
    ui.exporting.has(plan.id) ||
    ui.publishing.has(plan.id) ||
    ui.launching.has(plan.id) ||
    Boolean(plan.activeRunId);

  function mainAct(label, icon, run, options = {}) {
    const button = pill(label, run, { main: true, icon, key: "dock-main", ...options });
    button.classList.add("dock-main");
    return button;
  }

  function buildActs(plan) {
    if (plan.activeRunId) {
      // Asks once more, as every Stop of a run does (issue #364).
      const stop = confirmPill("Stop", () => void stopRun(plan), {
        ...confirmOf.planStop(plan.repoPath, plan.id),
        key: "dock-main",
      });
      stop.classList.add("dock-main", "stop", "tone-fail");

      return [stop];
    }

    if (partOf(plan) === "edit") {
      const saving = ui.savingEdit.has(plan.id);
      const cancel = () => {
        ui.editDrafts.delete(plan.id);
        showPart(plan, "plan");
      };
      const save = () => void saveEditDraft(plan);

      return [
        pill("Cancel", cancel, { key: "plan-cancel" }),
        mainAct(saving ? "Saving…" : "Save", "check", save, { disabled: saving }),
      ];
    }

    if (!plan.document) {
      const starting = ui.startingTurn.has(plan.id);
      const draft = () => void sendTurn(plan, PLAN_QUICK_ACTIONS[0].prompt);

      return [mainAct("Draft it", "sparkles", draft, { disabled: starting })];
    }

    const ready = isPlanReadyToPublish(plan);
    const busy = handoffBusy(plan);
    const subs = selectedUnpublishedSubIssues(plan);
    const published = plan.publishedIssues ?? [];
    const hasParent = published.some((issue) => issue.role === "parent");
    const hasSingle = published.some((issue) => issue.role === "issue");
    const needsParent = !hasParent && (plan.subIssues ?? []).some((s) => s.included !== false);
    const split = subs.length > 0 || needsParent;
    const done = !split && (hasParent || hasSingle);
    const count = subs.length + (needsParent ? 1 : 0);
    const label = split
      ? `Publish ${count} issue${count === 1 ? "" : "s"}`
      : plan.sourceIssue
        ? `Post to #${plan.sourceIssue.number}`
        : done
          ? "Published"
          : "Publish";
    const target = primaryPublishedIssue(plan);
    const why = !ready
      ? "The plan needs a summary, and an approach or steps"
      : ui.ghAvailable
        ? null
        : "Install and sign in to the GitHub CLI (gh) first";
    const publish = pill(
      ui.publishing.has(plan.id) ? "Publishing…" : label,
      () => void publishPlan(plan, { publishSubIssues: split }),
      {
        key: "plan-publish",
        disabled: busy || !ready || !ui.ghAvailable || (done && !plan.sourceIssue),
      },
    );
    publish.title = why ?? (done ? "It is on GitHub" : label);
    const start = mainAct(
      ui.launching.has(plan.id) ? "Starting…" : target ? "Start" : "Publish and start",
      "play",
      () => {
        if (target) void launchIssueLane(plan, target);
        else void publishPlan(plan, { publishSubIssues: split, launch: true });
      },
      { disabled: busy || !ready || (!target && !ui.ghAvailable) },
    );
    start.title = (target && ready ? null : why) ?? `In the ${laneLabel(ui.launchLane)} Lane`;

    return [publish, start];
  }

  function drawDock(plan) {
    const { dom } = ui;
    const busy = Boolean(plan.activeRunId) || ui.startingTurn.has(plan.id);

    // Who is at it: the run's role once it has one, and until then the one just asked.
    const asked = plan.activeRunId ? plan.activeRole : ui.lastRunKind.get(plan.id);
    const atIt = asked === "judge" ? "judge" : "planner";
    const judge = iconButton("scale", "Ask the judge", () => void triggerJudge(plan), {
      key: "plan-judge",
      disabled: busy || !isPlanReadyToPublish(plan),
    });
    const open = ui.drawerFor === plan.id;
    const more = iconButton(
      "sliders",
      "Planner, lane and more",
      () => {
        ui.drawerFor = open ? null : plan.id;
        render();
      },
      { key: "plan-more" },
    );
    more.setAttribute("aria-expanded", String(open));
    dom.tools.replaceChildren(...dockLinks(), judge, more);
    dom.acts.replaceChildren(...buildActs(plan));
    dom.drawer.replaceChildren(...(open ? buildDrawer(plan) : []));
    dom.drawer.hidden = !open;
    dom.drawSay({
      key: `plan:${plan.id}`,
      focusKey: `plan-prompt:${plan.id}`,
      placeholder: busy ? `The ${atIt} is at it…` : "Tell the planner",
      label: "Tell the planner",
      value: ui.promptDrafts.get(plan.id) ?? "",
      disabled: busy,
      write: (text) => ui.promptDrafts.set(plan.id, text),
      send: { label: "Send", busy, run: (text) => void sendTurn(plan, text) },
    });
  }

  return { drawDock };
}
