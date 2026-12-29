// Pure logic of the board, the timeline's other face: the same lanes (line-model.js) as cards in
// a column per step of the work. Postil moves the cards, as the work moves; this module says
// which column a card is in, where dragging one may lead, and where an arrow key goes.
// board-view.js draws it. Free of the DOM, so `node --test` tests it directly.

import { laneTag, orderLanes } from "./line-model.js";

// The columns, each with the stages of every kind of item (timeline-model.js) that stand in it.
// Their icons and inks are those of `stage`, as wherever that stage shows.
export const BOARD_COLUMNS = [
  { id: "triage", label: "Triage", stage: "triage", stages: ["triage", "notes"] },
  { id: "plan", label: "Plan", stage: "plan", stages: ["plan", "publish"] },
  {
    id: "build",
    label: "Build",
    stage: "implement",
    stages: ["implement", "fix", "run", "launch", "open_pr"],
  },
  { id: "review", label: "Review", stage: "review_ci", stages: ["review_ci", "peer_review"] },
  { id: "merge", label: "Merge", stage: "merge", stages: ["merge", "apply_or_pr"] },
  { id: "done", label: "Done", stage: null, stages: [] },
];

const COLUMN_OF = new Map(
  BOARD_COLUMNS.flatMap(({ id, stages }) => stages.map((stage) => [stage, id])),
);

// The stages the columns are named for.
const LEADS = new Set(BOARD_COLUMNS.map(({ stage }) => stage));

// The column `lane` stands in: that of the stage it is at.
export function columnOf(lane) {
  return lane.group === "done" ? "done" : (COLUMN_OF.get(lane.stage) ?? "triage");
}

// The stages of `lane` that are not skipped, each `{ id, title, state }`.
export function stepsOf(lane) {
  return (lane.item?.timeline?.stages ?? [])
    .filter((stage) => stage.state !== "skipped")
    .map(({ id, title, state }) => ({ id, title, state }));
}

// Where a card of `lane` may be dropped, by column: `{ stageId, says }`, the stage its item then
// opens at and what the drop does, in few words. Of a column's stages that are reached, the one
// it is named for leads. A drop starts nothing and moves no card: the button that does is on the
// page it opens. A step that is not reached yet has nothing to show,
// but for those an issue may start with: its plan, and its build, whose lane is picked in Triage.
export function dropsOf(lane) {
  const drops = new Map();
  if (!lane.item || lane.group === "done") return drops;

  const own = columnOf(lane);
  const isUnstarted = lane.kind === "issue" && own === "triage";
  for (const { id, state, title } of stepsOf(lane)) {
    const column = COLUMN_OF.get(id);
    if (!column || column === own) continue;

    if (state !== "upcoming") {
      if (!drops.has(column) || LEADS.has(id)) {
        drops.set(column, { stageId: id, says: `Go to ${title}` });
      }
    } else if (isUnstarted && id === "plan") drops.set(column, { stageId: id, says: "Plan it" });
    else if (isUnstarted && id === "implement") {
      drops.set(column, { stageId: "triage", says: "Pick a lane" });
    }
  }

  return drops;
}

// The columns with their cards, `{ lane, from }`, in the timeline's order: what waits for the
// engineer, the agents' work, what could start. One piece of work is one card: an issue that goes
// on in its pull request, and the notes or the plan it came from, are named on the card they led
// to (`from`, a tag) and have none of their own.
export function boardOf(lanes, { onlyMine = false } = {}) {
  const byId = new Map(lanes.map((lane) => [lane.id, lane]));
  const cards = lanes.filter(
    (lane) =>
      // An issue an agent is writing came from nothing: it is work of its own.
      (!lane.source || lane.writing) && !lane.handedOn && (!onlyMine || lane.group === "you"),
  );

  return BOARD_COLUMNS.map((column) => ({
    ...column,
    cards: orderLanes(cards.filter((lane) => columnOf(lane) === column.id)).map((lane) => {
      const parent = lane.from ? byId.get(lane.from) : null;

      return { lane, from: parent ? laneTag(parent) : "" };
    }),
  }));
}

// Runs of cards in one light, in their order, `{ tone, count }`: a column in one line.
export function tonesOf(cards) {
  const tones = [];
  for (const { lane } of cards) {
    const last = tones.at(-1);
    if (last?.tone === lane.tone) last.count += 1;
    else tones.push({ tone: lane.tone, count: 1 });
  }

  return tones;
}

// Where `key` leads from the card at `row` of column `at`, `{ at, row }`, or null where it leads
// nowhere. `counts` is how many cards each column holds; an empty one is passed over.
export function stepOnBoard(counts, { at, row }, key) {
  if (key === "Home") return { at, row: 0 };
  if (key === "End") return { at, row: counts[at] - 1 };

  const down = { ArrowUp: -1, ArrowDown: 1 }[key];
  if (down) {
    const to = row + down;

    return to >= 0 && to < counts[at] ? { at, row: to } : null;
  }

  const across = { ArrowLeft: -1, ArrowRight: 1 }[key];
  if (!across) return null;

  let to = at + across;
  while (counts[to] === 0) to += across;

  return counts[to] ? { at: to, row: Math.min(row, counts[to] - 1) } : null;
}
