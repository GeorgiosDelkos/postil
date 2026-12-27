// The dock of a plan's page (plan-view.js): the box to talk to the planner, the judge, what to do
// next with the plan, and the drawer with who plans, the lane and what is rarely wanted.

import { confirmPill, iconButton, pill } from "./cockpit-parts.js";
import { countText, el } from "./dom.js";
import { confirmOf } from "./confirm-keys.js";
import { laneLabel } from "./hub.js";
import { effortWord } from "./effort.js";
import {
  PLAN_QUICK_ACTIONS,
  isPlanReadyToPublish,
  planStart,
  publishedParent,
  selectedUnpublishedSubIssues,
  wasPosted,
} from "./plan-helpers.js";
import { plannerSelect } from "./plan-agents.js";
import { effortSelect, modelSelect } from "./settings-controls.js";

const LAUNCH_LANES = ["easy", "middle", "hard"];

export function planDock({
  ui,
  models,
  getSettingsView,
  dockLinks,
  agents,
  pickModel,
  pickEffort,
  partOf,
  showPart,
  render,
  isBusy,
  issueStandings,
  actions,
}) {
  const {
    handoffBusy,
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
    const planner = agents.plannerOf(plan);
    const { agent, model } = planner;
    const nodes = [];
    if (agent) {
      const controls = el("div", "hub-wb-stage-controls plan-agent-controls");
      const agentCell = plannerSelect(
        `plan-agent-${plan.id}`,
        planner,
        (next) => void queuePlanPatch(plan.id, () => ({ agent: next, model: null, effort: null })),
      );
      const modelCell = modelSelect(
        `plan-model-${plan.id}`,
        { name: agent, model },
        models.models[agent],
        (next) => pickModel(plan, agent, next),
      );
      const effortCell = effortSelect(
        `plan-effort-${plan.id}`,
        { name: agent, model, effort: plan.effort ?? null },
        models.models[agent],
        effortWord(getSettingsView?.()?.settings, "plan"),
        (effort) => pickEffort(plan, planner, effort),
        { of: "the planner" },
      );
      controls.append(agentCell, modelCell, effortCell);
      nodes.push(controls);
    } else {
      nodes.push(el("span", "sheet-hint", agents.missing()));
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

  function mainAct(label, icon, run, options = {}) {
    const button = pill(label, run, { main: true, icon, key: "dock-main", ...options });
    button.classList.add("dock-main");
    return button;
  }

  // Names the sub-issue it starts, one of several.
  function startLabel({ issue, sub, why }) {
    if (sub) return `Start #${issue.number}`;

    return issue || why ? "Start" : "Publish and start";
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
    const hasParent = publishedParent(plan) !== null;
    const needsParent = !hasParent && (plan.subIssues ?? []).some((s) => s.included !== false);
    const split = subs.length > 0 || needsParent;
    const done = !split && hasParent;
    const count = subs.length + (needsParent ? 1 : 0);
    const label = split
      ? `Publish ${countText(count, "issue")}`
      : plan.sourceIssue
        ? `${wasPosted(plan) ? "Post again to" : "Post to"} #${plan.sourceIssue.number}`
        : done
          ? "Published"
          : "Publish";
    const next = planStart(plan, issueStandings(plan));
    const target = next.issue;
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
    const adds = !split && wasPosted(plan) ? `${label}: it adds another comment` : label;
    publish.title = why ?? (done && !plan.sourceIssue ? "It is on GitHub" : adds);
    const start = mainAct(
      ui.launching.has(plan.id) ? "Starting…" : startLabel(next),
      "play",
      () => {
        if (target) void launchIssueLane(plan, next);
        else void publishPlan(plan, { publishSubIssues: split, launch: true });
      },
      { disabled: busy || !ready || Boolean(next.why) || (!target && !ui.ghAvailable) },
    );
    const inLane = `In the ${laneLabel(ui.launchLane)} Lane`;
    const what = next.sub ? `${next.sub.title} · ${inLane}` : inLane;
    start.title = next.why ?? (target && ready ? null : why) ?? what;

    return [publish, start];
  }

  function drawDock(plan) {
    const { dom } = ui;
    const busy = isBusy(plan);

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
        // One may have been installed since the page was opened.
        if (!open) agents.reload();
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
