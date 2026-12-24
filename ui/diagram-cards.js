// The cards the map shows in place of a diagram: none yet, or why it cannot be drawn.

import { el, plainButton } from "./dom.js";
import { svgEl } from "./diagram-svg.js";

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

// No analysis yet: who would make one, what it reads, and the one button that starts it.
// With other diagrams there, the kind shown has none yet: Analyze draws it, and the
// Architecture's top level again, in place of the one there is.
function emptyGlyph() {
  const svg = svgEl("svg", "map-empty-glyph", { viewBox: "0 0 24 24", "aria-hidden": "true" });
  svg.append(
    svgEl("rect", "", { x: "3", y: "3.5", width: "7", height: "5.5", rx: "1.5" }),
    svgEl("rect", "", { x: "14", y: "3.5", width: "7", height: "5.5", rx: "1.5" }),
    svgEl("rect", "", { x: "8.5", y: "15", width: "7", height: "5.5", rx: "1.5" }),
    svgEl("path", "", {
      d: "M10 6.25h4M6.5 9v2.25c0 1 .8 1.75 1.75 1.75h3.75V15M17.5 9v2.25c0 1-.8 1.75-1.75 1.75H12",
    }),
  );
  return svg;
}

export function emptyCard({ analyzer, kindName, uncommitted, busy, analyze: start }) {
  const card = el("div", "map-card map-empty");
  card.append(emptyGlyph());
  if (kindName) {
    card.append(
      el("h2", "map-empty-title", `No ${kindName} diagram yet`),
      el(
        "p",
        "",
        `Analyze has ${analyzer} read the last commit (HEAD), read-only, and draw the high-level Architecture and User Flow diagrams again, in place of those there are.`,
      ),
    );
  } else {
    card.append(
      el("h2", "map-empty-title", "No map of this repository yet"),
      el(
        "p",
        "",
        `${analyzer} reads the last commit (HEAD), read-only, and draws its systems architecture and end-to-end user flow.`,
      ),
    );
  }

  const count = uncommitted;
  if (count) {
    const changes = count === 1 ? "1 uncommitted change" : `${count} uncommitted changes`;
    card.append(el("p", "map-empty-note", `It does not see your ${changes}.`));
  }

  const analyze = plainButton("button primary map-analyze", "Analyze");
  analyze.disabled = busy;
  analyze.addEventListener("click", start);
  card.append(analyze);

  return card;
}

// Traces, with none yet: the box above asks for one.
export function noFlowCard() {
  const card = el("div", "map-card map-empty");
  card.append(
    emptyGlyph(),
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
