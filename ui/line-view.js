// Draws the timeline (line-model.js): a ruler, one 48 px lane per open item in the groups You,
// Agents, Up next and Done, and the Now line every lane's head sits on. The lanes are drawn
// again only when what they show changed; a running clock alone is written in place.

import { agentLogoIcon, el, keepFocus, uiIcon } from "./dom.js";
import {
  LINE_GROUPS,
  LINE_RANGES,
  STAGE_ICON,
  clockText,
  laneTag,
  moodOf,
  placeOnLine,
  rangeOf,
  shortAge,
} from "./line-model.js";

const KIND = {
  issue: { icon: "issue", label: "Issue" },
  pr: { icon: "pr", label: "Pull request" },
  plan: { icon: "plan", label: "Plan" },
  thread: { icon: "terminal", label: "Run" },
  "open-notes": { icon: "note", label: "Notes" },
};

// How far apart the coming stages stand, in px: the grid's 8, six times.
const STEP = 48;

const onAxis = (place) => `calc((100% - var(--line-future)) * ${place.toFixed(4)})`;

export function headIconName(lane) {
  if (lane.group === "done" && lane.tone !== "fail")
    return lane.tone === "rest" ? "close" : "check";
  if (lane.tone === "fail") return "alertCircle";
  if (lane.ask === "Answer") return "note";
  return STAGE_ICON[lane.stage] ?? "issue";
}

function spanNode(span, lane, nowSecs, range) {
  const end = span.live ? nowSecs : (span.to ?? span.from);
  const left = placeOnLine((nowSecs - span.from) / 60, range.minutes);
  const right = placeOnLine((nowSecs - end) / 60, range.minutes);
  const tone = span.live ? "work" : span.failed ? "fail" : "done";
  const node = el("span", `line-span tone-${tone}${span.live ? " is-live" : ""}`);
  node.style.left = onAxis(left);
  // A hair short of the next one, so two stages in a row read as two.
  node.style.width = onAxis(Math.max(right - left - 0.003, 0));
  const took = span.live || span.to !== null ? shortAge((end - span.from) / 60) : "";
  const stage =
    { review_ci: "Review", plan: "Plan", fix: "Fix", run: "Run" }[span.stage] ?? "Build";
  node.title = [stage, span.agent, took].filter(Boolean).join(" · ");
  return node;
}

function trackNode(lane, nowSecs, range) {
  const track = el("div", "line-track");
  track.append(el("span", "line-seam"));
  const oldest = nowSecs - range.minutes * 60;
  for (const span of lane.past) {
    const end = span.live ? nowSecs : (span.to ?? span.from);
    if (end >= oldest) track.append(spanNode(span, lane, nowSecs, range));
  }
  if (lane.group === "you" && lane.since !== null) {
    const from = placeOnLine((nowSecs - lane.since) / 60, range.minutes);
    const wait = el("span", `line-span is-waiting tone-${lane.tone}`);
    wait.style.left = onAxis(from);
    wait.style.width = onAxis(1 - from);
    wait.title = `Waiting ${shortAge((nowSecs - lane.since) / 60)}`;
    track.append(wait);
  } else if (lane.past.length === 0 && lane.born !== null && lane.group === "next") {
    const dot = el("span", "line-born");
    dot.style.left = onAxis(placeOnLine((nowSecs - lane.born) / 60, range.minutes));
    dot.title = `Opened ${shortAge((nowSecs - lane.born) / 60)} ago`;
    track.append(dot);
  }
  const head = el("span", `line-head tone-${lane.tone}`);
  head.style.left = onAxis(
    lane.ended === null ? 1 : placeOnLine((nowSecs - lane.ended) / 60, range.minutes),
  );
  head.title = lane.why;
  head.append(uiIcon(headIconName(lane)));
  track.append(head);
  lane.next.forEach((stage, index) => {
    const step = el("span", "line-next");
    step.style.left = `calc(100% - var(--line-future) + ${(index + 1) * STEP}px)`;
    step.title = `Then ${stage.title}`;
    step.append(uiIcon(STAGE_ICON[stage.id] ?? "issue"));
    track.append(step);
  });
  return track;
}

export function lineView({ host, onOpen, onClear, onRange }) {
  const ui = { digest: null, lanes: [], range: rangeOf("1d"), clock: null };

  const root = el("section", "line");
  root.setAttribute("aria-label", "Timeline");
  const ruler = el("div", "line-ruler");
  const ranges = el("div", "segmented");
  ranges.setAttribute("role", "group");
  ranges.setAttribute("aria-label", "Time range");
  const rangeButtons = LINE_RANGES.map((range) => {
    const button = el("button", "segment", range.id);
    button.type = "button";
    button.title = range.label;
    button.addEventListener("click", () => onRange(range.id));
    ranges.append(button);
    return button;
  });
  const ticks = el("div", "line-ticks");
  const tools = el("div", "line-tools");
  ruler.append(ranges, ticks, tools);
  const lanesEl = el("div", "line-lanes");
  const now = el("div", "line-now");
  now.setAttribute("aria-hidden", "true");
  root.append(ruler, lanesEl, now);
  host.append(root);

  function drawTicks() {
    const nodes = ui.range.ticks.map((minutes, index) => {
      const tick = el("span", "line-tick", shortAge(minutes));
      tick.style.left = onAxis(placeOnLine(minutes, ui.range.minutes));
      if (index === 0) tick.classList.add("is-first");
      return tick;
    });
    const nowTick = el("span", "line-tick is-now", "Now");
    nowTick.style.left = onAxis(1);
    const then = el("span", "line-tick is-then", "Then");
    then.style.left = `calc(100% - var(--line-future) + ${STEP}px)`;
    ticks.replaceChildren(...nodes, nowTick, then);
    rangeButtons.forEach((button, index) =>
      button.setAttribute("aria-pressed", String(LINE_RANGES[index] === ui.range)),
    );
  }

  // Follows a running stage's clock; the text alone changes.
  function writeClocks() {
    const nowSecs = Date.now() / 1000;
    for (const node of lanesEl.querySelectorAll(".line-clock")) {
      node.textContent = clockText(nowSecs - Number(node.dataset.from));
    }
  }

  function syncClock(wanted) {
    if (wanted === (ui.clock !== null)) return;
    clearInterval(ui.clock);
    ui.clock = wanted ? setInterval(writeClocks, 1000) : null;
  }

  function actNode(lane, nowSecs) {
    const act = el("div", "line-act");
    if (lane.group === "work") {
      // Checks on GitHub and an evaluation are work whose start is not known.
      if (lane.liveFrom !== null) {
        const clock = el("span", "line-clock num", clockText(nowSecs - lane.liveFrom));
        clock.dataset.from = String(lane.liveFrom);
        act.append(clock);
      }
      const logo = agentLogoIcon(lane.agent);
      if (logo) act.append(logo);
      act.title = lane.agent ? `${lane.agent} is on it` : "Under way";
      return act;
    }
    if (lane.group === "done") {
      if (lane.ended !== null) {
        act.append(el("span", "num", shortAge((nowSecs - lane.ended) / 60)));
      }
      if (onClear) {
        const clear = el("button", "icon-button line-clear");
        clear.type = "button";
        clear.append(uiIcon("trash"));
        onClear(clear, lane);
        act.append(clear);
      }
      return act;
    }
    const button = el("button", `pill line-ask${lane.group === "you" ? ` tone-${lane.tone}` : ""}`);
    button.type = "button";
    button.textContent = lane.ask;
    button.title = lane.why;
    button.dataset.focusKey = `ask:${lane.id}`;
    // The title names the lane for a reader; this is the same way in.
    button.setAttribute("aria-label", `${lane.ask} ${laneTag(lane)}`);
    button.addEventListener("click", () => onOpen(lane));
    act.append(button);
    return act;
  }

  function laneNode(lane, nowSecs, manyRepos) {
    const kind = KIND[lane.kind] ?? KIND.thread;
    const node = el("div", `line-lane group-${lane.group}`);
    node.dataset.unifiedId = lane.id;
    // Coming back to the timeline focuses the lane itself, not a button, so Space still goes to
    // the next thing that waits; Enter opens it.
    node.tabIndex = -1;
    node.dataset.focusKey = `row:${lane.id}`;
    node.addEventListener("keydown", (event) => {
      if (event.target !== node || event.key !== "Enter") return;
      event.preventDefault();
      onOpen(lane);
    });
    const who = el("div", "line-who");
    const icon = el("span", "line-kind");
    icon.title = kind.label;
    const draft = lane.kind === "pr" && lane.item?.hubItem?.isDraft;
    icon.append(uiIcon(draft ? "prDraft" : kind.icon));
    const title = el("button", "line-title", lane.title);
    title.type = "button";
    title.title = `${lane.title}\n${lane.why}`;
    title.dataset.focusKey = `lane:${lane.id}`;
    title.setAttribute("aria-label", `${kind.label} ${laneTag(lane)}: ${lane.title}. ${lane.why}`);
    // The whole lane opens it, its track too; its buttons say their own.
    node.addEventListener("click", (event) => {
      const button = event.target.closest("button");
      if (!button || button === title) onOpen(lane);
    });
    const tag = el("span", "line-tag num", laneTag(lane));
    if (manyRepos && lane.repoName) {
      tag.prepend(el("span", "line-repo", lane.repoName), " ");
    }
    who.append(icon, title, tag);
    node.append(who, trackNode(lane, nowSecs, ui.range), actNode(lane, nowSecs));
    return node;
  }

  // `empty` is what stands in for lanes there are none of, a node or null.
  // `doneCount` is how many are finished, of which `lanes` may hold the latest alone.
  function render(
    lanes,
    { rangeId, onlyMine = false, manyRepos = false, empty = null, doneCount = 0 },
  ) {
    const nowMs = Date.now();
    const range = rangeOf(rangeId);
    const digest = JSON.stringify([
      range.id,
      onlyMine,
      manyRepos,
      doneCount,
      Math.floor(nowMs / 60_000),
      empty?.dataset.digest ?? null,
      lanes.map(({ item, node, ...lane }) => [lane, item?.hubItem?.isDraft, node?.key]),
    ]);
    syncClock(lanes.some((lane) => lane.liveFrom !== null));
    if (digest === ui.digest) return;
    ui.digest = digest;
    ui.lanes = lanes;
    ui.range = range;
    root.dataset.mood = moodOf(lanes);
    drawTicks();
    const parts = [];
    for (const group of LINE_GROUPS) {
      if (onlyMine && group.id !== "you") continue;
      const mine = lanes.filter((lane) => lane.group === group.id);
      if (mine.length === 0) {
        if (group.id === "you" && !empty) parts.push(allClear());
        continue;
      }
      const head = el("h2", `line-group tone-${group.tone}`, group.label);
      const more = group.id === "done" && doneCount > mine.length;
      const count = el("span", "num", more ? `${mine.length} of ${doneCount}` : `${mine.length}`);
      if (more) count.title = `The latest ${mine.length}`;
      head.append(count);
      parts.push(head, ...mine.map((lane) => laneNode(lane, nowMs / 1000, manyRepos)));
    }
    if (empty) parts.push(empty);
    const scroll = lanesEl.scrollTop;
    keepFocus(lanesEl, () => lanesEl.replaceChildren(...parts));
    lanesEl.scrollTop = scroll;
  }

  return {
    el: root,
    toolsEl: tools,
    render,
    stop: () => syncClock(false),
  };
}

function allClear() {
  const clear = el("div", "line-all-clear");
  const orb = el("span", "orb tone-work");
  orb.append(uiIcon("check"));
  clear.append(orb, el("strong", "", "All clear"), el("span", "", "Nothing needs you."));
  return clear;
}
