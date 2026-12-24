// The stages of one item in a row over its work: what is done, where it is, what comes. A click
// shows that stage below. The nodes stay in place while the item changes, so a light that
// breathes does not start over with every update of a run.

import { el } from "./dom.js";
import { uiIcon } from "./ui-icons.js";
import { STAGE_ICON } from "./line-model.js";

const SHORT = {
  triage: "Triage",
  plan: "Plan",
  implement: "Build",
  fix: "Fix",
  open_pr: "Open PR",
  review_ci: "Review",
  merge: "Merge",
  peer_review: "Review",
  apply_or_pr: "Finish",
  publish: "Publish",
  launch: "Start",
  run: "Run",
  notes: "Notes",
};

const TONE = {
  done: "done",
  active: "work",
  attention: "you",
  failed: "fail",
  upcoming: "rest",
  skipped: "rest",
};

export function stageName(stage) {
  return SHORT[stage?.id] ?? stage?.title ?? "";
}

export function spineView({ host, onSelect }) {
  const row = el("nav", "spine");
  row.setAttribute("aria-label", "Stages");
  const say = el("p", "spine-say");
  host.append(row, say);

  // The arrows step through the stages, and show the one they reach.
  row.addEventListener("keydown", (event) => {
    const step = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
    const at = shown.nodes.findIndex((node) => node.button === document.activeElement);
    const next = step && at >= 0 ? shown.nodes[at + step] : null;
    if (!next) return;

    event.preventDefault();
    next.button.focus();
    onSelect(next.id);
  });
  let shown = { itemId: null, nodes: [] };

  function build(stages) {
    const nodes = stages.map((stage) => {
      const button = el("button", "spine-stage");
      button.type = "button";
      button.dataset.focusKey = `stage:${stage.id}`;
      button.dataset.stageId = stage.id;
      button.addEventListener("click", () => onSelect(stage.id));
      const rail = el("span", "spine-rail");
      rail.setAttribute("aria-hidden", "true");
      const head = el("span", "spine-head");
      const name = el("span", "spine-name", stageName(stage));
      button.append(rail, head, name);

      return { id: stage.id, button, head, icon: null };
    });
    row.replaceChildren(...nodes.map((node) => node.button));
    return nodes;
  }

  function render(itemId, timeline, current) {
    const stages = timeline?.stages ?? [];
    const same =
      shown.itemId === itemId &&
      shown.nodes.length === stages.length &&
      stages.every((stage, index) => shown.nodes[index].id === stage.id);
    if (!same) shown = { itemId, nodes: build(stages) };
    row.hidden = stages.length < 2;
    stages.forEach((stage, index) => {
      const node = shown.nodes[index];
      const { button } = node;
      const here = stage.id === current?.id;
      if (button.dataset.state !== stage.state) button.dataset.state = stage.state;
      const className = `spine-stage tone-${TONE[stage.state] ?? "rest"}`;
      if (button.className !== className) button.className = className;
      if (here) button.setAttribute("aria-current", "step");
      else button.removeAttribute("aria-current");

      const title = stage.headline || stageName(stage);
      if (button.title !== title) button.title = title;
      const icon = stage.state === "done" ? "check" : (STAGE_ICON[stage.id] ?? "issue");
      if (node.icon !== icon) {
        node.icon = icon;
        node.head.replaceChildren(uiIcon(icon));
      }
    });
    tell(current);
  }

  // Says how it is with stage `current`, under the row; the text alone changes.
  function tell(current) {
    const text = [current?.headline, current?.subline].filter(Boolean).join(" · ");
    if (say.textContent !== text) say.textContent = text;
    say.title = current?.preview ?? "";
    say.hidden = !text;
  }

  return { render, tell };
}
