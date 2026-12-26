// The button that marks a draft pull request ready, wherever it is drawn, and what it asks first.

import { pill } from "./cockpit-parts.js";
import { el } from "./dom.js";
import { CONFIRM_AFTER_MS, actOnSecondClick } from "./second-click.js";

export const MARK_READY_LABEL = "Mark ready (starts CI)";

// What Mark ready reads once the draft's checks ran: marking it ready starts no CI then.
export const MARK_READY_RAN_LABEL = "Mark ready";

const markReadyLabel = (checksRan) => (checksRan ? MARK_READY_RAN_LABEL : MARK_READY_LABEL);

// Mark ready waits as long as every Merge does before a second click confirms (second-click.js).
export { CONFIRM_AFTER_MS };

const STANDING_SAYS = {
  none: {
    title: "not reviewed",
    tone: "you",
    armed: "Not reviewed · click again",
    why: "No review of it is on record.",
  },
  live: {
    title: "review running",
    tone: "work",
    armed: "Review runs · click again",
    why: "A review of it still runs.",
  },
  done: { title: "reviewed", tone: "done", armed: "", why: "" },
  stale: {
    title: "reviewed before the last commits",
    tone: "you",
    armed: "Review is old · click again",
    why: "Its review is of before the last commits.",
  },
  open: {
    title: "review found issues",
    tone: "you",
    armed: "Findings open · click again",
    why: "A review of it found what is still open.",
  },
  lane: {
    title: "reviewed in the lane",
    tone: "you",
    armed: "Lane review only · click again",
    why: "Only the lane that built it reviewed it.",
  },
};

export const saysOf = (standing) => {
  const says = STANDING_SAYS[standing?.state] ?? STANDING_SAYS.none;
  if (standing?.state !== "open") return says;

  if (standing.why === "changes") {
    return {
      ...says,
      title: "changes requested",
      armed: "Changes asked · click again",
      why: "Changes were requested in a review of it.",
    };
  }

  if (standing.why === "unpushed") {
    return {
      ...says,
      title: "fixes not on GitHub",
      armed: "Fixes not pushed · click again",
      why: "What its review fixed is not on GitHub.",
    };
  }

  const found = standing.findings;

  return { ...says, title: `${found} ${found === 1 ? "finding" : "findings"} open` };
};

// What Mark ready says of itself, so that nobody takes it for the review. `standing` is where
// the review stands (`reviewStandingOf`), `checksRan` whether any check ran on the draft.
export function markReadyTitle(standing, checksRan = false) {
  const what = checksRan
    ? "Promotes the draft on GitHub. Its checks already ran. It does not review the pull request."
    : "Promotes the draft on GitHub, which starts its CI. It does not review the pull request.";
  if (standing?.state === "done") return what;
  return `${what} ${saysOf(standing).why} A second click confirms.`;
}

// What Mark ready asks once it was clicked without a review that is done.
export function markReadyAsk(standing) {
  return saysOf(standing).armed;
}

// The button that marks a draft ready, named for what it does. It is the main one only when
// asked to be (`main`) and the review is done (`standing`): at any other standing it is never
// main, and its first click only asks, in the reason's own words. The review may have been
// done on GitHub, so it is asked, never refused. The second click runs `run`, unless it comes
// within [`CONFIRM_AFTER_MS`] of the first, and holding it down does nothing: the question is
// to be read. The focus leaving it, or [`ARMED_FOR_MS`] passing, takes the question back.
// `armKey` names the pull request (`markReadyArmKey`): a redraw between the two clicks draws
// it still asking, so the second click answers rather than asks again (second-click.js,
// `actOnSecondClick`). Only while it asks the same: a review that ends between the clicks
// asks anew, and the second click must not answer a question that was never read.
// Both wordings lie in the button, one over the other (cockpit.css, `.mark-ready-text`), so
// it keeps its width. Its `key` is the same whether it leads or not, so that the focus a
// redraw gives back by key never lands on it from another main button. `checksRan` is whether
// any check ran on the draft (`checksRanOn`): it then says nothing of starting CI.
export function markReadyPill({
  standing = null,
  main = false,
  checksRan = false,
  key = "mark-ready",
  armKey = null,
  run,
  disabled = false,
  clock = Date.now,
}) {
  const sure = standing?.state === "done";
  const leads = main && sure;
  const label = markReadyLabel(checksRan);
  const button = pill(label, sure ? run : null, {
    main: leads,
    tone: leads ? "cyan" : null,
    icon: "pr",
    key,
    disabled,
  });
  if (leads) button.classList.add("dock-main");
  button.classList.add("mark-ready");
  button.title = markReadyTitle(standing, checksRan);
  if (sure) return button;

  const text = button.lastChild;
  text.textContent = "";
  text.classList.add("mark-ready-text");
  text.append(
    el("span", "mark-ready-say", label),
    el("span", "mark-ready-ask", markReadyAsk(standing)),
  );
  const disarm = () => button.classList.remove("is-armed");
  actOnSecondClick(button, {
    armKey: armKey === null ? null : `${armKey}?${markReadyAsk(standing)}`,
    confirmAfter: CONFIRM_AFTER_MS,
    hold: false,
    clock,
    arm: () => button.classList.add("is-armed"),
    disarm,
    act: () => {
      disarm();
      run();
    },
  });

  return button;
}

// The `armKey` of the Mark ready of the pull request `pr` (`markReadyPill`), the same wherever
// it is drawn.
export function markReadyArmKey(pr) {
  return pr ? `mark-ready:${pr.repoPath}::${pr.number}` : null;
}
