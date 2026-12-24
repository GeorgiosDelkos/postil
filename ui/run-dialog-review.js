// The review of the run dialog (run-dialog.js): who reviewed a thread and what they found, and
// one finding whole.

import { fillInlineMarkdown, markdownView } from "./markdown-view.js";
import { el, plainButton, statusIcon } from "./dom.js";
import { agentLogoIcon } from "./ui-icons.js";
import { findingMemoryLink } from "./memory-tab.js";
import { iconKind, isLive, statusLine, statusWord } from "./run.js";
import { reviewOutcome, stageReason } from "./status.js";
import { section } from "./run-dialog-parts.js";

export function reviewViews({ cited, openMemory, openDetail, detailHeader }) {
  // The thread's latest review, under its tab: a card per reviewer and a card per finding with
  // its verdict (docs/design.md, "Reviews"). The Review button is in the action bar.
  function reviewPanel(view, review) {
    const part = section(`Reviewers · ${review.stages.length}`);
    const cards = el("div", "run-cards");
    const findingCards = el("div", "run-cards");
    for (const stage of review.stages) {
      const judges = review.reviewers > 1 && stage.review.reviewer === review.reviewers;
      const button = plainButton("run-card");
      button.append(statusIcon(iconKind(stage)), el("span", "run-id", stage.id));
      const logo = agentLogoIcon(stage.agent);
      if (logo) button.append(logo);
      button.append(
        el("span", "run-card-text", `${stage.agent} · ${judges ? "judges and fixes" : "proposes"}`),
        el("span", `run-entry-status tone-${statusLine(stage).tone}`, statusWord(stage)),
        el("span", "run-chevron", "›"),
      );
      button.addEventListener("click", () => openDetail({ kind: "run", id: stage.id }));
      cards.append(button);
      const reason = stageReason(stage);
      if (reason) cards.append(el("div", "run-notice", `${stage.id}: ${reason}`));
    }

    part.append(cards);
    for (const finding of review.findings) {
      const icon =
        { accepted: "addressed", rejected: "stopped", judging: "working" }[finding.verdict.word] ??
        "open";
      const button = plainButton(`run-card finding ${finding.verdict.word.replace(" ", "-")}`);
      button.title = finding.text;
      button.append(
        statusIcon(icon),
        el("span", "note-id", finding.id),
        el("span", "run-card-text", finding.text),
        el("span", "run-entry-status", finding.verdict.word),
        el("span", "run-chevron", "›"),
      );
      button.addEventListener("click", () =>
        openDetail({ kind: "finding", id: view.id, finding: finding.id }),
      );
      if (!finding.memory) {
        findingCards.append(button);
        continue;
      }

      // The memory's button goes beside the card, not in it: a button in a button gets both
      // clicks.
      const group = el("div", "run-card-group");
      const memoryLink = findingMemoryLink(
        finding.memory,
        cited.summary(finding.memory),
        openMemory,
      );
      group.append(button, memoryLink);
      findingCards.append(group);
    }

    // What they found first, then who found it.
    const found = review.findings.length;
    const parts = [];
    if (found) parts.push(section(`Findings · ${found}`, findingCards));
    else if (!review.stages.some((stage) => isLive(stage))) {
      const outcome = reviewOutcome(review);
      parts.push(
        el(
          "p",
          "muted",
          outcome.label === "Clean" ? "The reviewers found nothing." : outcome.emptyMessage,
        ),
      );
    }

    parts.push(part);
    for (const notice of review.notices) parts.push(el("div", "run-notice", notice));
    for (const problem of review.problems)
      parts.push(el("div", "run-notice", `A reviewer's findings could not be read: ${problem}`));

    return parts;
  }

  // A finding whole: what the reviewer found and proposed, where, and the judge's verdict.
  function findingDetail(view, finding) {
    const body = el("div", "note-dialog-body");
    const back = plainButton("button", `‹ ${view.id}`);
    back.addEventListener("click", () => openDetail({ kind: "run", id: view.id }));
    const nav = el("div", "run-detail-nav");
    const where = [
      finding.note,
      finding.path && (finding.line ? `${finding.path}:${finding.line}` : finding.path),
    ];
    nav.append(
      back,
      el("span", "", [`found by ${finding.from}`, ...where].filter(Boolean).join(" · ")),
    );
    body.append(nav, section("Finding", markdownView(finding.text)));
    if (finding.fix) body.append(section("Proposed fix", markdownView(finding.fix)));
    if (finding.memory) {
      const link = findingMemoryLink(finding.memory, cited.summary(finding.memory), openMemory);
      body.append(section("Team memory", link));
    }

    const verdict =
      finding.verdict.text ||
      {
        "not judged": "A single reviewer only proposes: no one judged it.",
        waiting: "The judging reviewer has not started yet.",
        judging: "The judging reviewer is at work.",
        "no word": "The judging reviewer ended without a line about it.",
      }[finding.verdict.word] ||
      finding.verdict.word;
    body.append(section("Verdict", fillInlineMarkdown(el("div", "run-detail-text"), verdict)));

    return [
      detailHeader(null, `${finding.id} · ${finding.verdict.word}`, `review of ${view.id}`),
      body,
    ];
  }

  return { reviewPanel, findingDetail };
}
