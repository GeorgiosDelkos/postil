// Draws the timeline (line-model.js): a ruler, one 48 px lane per open item in the groups You,
// Agents, Up next and Done, and the Now line every lane's head sits on. With more than one
// repository, a group's lanes stand together by repository under a small head
// (line-groups.js). A lane that came from another stands under it, and a line drops into it
// from the other's where it began. The lanes are drawn again only when what they show changed;
// a running clock alone is written in place.

import { el, keepFocus, plainButton } from "./dom.js";
import { once, rolled } from "./motion.js";
import { uiIcon } from "./ui-icons.js";
import { byRepository, repoHues, repoOf, repoSections } from "./line-groups.js";
import {
  LINE_GROUPS,
  LINE_RANGES,
  STAGE_ICON,
  STAGE_KIND,
  laneTag,
  moodOf,
  placeOnLine,
  rangeOf,
  shortAge,
} from "./line-model.js";
import {
  blockedNode,
  doneMark,
  laneAct,
  laneClocks,
  laneKind,
  laneMark,
  laneTitle,
  settlingOf,
} from "./line-parts.js";

// How far apart the coming stages stand, in px: the grid's 8, six times.
const STEP = 48;
// A lane's height, and how wide the line that drops from one lane into the next turns, in px.
const LANE = 48;
const FORK = 16;
// How soon after a lane began its first work counts as beginning with it, as a part of the axis:
// about as long as the turn is wide.
const JOINS = 0.02;
const SVG = "http://www.w3.org/2000/svg";

const onAxis = (place) => `calc((100% - var(--line-future)) * ${place.toFixed(4)})`;

// The icon of a lane's head: its stage's, in the ink of what the stage makes, or what the lane
// was for one that led to another. One that only says how the lane stands has no ink.
function headIcon(lane) {
  if (lane.source) return uiIcon(lane.kind, "", lane.kind);

  if (lane.group === "done" && lane.tone !== "fail")
    return uiIcon(lane.tone === "rest" ? "close" : "check");

  if (lane.tone === "fail") return uiIcon("alertCircle");
  if (lane.ask === "Answer") return uiIcon("note", "", "");

  return uiIcon(STAGE_ICON[lane.stage] ?? "issue", "", STAGE_KIND[lane.stage]);
}

// The axis of `range` as it is at `nowSecs`: where a time (Unix seconds) stands on it, from 0 to 1,
// its age in one short word, and the oldest time on it.
function axisAt(nowSecs, range) {
  const minutesSince = (secs) => (nowSecs - secs) / 60;

  return {
    nowSecs,
    oldest: nowSecs - range.minutes * 60,
    place: (secs) => placeOnLine(minutesSince(secs), range.minutes),
    age: (secs) => shortAge(minutesSince(secs)),
  };
}

// Colours `node` as the work of `span`: in the ink of what its stage makes, or red once it failed.
function inkAs(node, span) {
  if (span.failed) node.classList.add("tone-fail");
  else node.dataset.kind = STAGE_KIND[span.stage] ?? "run";
}

// When `span` ended: now for one still running, its start for one whose end is not known.
const endOf = (span, axis) => (span.live ? axis.nowSecs : (span.to ?? span.from));

// `join` is where the line that drops into this lane runs into its own, as a CSS length, or null
// for a lane without one: a stretch of work begins there at the earliest, so the two are one line.
function spanNode(span, axis, join) {
  const end = endOf(span, axis);
  const left = axis.place(span.from);
  const right = axis.place(end);
  const node = el("span", `line-span${span.live ? " is-live" : ""}`);
  inkAs(node, span);
  const start = join === null ? onAxis(left) : `max(${onAxis(left)}, ${join})`;
  node.style.left = start;
  // A hair short of the next one, so two stages in a row read as two.
  node.style.width = `calc(${onAxis(Math.max(right - 0.003, left))} - ${start})`;
  const took = span.live || span.to !== null ? shortAge((end - span.from) / 60) : "";
  const stage =
    { review_ci: "Review", plan: "Plan", fix: "Fix", run: "Run" }[span.stage] ?? "Build";
  node.title = [stage, span.agent, took].filter(Boolean).join(" · ");

  return node;
}

// Every drawn fork's gradient needs a name no other in the page has.
let forks = 0;

// The line from the lane `rise` lanes above down into this one: down from the other's seam,
// and round into this one's, which begins there. It fades on the way, from the lane's colour at
// the knot to that of what it meets: `span`, the work that began with the lane, or its seam
// where there is none (cockpit.css paints the two ends).
function forkNode(lane, rise, span) {
  const height = rise * LANE;
  const svg = document.createElementNS(SVG, "svg");
  svg.setAttribute("class", `line-fork tone-${lane.tone}`);
  svg.setAttribute("viewBox", `0 0 ${FORK} ${height}`);
  svg.setAttribute("aria-hidden", "true");
  svg.style.height = `${height}px`;

  // In the drawing's own units: its first stretch runs straight down and so has a box of no
  // width, which a gradient laid over the box would not paint.
  const fade = document.createElementNS(SVG, "linearGradient");
  fade.id = `line-fork-fade-${(forks += 1)}`;
  fade.setAttribute("gradientUnits", "userSpaceOnUse");
  for (const [name, value] of Object.entries({ x1: 0, y1: 0, x2: 0, y2: height }))
    fade.setAttribute(name, String(value));

  for (const [offset, end] of [
    ["0", "line-fork-from"],
    ["1", "line-fork-into"],
  ]) {
    const stop = document.createElementNS(SVG, "stop");
    stop.setAttribute("offset", offset);
    stop.setAttribute("class", end);
    if (span && offset === "1") {
      stop.classList.add("is-span");
      inkAs(stop, span);
    }

    fade.append(stop);
  }

  const path = document.createElementNS(SVG, "path");
  path.setAttribute("d", `M0 0L0 ${height - FORK}Q0 ${height} ${FORK} ${height}`);
  path.setAttribute("stroke", `url(#${fade.id})`);
  const knot = document.createElementNS(SVG, "circle");
  knot.setAttribute("r", "2.5");
  svg.append(fade, path, knot);

  return svg;
}

// `rise` is how many lanes above the one this lane came from stands, or 0 for none.
function trackNode(lane, axis, rise = 0) {
  const track = el("div", "line-track");
  const seam = el("span", "line-seam");
  track.append(seam);
  if (lane.source && lane.ended !== null) {
    // Its line ends where what it led to takes over.
    seam.style.right = `calc(100% - ${onAxis(axis.place(lane.ended))})`;
  }

  // The line drops in where this lane began, when that is known and on the axis: one from
  // before it was there all along, and the names alone say what it came from.
  const began = rise > 0 ? lane.born : null;
  let join = null;
  if (began !== null && began >= axis.oldest) {
    const at = onAxis(axis.place(began));
    join = `calc(${at} + ${FORK}px)`;
    seam.style.left = join;
    const first = lane.past.find((span) => endOf(span, axis) >= began);
    const joins = first && axis.place(first.from) - axis.place(began) <= JOINS;
    const fork = forkNode(lane, rise, joins ? first : null);
    fork.style.left = at;
    track.append(fork);
  }

  for (const span of lane.past) {
    const end = endOf(span, axis);
    if (end < axis.oldest) continue;

    // Work over before the lane began (a review of the notes behind it) stands when it was.
    track.append(spanNode(span, axis, end < began ? null : join));
  }

  if (lane.group === "you" && lane.since !== null) {
    const from = axis.place(lane.since);
    const wait = el("span", `line-span is-waiting tone-${lane.tone}`);
    wait.style.left = onAxis(from);
    wait.style.width = onAxis(1 - from);
    wait.title = `Waiting ${axis.age(lane.since)}`;
    track.append(wait);
  } else if (lane.past.length === 0 && lane.born !== null && lane.group === "next") {
    const dot = el("span", "line-born");
    dot.style.left = onAxis(axis.place(lane.born));
    dot.title = `Opened ${axis.age(lane.born)} ago`;
    track.append(dot);
  }

  const head = el("span", `line-head tone-${lane.tone}`);
  head.style.left = onAxis(lane.ended === null ? 1 : axis.place(lane.ended));
  head.title = lane.why;
  head.append(headIcon(lane));
  if (lane.source) head.append(doneMark());
  track.append(head);
  // What blocks an issue stands where its next stages would (#296): it does not go on before.
  if (lane.blocked) {
    track.append(blockedNode(lane.blocked));

    return track;
  }

  lane.next.forEach((stage, index) => {
    const step = el("span", "line-next");
    step.style.setProperty("--at", String(index + 1));
    step.title = `Then ${stage.title}`;
    step.append(uiIcon(STAGE_ICON[stage.id] ?? "issue", "", STAGE_KIND[stage.id]));
    track.append(step);
  });

  return track;
}

export function lineView({ host, onOpen, onClear, onStop, onRange }) {
  const ui = { digest: null, lanes: [], range: rangeOf("1d"), repoOfLane: null };
  const acts = { named, onOpen, onClear, onStop };

  const root = el("section", "line");
  root.setAttribute("aria-label", "Timeline");
  const ruler = el("div", "line-ruler");
  const lead = el("div", "line-lead");
  const ranges = el("div", "segmented");
  ranges.setAttribute("role", "group");
  ranges.setAttribute("aria-label", "Time range");
  const rangeButtons = LINE_RANGES.map((range) => {
    const button = plainButton("segment", range.id);
    button.title = range.label;
    button.addEventListener("click", () => onRange(range.id));
    ranges.append(button);

    return button;
  });
  const ticks = el("div", "line-ticks");
  const tools = el("div", "line-tools");
  lead.append(ranges);
  ruler.append(lead, ticks, tools);
  const lanesEl = el("div", "line-lanes");
  // Up and Down step through the lanes, from one's name to the next one's, or from lane to lane
  // where the lane itself has the focus (`backToLine`, hub-selection.js); Home and End go to the
  // ends.
  lanesEl.addEventListener("keydown", (event) => {
    if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;

    const lanes = [...lanesEl.querySelectorAll(".line-lane")];
    const at = lanes.indexOf(event.target.closest(".line-lane"));
    if (at < 0) return;

    const to = { ArrowUp: at - 1, ArrowDown: at + 1, Home: 0, End: lanes.length - 1 }[event.key];
    if (to === undefined) return;

    event.preventDefault();
    const next = lanes[to];
    if (event.target === lanes[at]) next?.focus();
    else next?.querySelector(".line-title").focus();
  });
  const syncClock = laneClocks(lanesEl);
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

  // `rise` is how many lanes above the one this lane came from, `parent`, stands; 0 for none.
  // `repo` is the lane's repository, when there is more than one, else null: `{ name, hue,
  // under }`, `under` true when it stands under that repository's head, which names it already.
  function laneNode(lane, axis, repo, rise = 0, parent = null) {
    const node = el("div", `line-lane group-${lane.group}`);
    if (rise > 0) {
      node.classList.add("is-continued");
      node.style.setProperty("--depth", String(lane.depth ?? 1));
      node.style.setProperty("--rise", String(rise));
    }

    node.setAttribute("role", "listitem");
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
    const title = laneTitle(lane, { named, cameFrom: parent ? named(parent) : "" });
    // The whole lane opens it, its track too; its buttons say their own.
    node.addEventListener("click", (event) => {
      const button = event.target.closest("button");
      if (!button || button === title) onOpen(lane);
    });
    const tag = el("span", "line-tag num", laneTag(lane));
    // Under its repository's head the number is enough, in the head's colour; a lane that
    // stands under another repository's work names its own.
    if (repo) tag.classList.add("is-repo", `repo-hue-${repo.hue}`);
    if (repo && !repo.under) tag.prepend(el("span", "line-repo", repo.name), " ");
    const mark = laneMark(lane);
    if (mark) tag.prepend(mark, " ");

    if (rise > 0) who.append(el("span", `line-elbow tone-${lane.tone}`));
    who.append(laneKind(lane), title, tag);
    node.append(who, trackNode(lane, axis, rise), laneAct(lane, axis.nowSecs, acts));

    return node;
  }

  // A lane's tag for a reader, with its repository when there is more than one (`repoOfLane`), as
  // a reader who moves from lane to lane skips the heads.
  function named(lane) {
    const repo = ui.repoOfLane?.(lane);
    return repo ? `${repo} ${laneTag(lane)}` : laneTag(lane);
  }

  // A repository's head inside a group: its name in its colour, no focus stop.
  function repoHead({ repo, hue }) {
    const head = el("h3", `line-repo-group repo-hue-${hue}`, repo);
    head.dataset.repo = repo;
    return head;
  }

  // `calm` is the node that stands where what waits would, when nothing does.
  // `doneCount` is how many are finished, of which `lanes` may hold the latest alone. `openRepo`
  // is the open project's name: its lanes stand first in a group, and finished lanes are its.
  // `repos` names the repositories shown, which share out the colours (repoHues).
  function render(
    given,
    {
      rangeId,
      onlyMine = false,
      manyRepos = false,
      openRepo = "",
      repos = [],
      calm,
      doneCount = 0,
    },
  ) {
    const lanes = manyRepos ? byRepository(given, openRepo) : given;
    const hues = manyRepos
      ? repoHues([...repos, ...lanes.map((lane) => repoOf(lane, openRepo)).filter(Boolean)])
      : new Map();
    const nowMs = Date.now();
    const range = rangeOf(rangeId);
    const digest = JSON.stringify([
      range.id,
      onlyMine,
      manyRepos,
      openRepo,
      [...hues],
      doneCount,
      Math.floor(nowMs / 60_000),
      calm.dataset.digest,
      lanes.map(({ item, node, ...lane }) => [lane, item?.hubItem?.isDraft, node?.key]),
    ]);
    syncClock(lanes.some((lane) => lane.liveFrom !== null));
    if (digest === ui.digest) return;

    ui.digest = digest;
    const settling = settlingOf(ui.lanes ?? [], lanes);
    ui.lanes = lanes;
    ui.range = range;
    ui.repoOfLane = manyRepos ? (lane) => repoOf(lane, openRepo) : null;
    root.dataset.mood = moodOf(lanes);
    drawTicks();
    const axis = axisAt(nowMs / 1000, range);
    const parts = [];
    for (const group of LINE_GROUPS) {
      if (onlyMine && group.id !== "you") continue;

      // A lane stands with what it came from or led to, in the group of the most pressing.
      const mine = lanes.filter((lane) => (lane.shelf ?? lane.group) === group.id);
      if (mine.length === 0) {
        if (group.id === "you") parts.push(calm);
        continue;
      }

      const head = el("h2", `line-group tone-${group.tone}`, group.label);
      const more = group.id === "done" && doneCount > mine.length;

      // Those that stand here for another's sake are not counted as the group's own.
      const own = mine.filter((lane) => lane.group === group.id).length;
      const count = rolled(
        el("span", "num", more ? `${own} of ${doneCount}` : `${own}`),
        `group:${group.id}`,
      );
      if (more) count.title = `The latest ${own}`;
      head.append(count);
      parts.push(head);

      // A repository's lanes under its head; a piece of work is never split between two.
      const sections = manyRepos ? repoSections(mine, openRepo, hues) : [{ repo: "", lanes: mine }];
      for (const section of sections) {
        if (section.repo) parts.push(repoHead(section));
        const rows = section.lanes.map((lane, at) => {
          const name = repoOf(lane, openRepo);
          const repo =
            manyRepos && name ? { name, hue: hues.get(name), under: name === section.repo } : null;
          const above = lane.from
            ? section.lanes.findLastIndex((each, i) => i < at && each.id === lane.from)
            : -1;
          const node =
            above < 0
              ? laneNode(lane, axis, repo)
              : laneNode(lane, axis, repo, at - above, section.lanes[above]);
          // Its one moment, in this drawing alone (`.is-settling` in cockpit.css).
          if (settling.has(lane.id)) {
            node.classList.add("is-settling", settling.get(lane.id));
            once(node, "is-settling");
          }

          return node;
        });
        const list = el("div", "line-list");
        list.setAttribute("role", "list");
        list.setAttribute("aria-label", [group.label, section.repo].filter(Boolean).join(", "));
        list.append(...rows);
        parts.push(list);
      }
    }

    const scroll = lanesEl.scrollTop;
    keepFocus(lanesEl, () => lanesEl.replaceChildren(...parts));
    lanesEl.scrollTop = scroll;
  }

  return {
    el: root,
    leadEl: lead,
    toolsEl: tools,
    render,
    stop: () => syncClock(false),
    // Focuses the first lane, or the last, for `key` Down or Up pressed with the focus nowhere:
    // from there on they step through the lanes. Returns whether there is one.
    enter(key) {
      const lanes = lanesEl.querySelectorAll(".line-lane");
      const lane = { ArrowDown: lanes[0], ArrowUp: lanes[lanes.length - 1] }[key];
      lane?.focus();

      return Boolean(lane);
    },
    // Takes the lanes away, for the board to stand here.
    clear() {
      syncClock(false);
      Object.assign(ui, { digest: null, lanes: [] });
      lanesEl.replaceChildren();
    },
  };
}
