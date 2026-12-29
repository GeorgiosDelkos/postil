// Draws the board (board-model.js), the Hub's home when the engineer picks it over the timeline:
// a column per step of the work and a card per item, in the light of how it stands. A column with
// no card folds into a rail and leaves its room to the others. The cards move by themselves: one
// whose work goes on glides into the next column, as the engineer watches. Like the timeline, it
// is drawn again only when what it shows changed.

import { cardDrag, ghostOf } from "./board-drag.js";
import { boardOf, dropsOf, stepOnBoard, stepsOf, tonesOf } from "./board-model.js";
import { el, keepFocus } from "./dom.js";
import { repoHues, repoOf } from "./line-groups.js";
import { LINE_GROUPS, STAGE_ICON, STAGE_KIND, laneTag, moodOf } from "./line-model.js";
import {
  blockedNode,
  laneAct,
  laneClocks,
  laneKind,
  laneMark,
  laneTitle,
  settlingOf,
} from "./line-parts.js";
import { isStill, once } from "./motion.js";
import { uiIcon } from "./ui-icons.js";

// How many of an item's labels its card has room for.
const MOST_LABELS = 2;
const GLIDE = { duration: 460, easing: "cubic-bezier(0.3, 0.9, 0.25, 1)" };

// `onOpen(lane, stageId)` opens the item of a lane, at a stage when one is named; `onClear` and
// `onStop` are as for the timeline (line-view.js).
export function boardView({ host, onOpen, onClear, onStop }) {
  // `owed` is what was to be drawn while a card was in the engineer's hand.
  const ui = { digest: null, lanes: [], columns: [], repoOfLane: null, owed: null };

  // `line`: it shares the timeline's light, its ruler and the parts of its lanes.
  const root = el("section", "line board");
  root.setAttribute("aria-label", "Board");
  const ruler = el("div", "line-ruler");
  const lead = el("div", "line-lead");
  const legend = el("div", "board-legend");
  const tools = el("div", "line-tools");
  ruler.append(lead, legend, tools);
  // What went wrong with the reading, where no card waits for the engineer.
  const stateEl = el("div", "board-state");
  stateEl.hidden = true;
  const columnsEl = el("div", "board-columns");
  root.append(ruler, stateEl, columnsEl);
  host.append(root);

  const syncClock = laneClocks(columnsEl);
  const drag = cardDrag({
    columnsEl,
    layer: root,
    dropsOf(id) {
      const lane = ui.lanes.find((each) => each.id === id);

      return lane ? dropsOf(lane) : new Map();
    },
    onDrop(id, { stageId }) {
      const lane = ui.lanes.find((each) => each.id === id);
      if (lane) onOpen(lane, stageId);
    },
    onEnd() {
      const { owed } = ui;
      ui.owed = null;
      if (owed) render(...owed);
    },
  });

  const named = (lane) => [ui.repoOfLane?.(lane), laneTag(lane)].filter(Boolean).join(" ");
  const acts = { named, onOpen: (lane) => onOpen(lane), onClear, onStop };

  // The arrows go from card to card, across the columns too, and keep to the title or to the card
  // itself, whichever had the focus (as on the timeline).
  columnsEl.addEventListener("keydown", (event) => {
    if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;

    const card = event.target.closest(".board-card");
    if (!card) return;

    const id = card.dataset.unifiedId;
    const at = ui.columns.findIndex(({ cards }) => cards.some(({ lane }) => lane.id === id));
    const row = ui.columns[at].cards.findIndex(({ lane }) => lane.id === id);
    const counts = ui.columns.map(({ cards }) => cards.length);
    const to = stepOnBoard(counts, { at, row }, event.key);
    if (!to) return;

    event.preventDefault();
    const next = columnsEl.children[to.at].querySelectorAll(".board-card")[to.row];
    (event.target === card ? next : next.querySelector(".line-title")).focus();
  });

  // An item's steps, a mark each in the light of how it stands.
  function stepsNode(lane) {
    const steps = stepsOf(lane);
    const node = el("div", "board-steps");
    node.setAttribute("aria-hidden", "true");
    // One step alone goes nowhere.
    if (steps.length < 2) return node;

    for (const step of steps) node.append(el("span", `board-step is-${step.state}`));
    const at = steps.findIndex((step) => step.id === lane.stage);
    if (at >= 0) node.title = `Step ${at + 1} of ${steps.length}: ${steps[at].title}`;

    return node;
  }

  // The item's priority, where it presses, and its first labels.
  function chipsOf(lane) {
    const { priority, labels = [] } = lane.item?.hubItem ?? {};
    const chips = [];
    if (priority === "P0" || priority === "P1") {
      chips.push(el("span", `hub-label-chip is-${priority.toLowerCase()}`, priority));
    }

    // A label that names the priority would say it twice.
    const others = labels.filter((label) => label.toLowerCase() !== priority?.toLowerCase());
    for (const label of others.slice(0, MOST_LABELS)) {
      const chip = el("span", "hub-label-chip", label);
      chip.title = label;
      chips.push(chip);
    }
    if (others.length > MOST_LABELS) {
      const more = el("span", "hub-label-chip", `+${others.length - MOST_LABELS}`);
      more.title = others.slice(MOST_LABELS).join(", ");
      chips.push(more);
    }

    return chips;
  }

  function cardNode({ lane, from }, nowSecs, hues) {
    const node = el("div", `board-card group-${lane.group} tone-${lane.tone}`);
    node.setAttribute("role", "listitem");
    node.dataset.unifiedId = lane.id;
    node.dataset.focusKey = `row:${lane.id}`;
    node.tabIndex = -1;
    node.addEventListener("keydown", (event) => {
      if (event.target !== node || event.key !== "Enter") return;

      event.preventDefault();
      onOpen(lane);
    });

    const title = laneTitle(lane, { named, cameFrom: from });
    node.addEventListener("click", (event) => {
      const button = event.target.closest("button");
      if (!button || button === title) onOpen(lane);
    });

    const head = el("div", "board-head");
    const tag = el("span", "line-tag num", laneTag(lane));
    const repo = ui.repoOfLane?.(lane);
    if (repo) {
      tag.classList.add("is-repo", `repo-hue-${hues.get(repo)}`);
      const name = el("span", "line-repo", repo);
      name.title = repo;
      tag.prepend(name, " ");
    }
    head.append(laneKind(lane), tag);
    if (from) head.append(el("span", "board-from", `from ${from}`));
    const mark = laneMark(lane);
    if (mark) head.append(mark);

    node.append(head, title);
    const chips = chipsOf(lane);
    if (chips.length > 0) {
      const row = el("div", "board-chips");
      row.append(...chips);
      node.append(row);
    }

    if (lane.blocked) node.append(blockedNode(lane.blocked));
    else if (lane.why) node.append(el("p", "board-why", lane.why));

    // One not started has no step to show, and a press anywhere opens it.
    if (lane.group !== "next" || stepsOf(lane).some(({ state }) => state !== "upcoming")) {
      const foot = el("div", "board-foot");
      foot.append(stepsNode(lane), laneAct(lane, nowSecs, acts));
      node.append(foot);
    }

    return node;
  }

  function columnNode({ id, label, stage, cards }, { nowSecs, hues, doneCount }) {
    const column = el("section", "board-column");
    column.dataset.column = id;
    column.classList.toggle("is-empty", cards.length === 0);

    const more = id === "done" && doneCount > cards.length;
    const head = el("h2", "board-column-head");
    const icon = stage ? uiIcon(STAGE_ICON[stage], "", STAGE_KIND[stage]) : uiIcon("check");
    const count = el("span", "num", more ? `${cards.length} of ${doneCount}` : `${cards.length}`);
    if (more) count.title = `The latest ${cards.length}`;
    head.append(icon, el("span", "board-column-name", label), count);

    const meter = el("div", "board-meter");
    meter.setAttribute("aria-hidden", "true");
    for (const { tone, count: many } of tonesOf(cards)) {
      const part = el("span", `tone-${tone}`);
      part.style.flexGrow = String(many);
      meter.append(part);
    }

    const list = el("div", "board-cards");
    list.setAttribute("role", "list");
    list.setAttribute("aria-label", label);
    list.append(...cards.map((card) => cardNode(card, nowSecs, hues)));
    column.append(head, meter, list);

    return column;
  }

  // What the lights mean, with how many cards have each.
  function drawLegend() {
    const lanes = ui.columns.flatMap(({ cards }) => cards.map(({ lane }) => lane));
    const parts = LINE_GROUPS.filter(({ id }) => id !== "done").map(({ id, label, tone }) => {
      const part = el("span", `line-group tone-${tone}`, label);
      part.append(el("span", "num", String(lanes.filter(({ group }) => group === id).length)));

      return part;
    });
    legend.replaceChildren(...parts);
  }

  // Where each card stands on screen, by its id, with its column; none while nothing is seen.
  function placesNow() {
    const places = new Map();
    for (const node of columnsEl.querySelectorAll(".board-card")) {
      const box = node.getBoundingClientRect();
      if (box.width === 0) continue;

      const column = node.closest(".board-column").dataset.column;
      places.set(node.dataset.unifiedId, { box, column });
    }

    return places;
  }

  // Moves each card from where it stood in `before` to where it is now. One that changed its
  // column flies over the board, as its own column would cut it; one new to the board fades in.
  function glideFrom(before) {
    if (before.size === 0 || isStill()) return;

    for (const node of columnsEl.querySelectorAll(".board-card")) {
      const was = before.get(node.dataset.unifiedId);
      if (!was) {
        node.animate({ opacity: [0, 1], scale: ["0.96", "1"] }, GLIDE);
        continue;
      }

      const box = node.getBoundingClientRect();
      const dx = was.box.left - box.left;
      const dy = was.box.top - box.top;
      if (Math.abs(dx) < 1 && Math.abs(dy) < 1) continue;

      if (was.column === node.closest(".board-column").dataset.column) {
        node.animate({ translate: [`${dx}px ${dy}px`, "0 0"] }, GLIDE);
      } else fly(node, was.box, box);
    }
  }

  function fly(node, from, to) {
    const ghost = ghostOf(node, to);
    root.append(ghost);

    const dx = from.left - to.left;
    const dy = from.top - to.top;
    const flight = ghost.animate({ translate: [`${dx}px ${dy}px`, "0 0"] }, GLIDE);
    node.animate({ opacity: [0, 0] }, GLIDE);
    const done = () => ghost.remove();
    flight.finished.then(done, done);
  }

  // As the timeline's `render` (line-view.js), of the same lanes.
  function render(lanes, options) {
    if (drag.isOn()) {
      ui.owed = [lanes, options];

      return;
    }

    const { onlyMine = false, manyRepos = false, openRepo = "", repos = [], calm } = options;
    const { doneCount = 0 } = options;
    const columns = boardOf(lanes, { onlyMine });
    const nowSecs = Date.now() / 1000;
    const digest = JSON.stringify([
      manyRepos,
      openRepo,
      repos,
      doneCount,
      Math.floor(nowSecs / 60),
      calm.dataset.digest,
      columns.map(({ cards }) =>
        cards.map(({ lane: { item, node, ...lane }, from }) => {
          const { isDraft, priority, labels } = item?.hubItem ?? {};

          return [lane, from, node?.key, isDraft, priority, labels, stepsOf({ item })];
        }),
      ),
    ]);
    syncClock(lanes.some((lane) => lane.liveFrom !== null));
    if (digest === ui.digest) return;

    ui.digest = digest;
    const settling = settlingOf(ui.lanes, lanes);
    ui.lanes = lanes;
    ui.columns = columns;
    ui.repoOfLane = manyRepos ? (lane) => repoOf(lane, openRepo) : null;
    root.dataset.mood = moodOf(lanes);
    drawLegend();

    const names = lanes.map((lane) => repoOf(lane, openRepo)).filter(Boolean);
    const hues = manyRepos ? repoHues([...repos, ...names]) : new Map();
    const isBare = columns.every(({ cards }) => cards.length === 0);
    const before = placesNow();
    const scrolled = new Map(
      [...columnsEl.querySelectorAll(".board-column")].map((column) => [
        column.dataset.column,
        column.querySelector(".board-cards").scrollTop,
      ]),
    );
    const nodes = isBare
      ? [calm]
      : columns.map((column) => columnNode(column, { nowSecs, hues, doneCount }));

    const isTold =
      !isBare &&
      calm.classList.contains("is-pressing") &&
      !lanes.some((lane) => lane.group === "you");
    stateEl.hidden = !isTold;
    keepFocus(stateEl, () => stateEl.replaceChildren(...(isTold ? [calm] : [])));

    columnsEl.classList.toggle("is-bare", isBare);
    columnsEl.style.gridTemplateColumns = isBare
      ? ""
      : columns.map(({ cards }) => (cards.length ? "minmax(232px, 1fr)" : "40px")).join(" ");
    keepFocus(columnsEl, () => columnsEl.replaceChildren(...nodes), { preventScroll: true });
    if (isBare) return;

    for (const column of nodes) {
      column.querySelector(".board-cards").scrollTop = scrolled.get(column.dataset.column) ?? 0;
    }
    for (const node of columnsEl.querySelectorAll(".board-card")) {
      const how = settling.get(node.dataset.unifiedId);
      if (!how) continue;

      node.classList.add("is-settling", how);
      once(node, "is-settling");
    }
    glideFrom(before);
  }

  function stop() {
    syncClock(false);
    // What a card in hand held back is drawn when the board is seen again.
    ui.owed = null;
    drag.cancel();
  }

  return {
    el: root,
    leadEl: lead,
    toolsEl: tools,
    render,
    stop,
    // Takes the cards away, for the timeline to stand here.
    clear() {
      stop();
      Object.assign(ui, { digest: null, lanes: [], columns: [] });
      columnsEl.replaceChildren();
    },
  };
}
