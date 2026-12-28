// The cards the map shows in place of a diagram: none yet, or why it cannot be drawn.

import { el, plainButton } from "./dom.js";

// A card that says only `text`.
export function textCard(text) {
  return el("div", "map-card", text);
}

// The analysis file cannot be used: the server's reason, and Start over, which moves the
// file to the Trash, so the next analysis starts from nothing (docs/review-assist-plan.md,
// 8.1, "Edge cases"). Refused while an analysis runs here, whose merge would write anew.
export function errorCard({ error, busy, startOver }) {
  const card = el("div", "map-card map-error");
  card.append(el("p", "", error));
  const over = plainButton("button map-start-over", "Start over");
  over.title = "Moves the analysis file to the Trash, where you can get it back";
  over.disabled = busy;
  over.addEventListener("click", () => startOver());
  card.append(over);

  return card;
}

// No analysis yet: who would make one, what it reads, and the one button that starts it. With
// other diagrams there, `kindName` is the kind that has none yet: Analyze draws it, and the
// Architecture's top level again, in place of the one there is.
export function emptyCard({ analyzer, kindName, uncommitted, busy, analyze }) {
  const title = kindName ? `No ${kindName} diagram yet` : "No map of this repository yet";
  const text = kindName
    ? `Analyze has ${analyzer} read the last commit (HEAD), read-only, and draw the high-level Architecture and User Flow diagrams again, in place of those there are.`
    : `${analyzer} reads the last commit (HEAD), read-only, and draws its systems architecture and end-to-end user flow.`;
  const card = el("div", "map-card map-empty");
  card.append(el("h2", "map-empty-title", title), el("p", "", text));
  if (uncommitted) {
    const changes =
      uncommitted === 1 ? "1 uncommitted change" : `${uncommitted} uncommitted changes`;
    card.append(el("p", "map-empty-note", `It does not see your ${changes}.`));
  }

  const button = plainButton("button primary map-analyze", "Analyze");
  button.disabled = busy;
  button.addEventListener("click", analyze);
  card.append(button);

  return card;
}

// Traces, with none yet: the box above asks for one.
export function noFlowCard() {
  const card = el("div", "map-card map-empty");
  card.append(
    el("h2", "map-empty-title", "No trace yet"),
    el(
      "p",
      "",
      "Ask above how something happens, or choose Trace from here on a node or in the code. The Analyzer traces it through the last commit, read-only, as ordered steps.",
    ),
  );
  return card;
}

export function dagreCard(load) {
  const card = el("div", "map-card map-error");
  card.append(el("p", "", "The map's layout library did not load."));
  const retry = plainButton("button map-retry", "Retry");
  retry.addEventListener("click", load);
  card.append(retry);

  return card;
}
