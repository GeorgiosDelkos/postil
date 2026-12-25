// The changes in Walkthrough order (docs/review-assist.md, "Guided walkthrough and risk"): the
// report's steps, each with its hunks, then the hunks no step names.

import { LINES_SHOWN } from "./changes-hunks.js";
import { el } from "./dom.js";
import { fillInlineMarkdown } from "./markdown-view.js";
import { hunkRisk } from "./patch.js";

// `view` is the changes view's state (changes-view.js), and the others are its functions
// and those of changes-hunks.js.
export function changesWalkthrough({
  view,
  fileHead,
  lineLimits,
  grow,
  aim,
  redraw,
  noHunks,
  hiddenMarks,
  moreButton,
  hunkView,
  riskLabel,
  findingCards,
}) {
  // The parts of the view: `groups` are the steps and `rest` what they leave (patch.js,
  // `walkthrough`), and `marks` the notes and findings on each of `files`.
  function walkthroughParts({ groups, rest }, files, marks) {
    const { byGroup, others } = looseFindings(groups, files, marks);
    const isEyes = ({ step, entries }) =>
      step.risk === "eyes" ||
      entries.some(
        ({ file, hunk }) => hunkRisk(step.risk, hunk, marks.get(file).findings.placed) === "eyes",
      );
    const namesChanges = (group) => group.entries.length > 0 || group.shownIn.length > 0;
    // Eyes first reorders the steps and hides none. One that names no changed line comes first
    // too when a finding shows in it.
    const first = view.eyesFirst
      ? groups.filter((group) => byGroup.has(group) || (namesChanges(group) && isEyes(group)))
      : [];
    const named = [
      ...first,
      ...groups.filter((group) => namesChanges(group) && !first.includes(group)),
    ];

    const limitOf = lineLimits(marks);
    const total = groups.length;
    const parts = named.map((group) =>
      stepView(
        group,
        total,
        marks,
        byGroup.get(group) ?? [],
        limitOf(group.entries, stepKey(group)),
      ),
    );
    if (rest.length || others.length) {
      parts.push(restView(rest, marks, others, limitOf(rest, "rest")));
    }

    // A step that names no changed line is listed last, so a wrong report is visible.
    for (const group of groups) {
      if (named.includes(group)) continue;
      parts.push(stepView(group, total, marks, byGroup.get(group) ?? [], LINES_SHOWN));
    }

    return parts;
  }

  // The findings with no changed line to sit beside: each shows in the first step that names
  // its file (`byGroup`), else with the hunks no step names (`others`).
  function looseFindings(groups, files, marks) {
    const byGroup = new Map();
    const others = [];
    for (const finding of view.shown.run.findings ?? []) {
      if (!finding.path) continue;

      const isPlaced = files.some(
        (file) => file.path === finding.path && marks.get(file).findings.placed.has(finding.line),
      );
      if (isPlaced) continue;

      const group = groups.find(({ step }) => step.path === finding.path);
      if (!group) others.push(finding);
      else if (byGroup.has(group)) byGroup.get(group).push(finding);
      else byGroup.set(group, [finding]);
    }

    return { byGroup, others };
  }

  const stepKey = (group) => `step:${group.number}`;

  function stepView(group, total, marks, findings, limit) {
    const { step, number, entries } = group;
    const lines = step.lines ? `:${step.lines.start}-${step.lines.end}` : "";
    const part = sectionView({
      title: `Step ${number} of ${total}`,
      risk: step.risk,
      place: `${step.path}${lines}`,
      findings,
      entries,
      marks,
      limit,
      more: () => {
        grow(stepKey(group));
        redraw(part, stepView(group, total, marks, findings, limit + LINES_SHOWN));
      },
      about: [
        step.why ? fillInlineMarkdown(el("div", "changes-why"), step.why) : null,
        shownElsewhere(group),
      ],
    });

    return part;
  }

  // What a step says when some or all of its changes are not drawn under it, or null.
  function shownElsewhere({ entries, shownIn }) {
    const earlier = shownIn.join(", ");
    let text = null;
    if (shownIn.length && entries.length) {
      text = `Some of its changes are shown in step ${earlier}.`;
    } else if (shownIn.length) text = `Shown in step ${earlier}.`;
    else if (!entries.length) text = "Names no changed lines.";

    return text && el("div", "changes-notice", text);
  }

  function restView(entries, marks, findings, limit) {
    const part = sectionView({
      title: "Not in the walkthrough",
      risk: "eyes",
      about: [el("div", "changes-why", "No step of the report names these changes.")],
      findings,
      entries,
      marks,
      limit,
      more: () => {
        grow("rest");
        redraw(part, restView(entries, marks, findings, limit + LINES_SHOWN));
      },
    });

    return part;
  }

  // A section of the walkthrough: its head, what is said `about` it, its loose findings and its
  // `entries`, up to `limit` lines of them. `more()` draws the next ones.
  function sectionView({ title, risk, place, about, findings, entries, marks, limit, more }) {
    const part = el("section", "changes-step");
    part.dataset.risk = risk;
    const head = el("header", "changes-step-head");
    head.append(el("span", "changes-step-number", title), riskLabel(risk));
    if (place) head.append(el("span", "changes-path", place));
    part.append(head, ...about.filter(Boolean));
    if (findings.length) part.append(findingCards(findings));
    part.append(...entriesView(entries, { marks, risk, limit, more }));

    return part;
  }

  // The entries of a section, each file's under its header, up to `limit` lines in all, then a
  // button for the lines left.
  function entriesView(entries, { marks, risk, limit, more }) {
    const nodes = [];
    let rows = null;
    let file = null;
    let drawn = 0;
    let left = 0;
    for (const entry of entries) {
      const { hunk } = entry;
      if (hunk && drawn >= limit) {
        left += hunk.lines.length;
        continue;
      }

      if (entry.file !== file) {
        file = entry.file;
        const box = el("div", "changes-file");
        rows = el("div", "changes-rows");
        box.append(fileHead(file), rows);
        nodes.push(box);
      }

      if (!hunk) {
        rows.append(noHunks(file));
        aim(rows.parentElement, file, null);
        continue;
      }

      const shown = hunkView(file, hunk, { risk, marks: marks.get(file), limit: limit - drawn });
      drawn += shown.drawn;
      left += hunk.lines.length - shown.accounted;
      rows.append(shown.node);
    }

    if (left > 0) {
      const hidden = hiddenMarks(entries, marks, nodes);
      nodes.push(moreButton(left, more, { collapsed: drawn === 0, hidden }));
    }

    return nodes;
  }

  return { walkthroughParts };
}
