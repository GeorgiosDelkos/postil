// The review of the run dialog (run-dialog.js): who reviewed a thread and what they found, and
// one finding whole.

import { fillInlineMarkdown, markdownView } from "./markdown-view.js";
import { el, statusIcon } from "./dom.js";
import { agentLogoIcon } from "./ui-icons.js";
import { findingMemoryLink } from "./memory-tab.js";
import { iconKind, isLive, statusLine, statusWord } from "./run.js";
import { reviewOutcome, stageReason } from "./run-review.js";
import { detailNav, notice, openingCard, section } from "./run-dialog-parts.js";

const FINDING_ICON = { accepted: "addressed", rejected: "stopped", judging: "working" };

// What stands for the judge's words on a finding, by its verdict, when it has none.
const NO_VERDICT = {
  "not judged": "A single reviewer only proposes: no one judged it.",
  waiting: "The judging reviewer has not started yet.",
  judging: "The judging reviewer is at work.",
  "no word": "The judging reviewer ended without a line about it.",
};

export function reviewViews({ cited, openMemory, openDetail, detailHeader }) {
  // The thread's latest review, under its tab: a card per reviewer and a card per finding with
  // its verdict (docs/design.md, "Reviews"). The Review button is in the action bar.
  function reviewPanel(view, review) {
    const cards = el("div", "run-cards");
    for (const stage of review.stages) {
      cards.append(reviewerCard(stage, review.reviewers));
      const reason = stageReason(stage);
      if (reason) cards.append(notice(`${stage.id}: ${reason}`));
    }

    // What they found first, then who found it.
    const found = review.findings.length;
    const parts = [];
    if (found) {
      const findings = el("div", "run-cards");
      findings.append(...review.findings.map((finding) => findingCard(view, finding)));
      parts.push(section(`Findings · ${found}`, findings));
    } else if (!review.stages.some((stage) => isLive(stage))) {
      const { label, emptyMessage } = reviewOutcome(review);
      const none = label === "Clean" ? "The reviewers found nothing." : emptyMessage;
      parts.push(el("p", "muted", none));
    }

    return [
      ...parts,
      section(`Reviewers · ${review.stages.length}`, cards),
      ...review.notices.map(notice),
      ...review.problems.map((problem) =>
        notice(`A reviewer's findings could not be read: ${problem}`),
      ),
    ];
  }

  // The card of `stage`, one of `count` reviewers, which opens its run.
  function reviewerCard(stage, count) {
    const judges = count > 1 && stage.review.reviewer === count;
    const logo = agentLogoIcon(stage.agent);
    const parts = [
      statusIcon(iconKind(stage)),
      el("span", "run-id", stage.id),
      ...(logo ? [logo] : []),
      el("span", "run-card-text", `${stage.agent} · ${judges ? "judges and fixes" : "proposes"}`),
      el("span", `run-entry-status tone-${statusLine(stage).tone}`, statusWord(stage)),
    ];

    return openingCard("run-card", parts, () => openDetail({ kind: "run", id: stage.id }));
  }

  // The card of `finding` of the review of `view`, which opens it, with its memory beside it.
  function findingCard(view, finding) {
    const { word } = finding.verdict;
    const parts = [
      statusIcon(FINDING_ICON[word] ?? "open"),
      el("span", "note-id", finding.id),
      el("span", "run-card-text", finding.text),
      el("span", "run-entry-status", word),
    ];
    const card = openingCard(`run-card finding ${word.replace(" ", "-")}`, parts, () =>
      openDetail({ kind: "finding", id: view.id, finding: finding.id }),
    );
    card.title = finding.text;
    if (!finding.memory) return card;

    // The memory's button goes beside the card, not in it: a button in a button gets both
    // clicks.
    const group = el("div", "run-card-group");
    group.append(card, memoryLink(finding));

    return group;
  }

  const memoryLink = ({ memory }) => findingMemoryLink(memory, cited.summary(memory), openMemory);

  // A finding whole: what the reviewer found and proposed, where, and the judge's verdict.
  function findingDetail(view, finding) {
    const body = el("div", "note-dialog-body");
    const { note, path, line, from, verdict } = finding;
    const where = [`found by ${from}`, note, path && (line ? `${path}:${line}` : path)];
    body.append(
      detailNav(
        view.id,
        () => openDetail({ kind: "run", id: view.id }),
        where.filter(Boolean).join(" · "),
      ),
      section("Finding", markdownView(finding.text)),
    );
    if (finding.fix) body.append(section("Proposed fix", markdownView(finding.fix)));
    if (finding.memory) body.append(section("Team memory", memoryLink(finding)));

    const said = verdict.text || NO_VERDICT[verdict.word] || verdict.word;
    body.append(section("Verdict", fillInlineMarkdown(el("div", "run-detail-text"), said)));

    return [detailHeader(null, `${finding.id} · ${verdict.word}`, `review of ${view.id}`), body];
  }

  return { reviewPanel, findingDetail };
}
