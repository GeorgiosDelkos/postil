// The stages of one item in a row over its work: what is done, where it is, what comes. A click
// shows that stage below. The nodes stay in place while the item changes, so a light that
// breathes does not start over with every update of a run.

import { el, plainButton } from "./dom.js";
import { once } from "./motion.js";
import { uiIcon } from "./ui-icons.js";
import { STAGE_ICON, STAGE_KIND } from "./line-model.js";
import { doneMark } from "./line-parts.js";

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

// The states a stage ends in.
const SETTLED = new Set(["done", "failed"]);

// Starts the moment of `head` from its beginning.
function settle(head) {
  head.classList.remove("is-settling");
  // Read, so the class put back starts its motion again.
  void head.offsetWidth;
  head.classList.add("is-settling");
  once(head, "is-settling");
}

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
      const button = plainButton("spine-stage");
      button.dataset.focusKey = `stage:${stage.id}`;
      button.dataset.stageId = stage.id;
      // Its icon, and the way to it once travelled, are in the ink of what it makes.
      button.dataset.kind = STAGE_KIND[stage.id] ?? "issue";
      button.addEventListener("click", () => onSelect(stage.id));
      const rail = el("span", "spine-rail");
      rail.setAttribute("aria-hidden", "true");
      const head = el("span", "spine-head");
      const name = el("span", "spine-name", stageName(stage));
      head.append(uiIcon(STAGE_ICON[stage.id] ?? "issue", "", button.dataset.kind));
      button.append(rail, head, name);

      return { id: stage.id, button, head, mark: null };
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
      const was = button.dataset.state;
      if (was !== stage.state) button.dataset.state = stage.state;
      // A stage seen at work that ends has its one moment (`.is-settling` in cockpit.css).
      if (same && was !== stage.state && SETTLED.has(stage.state)) settle(node.head);
      const className = `spine-stage tone-${stage.tone ?? TONE[stage.state] ?? "rest"}`;
      if (button.className !== className) button.className = className;
      if (here) button.setAttribute("aria-current", "step");
      else button.removeAttribute("aria-current");

      const title = stage.headline || stageName(stage);
      if (button.title !== title) button.title = title;
      // A stage that is done keeps its icon, and gains a check on its ring.
      if (stage.state === "done" && !node.mark) {
        node.mark = doneMark();
        node.head.append(node.mark);
      } else if (stage.state !== "done" && node.mark) {
        node.mark.remove();
        node.mark = null;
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
