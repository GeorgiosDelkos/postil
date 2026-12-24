// The map's Traces: the box that asks for a flow, and a row per flow.

import { confirmOf } from "./confirm-keys.js";
import { checkFlowQuestion } from "./diagram.js";
import { attachDictation } from "./dictation.js";
import { el, plainButton } from "./dom.js";
import { actOnSecondClick } from "./second-click.js";

// `view` is the map's state (diagram-view.js), of which this keeps `flowOf`, `flowProblem` and
// `focusFlow`; `flows` is the element the list is drawn in.
export function diagramFlows({
  view,
  flows,
  usable,
  topOf,
  liveRun,
  startRun,
  openDiagram,
  deleteDiagram,
  showKind,
  render,
  focus,
  onError,
}) {
  // The Flows list (`renderFlows`): the box that asks for a flow, and a row per flow. Built once
  // and changed in place, so a redraw while a run streams keeps what is typed and the caret,
  // and a row is built again only when the flows change, which keeps a Delete its first click
  // armed.
  const flowForm = el("form", "map-flow-form");
  const flowFrom = el("span", "map-flow-chip");
  const flowFromLabel = el("span", "map-flow-chip-label");
  const flowFromClear = plainButton("map-flow-chip-clear", "×");
  flowFromClear.setAttribute("aria-label", "Trace from anywhere");
  flowFrom.append(flowFromLabel, flowFromClear);
  const flowInput = el("input", "field map-flow-question");
  flowInput.type = "text";
  flowInput.placeholder = "Trace: how is a note sent?";
  flowInput.setAttribute("aria-label", "A behavior to trace");
  const flowTrace = el("button", "button map-flow-trace", "Trace");
  flowTrace.type = "submit";
  const flowDictation = attachDictation(flowInput);
  flowForm.append(flowFrom, flowInput, flowDictation.button, flowTrace);
  const flowProblem = el("p", "map-flow-problem");
  const flowList = el("div", "map-flow-list");
  flows.append(flowForm, flowProblem, flowList);
  let flowRows = null;

  // The Flows list, on Flows: the box that asks for a flow, from where Trace from here said,
  // and a row per flow, which opens it, with a Delete that takes two clicks, as a note's does.
  function renderFlows() {
    flows.hidden = !usable() || view.kind !== "flow";
    if (flows.hidden) {
      flowDictation.cancel();

      return;
    }

    flowFrom.hidden = !view.flowOf;
    flowFromLabel.textContent = view.flowOf ? `From ${view.flowOf.label}` : "";
    flowFromLabel.title = flowFromLabel.textContent;
    flowTrace.disabled = Boolean(liveRun());
    flowProblem.hidden = !view.flowProblem;
    flowProblem.textContent = view.flowProblem ?? "";

    const list = topOf("flow");
    const key = JSON.stringify([list.map((flow) => [flow.id, flow.title]), view.diagramId]);
    if (key === flowRows) return;

    flowRows = key;
    flowList.replaceChildren(...list.map(flowRow));
  }

  function flowRow(flow) {
    const row = el("div", "map-flow-item");
    const open = plainButton("map-flow-open", flow.title);
    if (flow.id === view.diagramId) open.setAttribute("aria-current", "true");
    open.addEventListener("click", () => openDiagram(flow.id));
    const remove = plainButton("map-flow-delete", "×");
    remove.setAttribute("aria-label", `Delete the trace ${flow.title}`);
    actOnSecondClick(remove, {
      ...confirmOf.traceDelete(flow.id),
      area: row,
      arm: () => {
        row.classList.add("confirming");
        remove.textContent = "Delete";
        remove.setAttribute("aria-label", `Click again to delete the trace ${flow.title}`);
      },
      disarm: () => {
        row.classList.remove("confirming");
        remove.textContent = "×";
        remove.setAttribute("aria-label", `Delete the trace ${flow.title}`);
      },
      act: () => deleteDiagram(flow.id).catch((error) => onError(String(error))),
    });
    row.append(open, remove);

    return row;
  }

  flowForm.addEventListener("submit", async (event) => {
    event.preventDefault();
    const typed = flowInput.value;
    flowDictation.cancel();
    flowInput.value = typed;
    view.flowProblem = checkFlowQuestion(flowInput.value);
    if (view.flowProblem) {
      renderFlows();

      return;
    }

    const sent = flowInput.value;
    const from = view.flowOf;
    const request = { kind: "flow", question: sent.trim() };
    if (from) request.of = from.of;
    if (!(await startRun("api/analysis", request))) return;
    // What was typed, or the start chosen, while it was asked is the next trace's.
    if (flowInput.value === sent) flowInput.value = "";
    if (view.flowOf === from) view.flowOf = null;
    renderFlows();
  });
  flowInput.addEventListener("input", () => {
    if (!view.flowProblem) return;
    view.flowProblem = null;
    renderFlows();
  });
  flowFromClear.addEventListener("click", () => {
    view.flowOf = null;
    renderFlows();
    flowInput.focus();
  });
  flowInput.addEventListener("blur", () => {
    view.focusFlow = false;
  });

  // Opens the Flows list's box, the flow it asks for starting at `from` (`{ of, label }`), and
  // gives it the focus: Trace from here, on a node or in the code.
  function traceFrom(from) {
    view.flowOf = from;
    view.flowProblem = null;
    openFlowBox();
  }

  function openFlowBox() {
    view.focusFlow = true;
    if (view.kind === "flow") render();
    else showKind("flow");
    focus();
  }

  // Whether the box holds a question not asked yet. A box that cannot show (the analysis cannot
  // be read) holds none.
  function hasDraft() {
    return usable() && Boolean(flowInput.value.trim());
  }

  // Whether the box holds a question not asked yet, which `action` would lose: the box then
  // says so and takes the focus, as a note's draft holds the page (app.js, `guardDraft`).
  function holdDraft(action) {
    if (!hasDraft()) return false;

    view.flowProblem = `Trace or clear this question before ${action}.`;
    openFlowBox();

    return true;
  }

  return {
    renderFlows,
    traceFrom,
    hasDraft,
    holdDraft,
    cancelDictation: () => flowDictation.cancel(),
    focusFlowInput: () => flowInput.focus(),
  };
}
