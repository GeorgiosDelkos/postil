// Who can plan here, from api/plans/agents (src/site/plan_routes.rs): the agents found on this
// computer, turned on in the settings or not, and the one that plans when none is picked. The
// plan's page (plan-view.js) shows and offers them, and the new plan's sheet asks with
// `plannerField`.

import { el, keepFocus } from "./dom.js";
import { agentLogoIcon } from "./ui-icons.js";
import { modelSelect, picker, selectBox } from "./settings-controls.js";
import { fetchSettingsJson, modelReports } from "./settings-requests.js";

export function planAgents({ onChange }) {
  // The last reply, `{ agents, planner }`, or null before the first.
  let known = null;
  let asked = 0;

  return {
    // Asks again: an agent may have been installed, or the settings changed, since.
    async load() {
      asked += 1;
      const mine = asked;
      const reply = await fetchSettingsJson("api/plans/agents");
      if (mine !== asked) return;

      known = reply;
      onChange();
    },
    get known() {
      return known;
    },
    // Who plans `plan`, `{ agent, model, choices }`: its own agent and model, or what none picked
    // comes to. `agent` is "" while that is not known, or when no agent is found.
    plannerOf(plan) {
      const found = known?.agents ?? [];
      const slot = plan.agent ? { name: plan.agent, model: plan.model } : known?.planner;

      return {
        agent: slot?.name ?? "",
        model: plan.model ?? slot?.model ?? null,
        choices: plannerChoices(found, slot?.name),
      };
    },
  };
}

// The choices of a planner select, as `[value, label]` pairs: the agents `found`, and before them
// the one picked, `name`, when it is not among them.
export function plannerChoices(found, name) {
  const choices = found.map((each) => [each, each]);
  if (!name || found.includes(name)) return choices;

  return [[name, `${name} (not found)`], ...choices];
}

// A planner's agent select, `key` its key, after the agent's logo.
export function plannerSelect(key, { agent, choices }, choose) {
  const cell = el("span", "slot-agent");
  const logo = agentLogoIcon(agent);
  if (logo) cell.append(logo);
  cell.append(picker(selectBox(key, "Planner agent", choices, agent, choose)));

  return cell;
}

// The new plan's row for who plans it. `node` goes in the sheet, `picked()` is what was picked,
// `{ agent, model }`, both null while the settings' planner stands, and `close()` ends it.
export function plannerField({ customAgents = [] }) {
  const node = el("div", "sheet-planner");
  let picked = { agent: null, model: null };
  let failure = null;

  const agents = planAgents({ onChange: draw });
  const models = modelReports({ onChange: draw, onError: () => {} });
  const load = async () => {
    failure = null;
    try {
      await agents.load();
    } catch (error) {
      failure = error;
      draw();
    }
  };

  function draw() {
    keepFocus(node, () => node.replaceChildren(...parts()));
  }

  function parts() {
    const label = el("span", "sheet-planner-label", "Planned by");
    if (!agents.known) {
      const words = failure ? "Could not look for your agents." : "Looking for your agents…";

      return [label, el("span", "sheet-hint", words)];
    }

    const planner = agents.plannerOf(picked);
    if (!planner.agent) {
      const words =
        "No coding agent was found on this computer. Install one, such as Claude, or add yours in Settings.";

      return [el("span", "sheet-hint", words)];
    }

    // The models of the one shown alone: asking starts the agent.
    models.request({ enabledAgents: [planner.agent], customAgents });
    const pick = (next) => {
      picked = next;
      draw();
    };
    const controls = el("div", "hub-wb-stage-controls sheet-planner-controls");
    controls.append(
      plannerSelect("new-plan-agent", planner, (agent) => pick({ agent, model: null })),
      modelSelect(
        "new-plan-model",
        { name: planner.agent, model: planner.model },
        models.models[planner.agent],
        (model) => pick({ agent: planner.agent, model }),
      ),
    );

    return [label, controls];
  }

  draw();
  void load();

  return { node, picked: () => picked, close: () => models.reset() };
}
