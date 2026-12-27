// Who can plan here, from api/plans/agents (src/site/plan_routes.rs): the agents found on this
// computer, turned on in the settings or not, and the one that plans when none is picked. The
// plan's page (plan-view.js) shows and offers them, and the new plan's sheet asks with
// `plannerField`.

import { el, keepFocus } from "./dom.js";
import { agentLogoIcon } from "./ui-icons.js";
import { modelSelect, picker, selectBox } from "./settings-controls.js";
import { fetchSettingsJson, modelReports } from "./settings-requests.js";

export function planAgents({ onChange }) {
  // The last reply, `{ agents, on, planner }`, or null before the first.
  let known = null;
  let failed = false;
  let asked = 0;

  return {
    // Asks again: an agent may have been installed, or the settings changed, since. What was
    // known stays when it fails.
    async reload() {
      asked += 1;
      const mine = asked;
      const reply = await fetchSettingsJson("api/plans/agents").catch(() => null);
      if (mine !== asked) return;

      failed = reply === null;
      known = reply ?? known;
      onChange();
    },
    // Lets a reply on its way go.
    stop() {
      asked += 1;
    },
    // Why there is no planner to show.
    missing() {
      if (known) {
        return "No coding agent was found on this computer. Install one, such as Claude, or add yours in Settings.";
      }

      return failed ? "Could not look for your agents." : "Looking for your agents…";
    },
    // Who plans `plan`, `{ agent, model, choices }`: its own agent and model, or what none picked
    // comes to. `agent` is "" while that is not known, or when no agent is found.
    plannerOf(plan) {
      const slot = standsFor(plan, known)
        ? { name: plan.agent, model: plan.model ?? null }
        : known?.planner;

      return {
        agent: slot?.name ?? "",
        model: slot?.model ?? null,
        choices: plannerChoices(known?.agents, slot?.name),
      };
    },
  };
}

// Whether `plan`'s own agent plans it on: one the settings chose does not once it is turned off
// (`start_plan_turn`, src/site/plan_routes.rs).
export function standsFor(plan, known) {
  return Boolean(plan.agent) && (!known || plan.agentPicked || known.on.includes(plan.agent));
}

// The choices of a planner select, as `[value, label]` pairs: the agents `found`, null while they
// are looked for, and before them the one shown, `name`, when it is not among them.
export function plannerChoices(found, name) {
  const choices = (found ?? []).map((each) => [each, each]);
  if (!name || found?.includes(name)) return choices;

  return [[name, found ? `${name} (not found)` : name], ...choices];
}

// A planner's agent select, `key` its key, after the agent's logo.
export function plannerSelect(key, { agent, choices }, choose) {
  const cell = el("span", "slot-agent");
  const logo = agentLogoIcon(agent);
  if (logo) cell.append(logo);
  cell.append(picker(selectBox(key, "Planner agent", choices, agent, choose)));

  return cell;
}

const NOT_PICKED = { agent: null, model: null };

// The new plan's row for who plans it. `pick` is what was picked before, if anything. `node` goes
// in the sheet, `picked()` is `{ agent, model }`, both null while the settings' planner stands,
// and `close()` ends it.
export function plannerField({ customAgents = [], pick = null }) {
  const node = el("div", "sheet-planner");
  let picked = pick ?? NOT_PICKED;
  let closed = false;

  const agents = planAgents({ onChange: draw });
  const models = modelReports({ onChange: draw, onError: () => {} });

  function draw() {
    if (closed) return;

    // Drawn again while the sheet sends: what was read already stays as it is.
    const sending = node.querySelector("select")?.disabled ?? false;
    keepFocus(node, () => node.replaceChildren(...parts()));
    for (const select of node.querySelectorAll("select")) select.disabled = sending;
  }

  function parts() {
    const planner = agents.plannerOf({ ...picked, agentPicked: true });
    if (!planner.agent) return [el("span", "sheet-hint", agents.missing())];

    // The models of the one shown alone: asking starts the agent.
    models.request({ enabledAgents: [planner.agent], customAgents });
    const choose = (next) => {
      picked = next;
      draw();
    };
    const controls = el("div", "hub-wb-stage-controls sheet-planner-controls");
    controls.append(
      plannerSelect("new-plan-agent", planner, (agent) => choose({ agent, model: null })),
      modelSelect(
        "new-plan-model",
        { name: planner.agent, model: planner.model },
        models.models[planner.agent],
        (model) => choose({ agent: planner.agent, model }),
      ),
    );

    return [el("span", "sheet-planner-label", "Planned by"), controls];
  }

  draw();
  void agents.reload();

  return {
    node,
    picked: () => picked,
    close() {
      closed = true;
      agents.stop();
      models.reset();
    },
  };
}
