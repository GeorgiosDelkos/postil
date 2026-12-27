// A hunk as the changes view draws it: its lines, unified or side by side, with the notes, the
// comments and the findings beside them.

import { languageForPath, renderDiffText } from "./diff-parts.js";
import { countText, el, plainButton, seenCode } from "./dom.js";
import { labeledMarkdown, markdownView } from "./markdown-view.js";
import { findingMemories, findingMemoryLink } from "./memory-tab.js";
import { hunkRisk, intralinePair, intralinePairs } from "./patch.js";

// How many lines of one file, or of one step in Walkthrough order, are drawn before the rest
// waits for a click. Arbitrary: a few screens of a review, well below the thousands a
// regenerated lockfile brings, each of which is four elements.
export const LINES_SHOWN = 400;

// How many lines of a whole diff are drawn at first, so that one of many files does not build tens
// of thousands of elements: the files or steps after them wait behind a button.
export const INITIAL_LINE_BUDGET = 1200;

// `view` is the changes view's state (changes-view.js), and `viewEl` its element.
// `aim(element, file, hunk)` says what was drawn for a hunk, and `redraw(old, node)` puts a part
// drawn again in the old one's place. `commentCard(comment, line)` is the card of a comment on a
// line.
export function changesHunks({ view, viewEl, noteCard, commentCard, openMemory, aim, redraw }) {
  // The memories the findings name. Once a summary is read, it is set on the links in place: the
  // diff is not drawn again for it.
  const cited = findingMemories({
    onSettled: () => {
      for (const link of viewEl.querySelectorAll(".finding-memory[data-memory-id]")) {
        const id = link.dataset.memoryId;
        const summary = cited.summary(id);
        const text = summary ? `${id} · ${summary}` : id;
        if (link.textContent !== text) link.textContent = text;
      }
    },
  });

  function noHunks(file) {
    const text = file.tooLarge
      ? "Not shown: these changes are too large to show whole."
      : file.binary
        ? "A binary file: its change is not shown."
        : "No line changed: only the file's mode or its existence.";
    return el("div", "changes-notice changes-no-hunks", text);
  }

  // What `entries` have beside their lines that `nodes`, what is drawn of them, do not show yet:
  // the findings, the comments and the notes, counted in words.
  function hiddenMarks(entries, marks, nodes) {
    const countOf = (of) =>
      entries.reduce((sum, { file, hunk }) => {
        const placed = of(marks.get(file));
        const each = (hunk?.lines ?? []).map((line) =>
          line.new === null ? 0 : (placed.get(line.new)?.length ?? 0),
        );

        return sum + each.reduce((all, count) => all + count, 0);
      }, 0);
    const drawn = (selector) =>
      nodes.reduce((sum, node) => sum + node.querySelectorAll(selector).length, 0);
    const findings =
      countOf((mark) => mark.findings.placed) - drawn(".changes-notes > .changes-finding");
    const comments = countOf((mark) => mark.comments) - drawn(".changes-notes > .changes-comment");
    const notes =
      countOf((mark) => mark.notes) -
      drawn(".changes-notes > :not(.changes-finding, .changes-comment)");

    return [
      findings > 0 ? countText(findings, "finding") : null,
      comments > 0 ? countText(comments, "comment") : null,
      notes > 0 ? countText(notes, "note") : null,
    ].filter(Boolean);
  }

  // A button that draws more of a part, of which `count` lines are not drawn yet; `collapsed`
  // when that is every line of it, and `hidden` says what is beside them (`hiddenMarks`).
  function moreButton(count, more, { collapsed, hidden }) {
    const next =
      count > LINES_SHOWN
        ? `${LINES_SHOWN} ${collapsed ? "" : "more "}of ${count} lines`
        : `${collapsed ? "" : "the other "}${countText(count, "line")}`;
    const words = [`Show ${next}`, ...hidden].join(" · ");
    const button = plainButton("button changes-more", words);
    button.addEventListener("click", more);

    return button;
  }

  // One hunk in a wrapper of its own, so it can be drawn alone, folded and labeled: its header
  // with its rating (`risk`, null without a report), then up to `limit` of its lines with the
  // notes, comments and findings beside them (`marks`). A `mechanical` hunk starts folded to one
  // line with its counts, unless one of those is on it: nothing a reviewer wrote is hidden.
  // Returns the node, how many of `limit` it used (`drawn`), one when folded, and how many of the
  // hunk's lines it stands for (`accounted`), all of them when folded.
  function hunkView(file, hunk, { risk, marks, limit }) {
    const shownRisk = risk && hunkRisk(risk, hunk, marks.findings.placed);
    const block = el("div", "changes-hunk-block");
    block.dataset.path = file.path;
    block.dataset.oldStart = String(hunk.oldStart);
    aim(block, file, hunk);
    if (shownRisk) block.dataset.risk = shownRisk;
    const marked = hunk.lines.some(
      (line) => line.new !== null && (marks.notes.has(line.new) || marks.comments.has(line.new)),
    );
    if (shownRisk === "mechanical" && !marked && !view.opened.has(hunk)) {
      const count = (kind) => hunk.lines.filter((line) => line.kind === kind).length;
      const fold = plainButton("changes-hunk changes-fold");
      fold.title = "Show the hunk";
      fold.append(
        seenCode("span", "changes-hunk-header", hunk.header),
        el("span", "changes-stats", `+${count("add")} -${count("del")}`),
        riskLabel(shownRisk),
      );
      fold.addEventListener("click", () => {
        view.opened.add(hunk);
        redraw(block, hunkView(file, hunk, { risk, marks, limit: Infinity }).node);
      });
      block.append(fold);

      return { node: block, drawn: 1, accounted: hunk.lines.length };
    }

    const head = el("div", "changes-hunk");
    head.append(seenCode("span", "changes-hunk-header", hunk.header));
    if (shownRisk) head.append(riskLabel(shownRisk));
    block.append(head);
    const append = view.diffMode === "split" ? appendSplitLines : appendLines;
    const used = append(block, file, hunk.lines, marks, limit);

    return { node: block, drawn: used, accounted: used };
  }

  // Appends up to `limit` of `lines` to `block`, one row each, and returns how many.
  function appendLines(block, file, lines, marks, limit) {
    const pairs = intralinePairs(lines, limit);
    const drawn = lines.slice(0, limit);
    drawn.forEach((line, index) => {
      block.append(lineRow(file, line, pairs.get(index) ?? null));
      appendMarks(block, marks, line.new);
    });

    return drawn.length;
  }

  // Appends `lines` to `block` side by side, a run of removed lines beside the added ones after
  // it, up to about `limit`: a row is not cut in two. Returns how many it drew.
  function appendSplitLines(block, file, lines, marks, limit) {
    let drawn = 0;
    const appendRow = (left, right) => {
      const changed = left && right && left !== right ? intralinePair(left.text, right.text) : null;
      const row = el("div", "changes-split-row");
      row.append(
        splitCell(file, left, "old", changed?.old ?? null),
        splitCell(file, right, "new", changed?.new ?? null),
      );
      block.append(row);
      if (right) appendMarks(block, marks, right.new);
      drawn += left && right && left !== right ? 2 : 1;
    };

    let at = 0;
    const run = (kind) => {
      const start = at;
      while (lines[at]?.kind === kind) at += 1;

      return lines.slice(start, at);
    };
    while (at < lines.length && drawn < limit) {
      if (lines[at].kind === "context") {
        appendRow(lines[at], lines[at]);
        at += 1;
        continue;
      }

      const removed = run("del");
      const added = run("add");
      const rows = Math.max(removed.length, added.length);
      for (let row = 0; row < rows && drawn < limit; row += 1) {
        appendRow(removed[row] ?? null, added[row] ?? null);
      }
    }

    return drawn;
  }

  // The cards of the notes, comments and findings on new-side line `number` of a hunk (`marks`),
  // under its row in `block`; nothing for a line with none, or with no new side (`number` null).
  function appendMarks(block, marks, number) {
    if (number === null) return;

    const placedNotes = marks.notes.get(number);
    const placedComments = marks.comments.get(number);
    const placedFindings = marks.findings.placed.get(number);
    if (!placedNotes && !placedComments && !placedFindings) return;

    const cards = el("div", "changes-notes");
    for (const note of placedNotes ?? []) cards.append(noteCard(note));
    for (const comment of placedComments ?? []) cards.append(commentCard(comment, number));
    for (const finding of placedFindings ?? []) cards.append(findingCard(finding));
    block.append(cards);
  }

  function splitCell(file, line, side, range) {
    if (!line) return el("div", "changes-split-cell empty");

    const cell = el("div", `changes-split-cell ${line.kind}`);
    cell.append(side === "new" ? noteNumber(file, line) : oldNumber(line));
    cell.append(renderDiffText(line.text, range, languageForPath(file.path)));

    return cell;
  }

  function riskLabel(risk) {
    return el("span", `changes-risk ${risk}`, risk);
  }

  function findingCards(findings) {
    const cards = el("div", "changes-notes changes-loose");
    for (const finding of findings) cards.append(findingCard(finding));
    return cards;
  }

  // A reviewer's finding (src/review.rs) as a card, with the judge's verdict when there is one.
  function findingCard(finding) {
    const card = el("div", "note changes-finding");
    const head = el("div", "note-where");
    const place = finding.path
      ? `${finding.path}${finding.line ? `:${finding.line}` : ""}`
      : "the whole change";
    head.append(
      el("span", "changes-finding-verdict", finding.verdict?.word ?? ""),
      el("span", "note-place", place),
      el("span", "note-id", finding.id),
    );
    card.append(head, markdownView(finding.text));
    if (finding.fix) card.append(labeledMarkdown("Proposed fix", finding.fix, "md-soft"));
    if (finding.memory) {
      const link = findingMemoryLink(finding.memory, cited.summary(finding.memory), openMemory);
      link.dataset.memoryId = finding.memory;
      card.append(link);
    }

    return card;
  }

  function lineRow(file, line, range) {
    const row = el("div", `changes-line ${line.kind}`);
    const sign = { add: "+", del: "-", context: " " }[line.kind];
    row.append(
      oldNumber(line),
      // Only a line that is in the file now can carry a new note.
      line.new === null ? el("span", "changes-number", "") : noteNumber(file, line),
      el("span", "changes-sign", sign),
      renderDiffText(line.text, range, languageForPath(file.path)),
    );

    return row;
  }

  function oldNumber(line) {
    return el("span", "changes-number", String(line.old ?? ""));
  }

  // The new side's number of `line`, a button that writes a comment or a note on it (the view's
  // one click listener, in changes-view.js, reads where from the button).
  function noteNumber(file, line) {
    const button = plainButton("changes-number new", String(line.new));
    button.title = `Write a ${view.takes ? "comment" : "note"} on ${file.path}:${line.new}`;
    button.dataset.path = file.path;
    button.dataset.line = String(line.new);
    button.dataset.snippet = line.text;

    return button;
  }

  return { cited, noHunks, hiddenMarks, moreButton, hunkView, riskLabel, findingCards };
}
