// What a lane shows alike on the timeline (line-view.js) and on the board (board-view.js): its
// icon, its title, its marks, what holds it back, and what can be done with it.

import { el, plainButton, webUrl } from "./dom.js";
import { clockText, shortAge } from "./line-model.js";
import { agentLogoIcon, uiIcon } from "./ui-icons.js";

const KIND = {
  issue: { icon: "issue", label: "Issue" },
  pr: { icon: "pr", label: "Pull request" },
  plan: { icon: "plan", label: "Plan" },
  thread: { icon: "terminal", label: "Run" },
  note: { icon: "note", label: "Notes" },
  "open-notes": { icon: "note", label: "Notes" },
};

const kindOf = (lane) => KIND[lane.kind] ?? KIND.thread;

// The button that names `lane` and opens it, by its title. `cameFrom` is the tag of the lane it
// came from, or "".
export function laneTitle(lane, { named, cameFrom = "" }) {
  const title = plainButton("line-title", lane.title);
  title.title = `${lane.title}\n${lane.why}`;
  title.dataset.focusKey = `lane:${lane.id}`;

  // A plan's tag names it a plan already (`planTag`).
  const what = lane.kind === "plan" ? "" : `${kindOf(lane).label} `;
  const came = cameFrom ? `, from ${cameFrom}` : "";
  const begun = lane.isUnposted ? ". Your review is not posted" : "";
  title.setAttribute(
    "aria-label",
    `${what}${named(lane)}${came}: ${lane.title}. ${lane.why}${begun}`,
  );

  return title;
}

// The small check on the ring of a head that is done, whose icon says what it was.
export function doneMark() {
  const mark = el("span", "done-mark");
  mark.append(uiIcon("check"));

  return mark;
}

// The icon of what `lane` is.
export function laneKind(lane) {
  const kind = kindOf(lane);
  const icon = el("span", "line-kind");
  icon.title = kind.label;
  const draft = lane.kind === "pr" && lane.item?.hubItem?.isDraft;
  icon.append(uiIcon(draft ? "prDraft" : kind.icon));

  return icon;
}

// What a review asked for or begun is marked with, or null.
export function laneMark(lane) {
  const [mark, about] = lane.isUnposted
    ? ["Unposted", "Your review of it is not posted"]
    : lane.isAsked
      ? ["Asked", "Someone waits for your review"]
      : [];
  if (!mark) return null;

  const marked = el("span", "line-asked", mark);
  marked.title = about;

  return marked;
}

// The lanes of `lanes` that came to an end since `before` was drawn, each with how: `tone-done`
// for one now among the finished, `tone-fail` for one that broke. A lane not drawn before has
// no moment, since nobody saw it at work.
export function settlingOf(before, lanes) {
  const was = new Map(before.map((lane) => [lane.id, lane]));
  const settling = new Map();
  for (const lane of lanes) {
    const old = was.get(lane.id);
    if (!old) continue;

    if (lane.tone === "fail" && old.tone !== "fail") settling.set(lane.id, "tone-fail");
    else if (lane.group === "done" && old.group !== "done") settling.set(lane.id, "tone-done");
  }

  return settling;
}

// "Blocked by api#4", a link to the blocking issue's page when there is one. Its click opens
// that page alone, not the lane too.
export function blockedNode(blocked) {
  const href = webUrl(blocked.url);
  const node = el(href ? "a" : "span", "line-blocked");
  if (href) {
    node.href = href;
    node.rel = "noopener noreferrer";
    node.addEventListener("click", (event) => event.stopPropagation());
  }

  node.title = blocked.title;
  node.append(uiIcon("alertCircle"), el("span", "line-blocked-text", blocked.text));

  return node;
}

// The end of a lane or the foot of a card: the clock and the agent of work under way, when the
// finished ended, or the button that says what is asked. `named(lane)` is the lane's tag for a
// reader; `onClear` and `onStop` are null where nothing can be deleted or stopped.
export function laneAct(lane, nowSecs, { named, onOpen, onClear, onStop }) {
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
    // An issue an agent is writing is no item to open and stop from: its lane stops it.
    if (lane.writing && onStop) {
      const stop = plainButton("icon-button line-clear line-stop");
      stop.title = "Stop writing it: no issue is opened";
      stop.setAttribute("aria-label", `Stop writing the issue: ${lane.title}`);
      stop.append(uiIcon("close"));
      stop.addEventListener("click", (event) => {
        event.stopPropagation();
        stop.disabled = true;
        onStop(lane);
      });
      act.append(stop);
    }

    return act;
  }

  if (lane.group === "done") {
    if (lane.ended !== null) {
      act.append(el("span", "num", shortAge((nowSecs - lane.ended) / 60)));
    }
    // Where another lane's work came from is not a thing of its own to delete.
    if (onClear && !lane.source) {
      const clear = plainButton("icon-button line-clear");
      clear.append(uiIcon("trash"));
      onClear(clear, lane);
      act.append(clear);
    }

    return act;
  }

  const button = plainButton(`pill line-ask${lane.group === "you" ? ` tone-${lane.tone}` : ""}`);
  button.textContent = lane.ask;
  button.title = lane.why;
  button.dataset.focusKey = `ask:${lane.id}`;
  // The title names the lane for a reader; this is the same way in.
  button.setAttribute("aria-label", `${lane.ask} ${named(lane)}`);
  button.addEventListener("click", () => onOpen(lane));
  act.append(button);

  return act;
}

// Follows the running clocks in `host`; the text alone changes. Returns what starts them, given
// true, and stops them.
export function laneClocks(host) {
  let clock = null;
  const write = () => {
    const nowSecs = Date.now() / 1000;
    for (const node of host.querySelectorAll(".line-clock")) {
      node.textContent = clockText(nowSecs - Number(node.dataset.from));
    }
  };

  return (wanted) => {
    if (wanted === (clock !== null)) return;

    clearInterval(clock);
    clock = wanted ? setInterval(write, 1000) : null;
  };
}
