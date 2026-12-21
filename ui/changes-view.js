// The changes view: what a run, or a thread of runs, changed, shown in the code pane over the
// open file (docs/design.md, "The changes view"). One unified diff per file, from the snapshot
// before the first run to the one after the last (`GET api/run/changes`), with each note
// beside the line its lines end on. A click on a line number of the new side opens a note
// composer under that line, in the diff, so the engineer writes the next note on the change
// itself; its "Open in file" writes it on the file instead.
// ui/patch.js reads the diff.
//
// A single run with the author's report shows in Walkthrough order (docs/review-assist.md,
// "Guided walkthrough and risk"): the report's steps, each with the hunks its lines overlap,
// then the hunks no step names. Each hunk shows its rating, `mechanical` hunks start folded,
// and a review's findings show beside their lines. Files order is the diff's own.

import { highlightDiffContainer, languageForPath, renderDiffText } from "./diff-parts.js";
import { fillInlineMarkdown, labeledMarkdown, markdownView } from "./markdown-view.js";
import { countText, el, isComposing, scrollSmoothly } from "./dom.js";
import { findingMemories, findingMemoryLink } from "./memory-tab.js";
import { onLines } from "./note-place.js";
import {
  findingsByLine,
  hunkRisk,
  intralinePair,
  intralinePairs,
  notesByLine,
  parsePatch,
  walkthrough,
} from "./patch.js";
import { segmented } from "./settings-controls.js";

// How many lines of one file, or of one step in Walkthrough order, are drawn before the rest
// waits for a click. Arbitrary: a few screens of a review, well below the thousands a
// regenerated lockfile brings, each of which is four elements.
const LINES_SHOWN = 400;

// Total initial rendered-line budget across all files/steps in a single diff so multi-file
// diffs do not build tens of thousands of DOM nodes up front; remaining files start collapsed
// behind a "Show file" button.
const INITIAL_LINE_BUDGET = 1200;

// Git could not read all of the working tree (a file it may not open, a repository with no
// commit in it).
export const NEW_FILES_LEFT_OUT =
  "Git could not read every new file here, so no new file is shown.";

// A diff as the server sends one (src/repo.rs, `PageDiff`), read for the view: its files, and
// whether the server stopped reading before its end or could not read the new files.
function readDiff({ patch, tooLarge, cutShort, newFilesLeftOut }) {
  return { files: parsePatch(patch, tooLarge), cutShort, newFilesLeftOut };
}

// `viewEl` is the view's element. `setHeader(title, meta, controls)` fills the code pane's header,
// `controls` being elements to show beside the meta; `notes()` gives the notes; `noteCard(note)`
// builds a note's card, which opens its dialog; `addNote(path, line, text)` writes a note on
// 1-based line `line` of `path`, in the file, starting from `text`;
// `saveInlineNote({ path, line, snippet, body })` saves a note written in the diff and resolves to
// null, or why it was refused; `onError(text)` shows a failure; `onClose()` runs when the view
// closes, to give the pane back to the file; `openMemory(id)` opens the team memory a finding
// names; `onDraftLetGo()` runs once a note written in the view is saved or discarded.
export function changesView({
  viewEl,
  setHeader,
  notes,
  noteCard,
  addNote,
  saveInlineNote,
  onError,
  onClose,
  openMemory,
  onDraftLetGo = () => {},
}) {
  // What is shown: `{ from, to, run, rawTitle }`, or null while the view is closed.
  let shown = null;
  let request = 0;

  // The diff once read: `{ files, cutShort, newFilesLeftOut, sinceNow }`, and `paths`, its
  // files' paths, once `notesKey` asked for them.
  let read = null;

  // "walkthrough" or "files", and whether steps rated `eyes` come first.
  let order = "files";
  let eyesFirst = false;

  // "unified" or "split" (side-by-side) diff rendering.
  let diffMode = "unified";

  // Paths marked "Viewed" by the engineer in the current diff session.
  let viewedFiles = new Set();

  // Active inline note composer inside the diff: `{ path, line, node } | null`.
  let inlineComposer = null;

  // The folded hunks a click opened, kept while the view shows the same changes.
  let opened = new Set();

  // The lines "Show more" added to a file (`file:<path>`), a step (`step:<number>`) or the
  // hunks no step names (`rest`), kept through a redraw while the view shows the same changes.
  let grown = new Map();

  // The index of the current step among the drawn `.changes-step` sections.
  let current = 0;

  // The memories the findings name: patch matching memory-link elements in place as each
  // summary settles instead of rebuilding the entire diff DOM.
  const cited = findingMemories({
    onSettled: () => {
      if (!read) return;
      for (const link of viewEl.querySelectorAll(".finding-memory[data-memory-id]")) {
        const id = link.dataset.memoryId;
        const summary = cited.summary(id);
        const text = summary ? `${id} · ${summary}` : id;
        if (link.textContent !== text) link.textContent = text;
      }
    },
  });

  // The `match(file, hunk)` of the latest `focusOn`, which says whether a hunk is wanted (`hunk`
  // null for a file with none): kept while these changes show, so every draw of them, a
  // memory's summary read or another order, draws the wanted hunks whole.
  let focus = null;

  // While `focusOn`'s draw runs, the first element drawn for a wanted hunk, which it scrolls
  // to; `aiming` keeps a later draw from scrolling.
  let aiming = false;
  let target = null;

  // Shows what runs `from` to `to` changed. `run` is `{ report, findings }` for a single run:
  // its author's report (null when it gave none) and its latest review's findings. Null for a
  // thread of several runs, which keeps Files order. With `match`, scrolled to the first hunk
  // it holds (`focusOn`): a click on a touched node of the change map. The same changes shown
  // already, between two snapshots, are not read again, and keep their order and the hunks
  // opened; compared with the files as they are now, they may have changed since, and are.
  // `focus` false is the view following its thread (app.js, `followChangesThread`): the focus
  // stays where it is, in the view when it was there, and the same runs read again as their
  // turn ended keep the order, the place scrolled to and the files ticked Viewed that read the
  // same: one that changed since it was ticked is to be read again.
  async function show(from, to, run = null, { match = null, focus: take = true } = {}) {
    if (shown && read && !read.sinceNow && shown.from === from && shown.to === to) {
      // A review that ended since brings its findings.
      const runChanged = shown.run !== run;
      shown.run = run;

      // A run whose report is no longer known (its cache let it go) has no steps to walk.
      if (order === "walkthrough" && !hasSteps()) {
        order = "files";
        current = 0;
      }

      if (take) viewEl.focus();
      if (match || runChanged || viewEl.childElementCount === 0) focusOn(match);

      return;
    }

    if (holdDraft("showing other changes")) return;

    const kept =
      !take && shown?.from === from && shown.to === to
        ? { viewed: viewedFiles, order, scroll: viewEl.scrollTop, files: fileTexts(read) }
        : null;
    const within = viewEl.contains(document.activeElement);
    closeInlineComposer();
    shown = { from, to, run };
    read = null;
    focus = null;
    opened = new Set();
    grown = new Map();
    viewedFiles = new Set();
    current = 0;
    eyesFirst = false;
    order = hasSteps() ? (kept?.order ?? "walkthrough") : "files";
    const asked = ++request;
    viewEl.hidden = false;
    setHeader(title(from, to), "", []);
    viewEl.replaceChildren(el("div", "empty", "Reading the changes…"));
    if (take || within) viewEl.focus();
    let reply;
    try {
      const query = `from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}`;
      const response = await fetch(`api/run/changes?${query}`);
      reply = response.ok ? await response.json() : { problem: await response.text() };
    } catch (error) {
      reply = { problem: String(error.message ?? error) };
    }

    // A newer show, or a close, while this was in flight.
    if (asked !== request || !shown) return;

    if (reply.problem) {
      viewEl.replaceChildren(el("div", "empty", reply.problem));
      onError(reply.problem);

      return;
    }

    read = { ...readDiff(reply), sinceNow: reply.after === null };
    if (kept) {
      const now = fileTexts(read);
      for (const path of kept.viewed) {
        if (now.has(path) && now.get(path) === kept.files.get(path)) viewedFiles.add(path);
      }
    }

    focusOn(match);
    if (kept) viewEl.scrollTop = kept.scroll;
  }

  // Each file of diff `diff` (`read`), by its path, as text to tell whether it changed.
  function fileTexts(diff) {
    return new Map((diff?.files ?? []).map((file) => [file.path, JSON.stringify(file)]));
  }

  // Draws the view and scrolls it to the first hunk `match(file, hunk)` holds, or to the first
  // file with no hunks it holds (`hunk` null), opened if folded and drawn whole wherever it
  // is, so neither a fold nor the `LINES_SHOWN` limit hides it, in this draw and the later ones
  // of these changes. With no match, draws only.
  function focusOn(match) {
    focus = match;
    target = null;
    if (match) {
      for (const file of read.files)
        for (const hunk of file.hunks) if (match(file, hunk)) opened.add(hunk);
    }

    aiming = true;
    draw();
    aiming = false;
    const scrollTarget = target;
    target = null;
    if (!scrollTarget) return;

    // `n` and `p` go on from what was scrolled to: its step, or in Files order its hunk.
    const step = scrollTarget.closest(".changes-step");
    if (step) {
      current = steps().indexOf(step);
      markCurrent();
    } else {
      const block = scrollTarget.closest(".changes-hunk-block");
      const blocks = [...viewEl.querySelectorAll(".changes-hunk-block")];
      if (block) current = blocks.indexOf(block);
    }

    requestAnimationFrame(() => {
      if (!scrollTarget.isConnected) return;
      const top =
        scrollTarget.getBoundingClientRect().top -
        viewEl.getBoundingClientRect().top +
        viewEl.scrollTop -
        paddingTop();
      scrollSmoothly(viewEl, top);
    });
  }

  // Whether `entries` (`{ file, hunk }`) are drawn whole: they hold the hunk a change-map click
  // scrolls to, or the line a note is being written on, which a redraw must not fold away with
  // its draft.
  function holdsFocus(entries) {
    const draft = inlineComposer;
    return entries.some(
      ({ file, hunk }) =>
        (focus && focus(file, hunk)) ||
        (draft &&
          hunk &&
          file.path === draft.path &&
          hunk.lines.some((line) => line.new === draft.line)),
    );
  }

  // The lines "Show more" added under `key` (`grown`), and one more page of them.
  const grownBy = (key) => grown.get(key) ?? 0;
  const grow = (key) => grown.set(key, grownBy(key) + LINES_SHOWN);

  // Whether any hunk in `entries` carries a placed note or finding: those files/steps are
  // exempt from collapsing under `INITIAL_LINE_BUDGET` so findings and notes are never hidden.
  function hasPlacedMarks(entries, marks) {
    return entries.some(({ file, hunk }) => {
      if (!hunk) return false;

      const fileMarks = marks.get(file);
      if (!fileMarks) return false;

      return hunk.lines.some(
        (line) =>
          line.new !== null &&
          (fileMarks.notes.has(line.new) || fileMarks.findings.placed.has(line.new)),
      );
    });
  }

  // `element`, drawn for `hunk` of `file`, is what `focusOn`'s draw scrolls to when it is the
  // first that `focus` asks for.
  function aim(element, file, hunk) {
    if (aiming && focus && !target && focus(file, hunk)) target = element;
  }

  // A file's hunks as entries, or the file alone when it has none.
  function entriesOf(file) {
    return file.hunks.length ? file.hunks.map((hunk) => ({ file, hunk })) : [{ file, hunk: null }];
  }

  function hasSteps() {
    return (shown.run?.report?.steps.length ?? 0) > 0;
  }

  function title(from, to) {
    return from === to ? `Changes in ${from}` : `Changes in ${from} to ${to}`;
  }

  function draw() {
    const { files, sinceNow, cutShort, newFilesLeftOut } = read;
    const added = files.reduce((sum, file) => sum + file.added, 0);
    const removed = files.reduce((sum, file) => sum + file.removed, 0);
    const count = files.length === 1 ? "1 file" : `${files.length} files`;
    setHeader(
      shown.rawTitle || title(shown.from, shown.to),
      `${count} · +${added} -${removed}`,
      controls(),
    );
    const parts = [];
    // The run is under way, or ended without a snapshot after it: the files as they are now
    // stand in for it, and may hold changes made since.
    if (sinceNow) {
      parts.push(
        el(
          "div",
          "changes-notice",
          "Compared with the files as they are now: the run has no snapshot after it.",
        ),
      );
    }

    if (newFilesLeftOut) parts.push(el("div", "changes-notice", NEW_FILES_LEFT_OUT));
    // The server stopped reading a diff of hundreds of megabytes: what it had read is here.
    if (cutShort) {
      parts.push(
        el(
          "div",
          "changes-notice",
          "These changes are too large to read whole: the files after these are not listed.",
        ),
      );
    }

    if (files.length === 0) parts.push(el("div", "empty", "No file changed."));
    const marks = marksOf(files);
    const guide = guideOf(files);
    const loose = (shown.run?.findings ?? []).filter(
      (finding) =>
        !finding.path || (order === "files" && !files.some((f) => f.path === finding.path)),
    );
    if (loose.length) parts.push(findingCards(loose));
    if (order === "walkthrough") parts.push(...walkthroughParts(guide, files, marks));
    else {
      const risks = risksOf(guide);
      let budget = INITIAL_LINE_BUDGET;
      for (const file of files) {
        const entries = entriesOf(file);
        const focused = holdsFocus(entries);
        const marked = !focused && hasPlacedMarks(entries, marks);
        const limit =
          (focused
            ? Infinity
            : marked
              ? LINES_SHOWN
              : budget > 0
                ? Math.min(LINES_SHOWN, budget)
                : 0) + grownBy(`file:${file.path}`);
        const total = file.hunks.reduce((sum, hunk) => sum + hunk.lines.length, 0);
        parts.push(fileView(file, marks, risks, limit));

        // A file ticked Viewed draws none of its lines, so it leaves them to the files below.
        const viewed = viewedFiles.has(file.path);
        if (!focused && !viewed && budget > 0) {
          budget = Math.max(0, budget - Math.min(total, limit));
        }
      }
    }

    const typing = inlineComposer?.node.contains(document.activeElement) ?? false;
    const findOpen = Boolean(diffFindBar && !diffFindBar.hidden);
    viewEl.replaceChildren(...(findOpen ? [diffFindBar, ...parts] : parts));
    drawnNotes = notesKey();
    placeComposer(typing);
    markCurrent();
    highlightVisibleDiff();
    if (findOpen) applyDiffFind();
  }

  // The line notes on the diff's files, as text: what the cards beside its lines are drawn from.
  let drawnNotes = null;
  function notesKey() {
    read.paths ??= new Set(read.files.map((file) => file.path));
    return JSON.stringify(notes().filter((note) => onLines(note) && read.paths.has(note.path)));
  }

  // The notes changed (app.js, `redrawNotes`): the view is drawn again when those on its files
  // did, or a note deleted, resolved or edited in its dialog would keep its card as it was.
  // Not under a note being written: a redraw moves its box, which ends an input method's
  // composition, and a run's updates would do so again and again. Drawn once it is let go.
  function notesChanged() {
    if (shown && read && !inlineComposer && notesKey() !== drawnNotes) draw();
  }

  // Lets go of the note being written, unsaved, and draws what `notesChanged` held back.
  function discardInlineComposer() {
    closeInlineComposer();
    notesChanged();
    onDraftLetGo();
  }

  // A note being written stays under its line through a redraw (a file ticked Viewed, the
  // order or the layout changed, more lines shown), with what was typed in it; it goes only
  // with its line.
  function placeComposer(typing) {
    const draft = inlineComposer;
    if (!draft) return;

    const number = [...viewEl.querySelectorAll("[data-path][data-line]")].find(
      (button) => button.dataset.path === draft.path && Number(button.dataset.line) === draft.line,
    );
    const row = number?.closest(".changes-line, .changes-split-row");
    if (row) {
      row.after(draft.node);
      if (typing) draft.node.querySelector("textarea")?.focus();
    } else {
      inlineComposer = null;
    }
  }

  // The header's controls: the order, and in Walkthrough order the rating's. Each gives focus
  // back to the view, which holds the keys, since the header is outside it.
  function controls() {
    const choose = (change) => (value) => {
      change(value);
      current = 0;
      draw();
      viewEl.focus();
    };
    const items = [];
    // Only show Walkthrough / Eyes-first controls when the diff actually has walkthrough steps,
    // instead of crowding the header with disabled ghost tabs.
    if (hasSteps()) {
      const orderControl = segmented(
        "changes-order",
        [
          ["walkthrough", "Walkthrough"],
          ["files", "Files"],
        ],
        order,
        choose((value) => (order = value)),
      );
      items.push(orderControl);
      if (order === "walkthrough") {
        const riskControl = segmented(
          "changes-risk",
          [
            ["all", "All"],
            ["eyes", "Eyes first"],
          ],
          eyesFirst ? "eyes" : "all",
          choose((value) => (eyesFirst = value === "eyes")),
        );
        items.push(riskControl);
      }
    }

    const modeControl = segmented(
      "changes-mode",
      [
        ["unified", "Unified"],
        ["split", "Split"],
      ],
      diffMode,
      choose((value) => (diffMode = value)),
    );
    items.push(modeControl);

    return items;
  }

  // The diff's side the working tree's lines, and so the notes', are on: a run's changes
  // start from the working tree, the working tree's own diff (`showRawDiff`) ends on it.
  function workingSide() {
    return shown.rawTitle ? "new" : "old";
  }

  // Each file's notes and findings by line, cached per `(files, notes, findings)`.
  let cachedMarks = null;
  function marksOf(files) {
    const all = notes();
    const findings = shown.run?.findings ?? [];
    if (
      cachedMarks &&
      cachedMarks.files === files &&
      cachedMarks.notes === all &&
      cachedMarks.findings === findings
    ) {
      return cachedMarks.value;
    }

    const value = new Map(
      files.map((file) => [
        file,
        {
          notes: notesByLine(file, all, workingSide()),
          findings: findingsByLine(file, findings),
        },
      ]),
    );
    cachedMarks = { files, notes: all, findings, value };

    return value;
  }

  let cachedGuide = null;
  function guideOf(files) {
    const steps = shown.run?.report?.steps ?? null;
    if (!steps) return null;

    if (cachedGuide && cachedGuide.files === files && cachedGuide.steps === steps) {
      return cachedGuide.value;
    }

    const value = walkthrough(files, steps);
    cachedGuide = { files, steps, value };

    return value;
  }

  // The rating of each hunk under the report: its step's, `eyes` for a hunk no step names.
  // Empty without a report, which rates nothing.
  function risksOf(guide) {
    const risks = new Map();
    if (!guide) return risks;

    for (const group of guide.groups)
      for (const { hunk } of group.entries) if (hunk) risks.set(hunk, group.step.risk);
    for (const { hunk } of guide.rest) if (hunk) risks.set(hunk, "eyes");

    return risks;
  }

  function walkthroughParts(guide, files, marks) {
    const { groups, rest } = guide;
    // A finding with no changed line to sit beside shows in the first step that names its
    // file, else with the hunks no step names.
    const looseFindings = new Map(groups.map((group) => [group, []]));
    const restFindings = [];
    for (const finding of shown.run.findings ?? []) {
      if (!finding.path) continue;

      const file = files.find((f) => f.path === finding.path);
      if (file && marks.get(file).findings.placed.has(finding.line)) continue;

      const group = groups.find((g) => g.step.path === finding.path);
      if (group) looseFindings.get(group).push(finding);
      else restFindings.push(finding);
    }

    const named = groups.filter((group) => group.entries.length || group.shownIn.length);
    const empty = groups.filter((group) => !group.entries.length && !group.shownIn.length);
    const isEyes = (group) =>
      group.step.risk === "eyes" ||
      looseFindings.get(group).length > 0 ||
      group.entries.some(({ file, hunk }) => {
        return hunkRisk(group.step.risk, hunk, marks.get(file).findings.placed) === "eyes";
      });
    // Eyes first reorders the steps and hides none.
    const ordered = eyesFirst
      ? [...named.filter(isEyes), ...named.filter((group) => !isEyes(group))]
      : named;
    let budget = INITIAL_LINE_BUDGET;
    const takeLimit = (entries, key) => {
      if (holdsFocus(entries)) return Infinity;

      const marked = hasPlacedMarks(entries, marks);
      const limit =
        (marked ? LINES_SHOWN : budget > 0 ? Math.min(LINES_SHOWN, budget) : 0) + grownBy(key);
      const total = entries.reduce((sum, entry) => sum + (entry.hunk?.lines.length ?? 0), 0);
      if (budget > 0) budget = Math.max(0, budget - Math.min(total, limit));

      return limit;
    };
    const parts = ordered.map((group) =>
      stepView(
        group,
        groups.length,
        { marks, findings: looseFindings.get(group) },
        takeLimit(group.entries, `step:${group.number}`),
      ),
    );
    if (rest.length || restFindings.length) {
      parts.push(restView(rest, marks, restFindings, takeLimit(rest, "rest")));
    }

    // A step that names no changed line is listed last, so a wrong report is visible.
    for (const group of empty) parts.push(stepView(group, groups.length, { marks, findings: [] }));

    return parts;
  }

  function stepView(group, total, { marks, findings }, limit = LINES_SHOWN) {
    const { step, number } = group;
    const part = el("section", "changes-step");
    part.dataset.risk = step.risk;
    const head = el("header", "changes-step-head");
    head.append(el("span", "changes-step-number", `Step ${number} of ${total}`));
    head.append(riskLabel(step.risk));
    const lines = step.lines ? `:${step.lines.start}-${step.lines.end}` : "";
    head.append(el("span", "changes-path", `${step.path}${lines}`));
    part.append(head);
    if (step.why) part.append(fillInlineMarkdown(el("div", "changes-why"), step.why));
    const earlier = group.shownIn.join(", ");
    if (group.shownIn.length && !group.entries.length) {
      part.append(el("div", "changes-notice", `Shown in step ${earlier}.`));
    } else if (group.shownIn.length) {
      part.append(el("div", "changes-notice", `Some of its changes are shown in step ${earlier}.`));
    } else if (!group.entries.length) {
      part.append(el("div", "changes-notice", "Names no changed lines."));
    }

    if (findings.length) part.append(findingCards(findings));
    const risks = new Map(group.entries.map(({ hunk }) => [hunk, step.risk]));
    const more = () => {
      grow(`step:${number}`);
      redraw(part, stepView(group, total, { marks, findings }, limit + LINES_SHOWN));
    };
    part.append(...entriesView(group.entries, { marks, risks, limit, more }));

    return part;
  }

  function restView(entries, marks, findings, limit = LINES_SHOWN) {
    const part = el("section", "changes-step");
    part.dataset.risk = "eyes";
    const head = el("header", "changes-step-head");
    head.append(el("span", "changes-step-number", "Not in the walkthrough"), riskLabel("eyes"));
    part.append(head);
    part.append(el("div", "changes-why", "No step of the report names these changes."));
    if (findings.length) part.append(findingCards(findings));
    const risks = new Map(entries.map(({ hunk }) => [hunk, "eyes"]));
    const more = () => {
      grow("rest");
      redraw(part, restView(entries, marks, findings, limit + LINES_SHOWN));
    };
    part.append(...entriesView(entries, { marks, risks, limit, more }));

    return part;
  }

  // The entries of a step, each file's under its header, up to `limit` lines in all, then a
  // button that calls `more()` to draw them all.
  function entriesView(entries, { marks, risks, limit, more }) {
    const nodes = [];
    let rows = null;
    let file = null;
    let drawn = 0;
    let accounted = 0;
    let total = 0;
    for (const entry of entries) {
      total += entry.hunk?.lines.length ?? 0;
      if (drawn >= limit && entry.hunk) continue;

      if (entry.file !== file) {
        file = entry.file;
        const box = el("div", "changes-file");
        box.append(fileHead(file));
        rows = el("div", "changes-rows");
        box.append(rows);
        nodes.push(box);
      }

      if (!entry.hunk) {
        rows.append(noHunks(file));
        aim(rows.parentElement, file, null);
        continue;
      }

      const risk = risks.get(entry.hunk) ?? null;
      const view = hunkView(file, entry.hunk, {
        risk,
        marks: marks.get(file),
        limit: limit - drawn,
      });
      drawn += view.drawn;
      accounted += view.accounted;
      rows.append(view.node);
    }

    if (accounted < total) {
      nodes.push(moreButton(total - accounted, more, { collapsed: drawn === 0 }));
    }

    return nodes;
  }

  function fileView(file, marks, risks, limit = LINES_SHOWN) {
    const part = el("section", "changes-file");
    part.append(
      fileHead(file, () => {
        const replacement = fileView(file, marks, risks, limit);
        redraw(part, replacement);
        const again = replacement.querySelector("input[data-viewed]");
        (again ?? viewEl).focus({ preventScroll: true });
      }),
    );
    const unplaced = marks.get(file).findings.unplaced;
    if (unplaced.length) part.append(findingCards(unplaced));
    if (file.binary || file.hunks.length === 0) {
      part.append(noHunks(file));
      aim(part, file, null);

      return part;
    }

    if (viewedFiles.has(file.path)) return part;

    const rows = el("div", "changes-rows");
    let drawn = 0;
    let accounted = 0;
    const total = file.hunks.reduce((sum, hunk) => sum + hunk.lines.length, 0);
    for (const hunk of file.hunks) {
      if (drawn >= limit) break;

      const risk = risks.get(hunk) ?? null;
      const view = hunkView(file, hunk, { risk, marks: marks.get(file), limit: limit - drawn });
      drawn += view.drawn;
      accounted += view.accounted;
      rows.append(view.node);
    }

    part.append(rows);
    if (accounted < total) {
      part.append(
        moreButton(
          total - accounted,
          () => {
            grow(`file:${file.path}`);
            redraw(part, fileView(file, marks, risks, limit + LINES_SHOWN));
          },
          { collapsed: drawn === 0 },
        ),
      );
    }

    return part;
  }

  function fileHead(file, onToggleViewed = null) {
    const head = el("header", "changes-file-head");
    const status = { added: "new", deleted: "deleted", modified: "" }[file.status];
    head.append(el("span", "changes-path", file.path));
    if (status) head.append(el("span", `changes-status ${file.status}`, status));
    head.append(el("span", "changes-stats", `+${file.added} -${file.removed}`));
    // Files order alone folds a file ticked Viewed: Walkthrough order draws steps, not files.
    if (order !== "files") return head;

    const viewedLabel = el("label", "changes-viewed");
    const checkbox = document.createElement("input");
    checkbox.type = "checkbox";
    checkbox.checked = viewedFiles.has(file.path);
    checkbox.dataset.viewed = file.path;
    checkbox.addEventListener("change", () => {
      // A file ticked Viewed draws no lines, and a note being written under one would go.
      if (checkbox.checked && inlineComposer?.path === file.path && holdDraft("folding its file")) {
        checkbox.checked = false;
        return;
      }
      if (checkbox.checked) viewedFiles.add(file.path);
      else viewedFiles.delete(file.path);
      if (onToggleViewed) {
        onToggleViewed();
      } else {
        draw();
        const again = [...viewEl.querySelectorAll("input[data-viewed]")].find(
          (node) => node.dataset.viewed === file.path,
        );
        (again ?? viewEl).focus({ preventScroll: true });
      }
    });
    viewedLabel.append(checkbox, el("span", "", "Viewed"));
    head.append(viewedLabel);

    return head;
  }

  function noHunks(file) {
    const text = file.tooLarge
      ? "Not shown: these changes are too large to show whole."
      : file.binary
        ? "A binary file: its change is not shown."
        : "No line changed: only the file's mode or its existence.";
    return el("div", "changes-notice changes-no-hunks", text);
  }

  function moreButton(count, more, { collapsed = false } = {}) {
    const label = collapsed
      ? count > LINES_SHOWN
        ? `Show ${LINES_SHOWN} of ${count} lines`
        : `Show ${countText(count, "line")}`
      : count > LINES_SHOWN
        ? `Show ${LINES_SHOWN} more of ${count} lines`
        : `Show the other ${countText(count, "line")}`;
    const button = el("button", "button changes-more", label);
    button.type = "button";
    button.addEventListener("click", more);

    return button;
  }

  // One hunk in a wrapper of its own, so it can be drawn alone, folded and labeled: its header
  // with its rating (`risk`, null without a report), then up to `limit` of its lines with the
  // notes and findings beside them (`marks`). A `mechanical` hunk starts folded to one line
  // with its counts, unless a note or a finding is on it: nothing a reviewer wrote is hidden.
  // Returns the node and how many of `limit` it used: all its lines when folded, which stand
  // for them.
  function hunkView(file, hunk, { risk, marks, limit }) {
    const shownRisk = risk && hunkRisk(risk, hunk, marks.findings.placed);
    const block = el("div", "changes-hunk-block");
    block.dataset.path = file.path;
    block.dataset.oldStart = String(hunk.oldStart);
    aim(block, file, hunk);
    if (shownRisk) block.dataset.risk = shownRisk;
    const marked = hunk.lines.some((line) => line.new !== null && marks.notes.has(line.new));
    if (shownRisk === "mechanical" && !marked && !opened.has(hunk)) {
      const added = hunk.lines.filter((line) => line.kind === "add").length;
      const removed = hunk.lines.filter((line) => line.kind === "del").length;
      const fold = el("button", "changes-hunk changes-fold");
      fold.type = "button";
      fold.title = "Show the hunk";
      fold.append(
        el("span", "changes-hunk-header", hunk.header),
        el("span", "changes-stats", `+${added} -${removed}`),
        riskLabel(shownRisk),
      );
      fold.addEventListener("click", () => {
        opened.add(hunk);
        redraw(block, hunkView(file, hunk, { risk, marks, limit: Infinity }).node);
      });
      block.append(fold);

      return { node: block, drawn: 1, accounted: hunk.lines.length };
    }

    const head = el("div", "changes-hunk");
    head.append(el("span", "changes-hunk-header", hunk.header));
    if (shownRisk) head.append(riskLabel(shownRisk));
    block.append(head);
    let used = 0;
    if (diffMode === "split") {
      used = appendSplitLines(block, file, hunk.lines, marks, limit);
    } else {
      const pairs = intralinePairs(hunk.lines, limit);
      for (let i = 0; i < hunk.lines.length; i += 1) {
        if (used >= limit) break;

        const line = hunk.lines[i];
        used += 1;
        block.append(lineRow(file, line, pairs.get(i) ?? null));
        appendMarks(block, marks, line.new);
      }
    }

    return { node: block, drawn: used, accounted: used };
  }

  // Progressively syntax-colors visible diff lines using `POST api/highlight/batch` per file
  // language, preserving intraline `<mark class="changes-intraline">` highlights.
  let highlightSeq = 0;
  function highlightVisibleDiff() {
    const seq = ++highlightSeq;
    highlightDiffContainer(viewEl, {
      isStale: () => seq !== highlightSeq,
    });
  }

  function appendSplitLines(block, file, lines, marks, limit) {
    let consumed = 0;
    let i = 0;
    while (i < lines.length && consumed < limit) {
      if (lines[i].kind === "context") {
        const line = lines[i];
        const row = el("div", "changes-split-row");
        row.append(splitCell(file, line, "old", null), splitCell(file, line, "new", null));
        block.append(row);
        appendMarks(block, marks, line.new);
        i += 1;
        consumed += 1;
        continue;
      }

      const dels = [];
      const adds = [];
      while (i < lines.length && lines[i].kind === "del") {
        dels.push(lines[i]);
        i += 1;
      }

      while (i < lines.length && lines[i].kind === "add") {
        adds.push(lines[i]);
        i += 1;
      }

      const rows = Math.max(dels.length, adds.length);
      for (let k = 0; k < rows && consumed < limit; k += 1) {
        const d = dels[k] ?? null;
        const a = adds[k] ?? null;
        const diff = d && a ? intralinePair(d.text, a.text) : null;
        const row = el("div", "changes-split-row");
        row.append(
          splitCell(file, d, "old", diff?.old ?? null),
          splitCell(file, a, "new", diff?.new ?? null),
        );
        block.append(row);
        if (a) appendMarks(block, marks, a.new);
        consumed += (d ? 1 : 0) + (a ? 1 : 0);
      }
    }

    return consumed;
  }

  // The cards of the notes and findings on new-side line `number` of a hunk (`marks`), under
  // its row in `block`; nothing for a line with none, or with no new side (`number` null).
  function appendMarks(block, marks, number) {
    if (number === null) return;

    const placedNotes = marks.notes.get(number);
    const placedFindings = marks.findings.placed.get(number);
    if (!placedNotes && !placedFindings) return;

    const cards = el("div", "changes-notes");
    for (const note of placedNotes ?? []) cards.append(noteCard(note));
    for (const finding of placedFindings ?? []) cards.append(findingCard(finding));
    block.append(cards);
  }

  function splitCell(file, line, side, range) {
    if (!line) return el("div", "changes-split-cell empty");

    const cell = el("div", `changes-split-cell ${line.kind}`);
    if (side === "new" && line.new !== null) cell.append(noteNumber(file, line));
    else {
      const n = side === "old" ? line.old : line.new;
      cell.append(el("span", "changes-number", n === null ? "" : String(n)));
    }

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

  function lineRow(file, line, range = null) {
    const row = el("div", `changes-line ${line.kind}`);
    const sign = { add: "+", del: "-", context: " " }[line.kind];
    row.append(el("span", "changes-number", line.old === null ? "" : String(line.old)));
    // Only a line that is in the file now can carry a new note.
    row.append(line.new !== null ? noteNumber(file, line) : el("span", "changes-number", ""));
    row.append(
      el("span", "changes-sign", sign),
      renderDiffText(line.text, range, languageForPath(file.path)),
    );

    return row;
  }

  // The new side's number of `line`, a button that writes a note on it (the view's one click
  // listener, below, reads where from the button).
  function noteNumber(file, line) {
    const button = el("button", "changes-number new", String(line.new));
    button.type = "button";
    button.title = `Write a note on ${file.path}:${line.new}`;
    button.dataset.path = file.path;
    button.dataset.line = String(line.new);
    button.dataset.snippet = line.text;

    return button;
  }

  // Puts `node` in the place of `old`, a part drawn again whole. A step replaced loses its
  // mark as the current one, and the button clicked to replace it, which held the focus, is
  // gone: both come back, so `n` and `p` go on from where they were.
  function redraw(old, node) {
    const held = inlineComposer && old.contains(inlineComposer.node);
    old.replaceWith(node);

    // The note being written was in the part replaced: it goes under its line in the new one.
    if (held) placeComposer(false);
    const activeList = order === "walkthrough" ? steps() : hunks();
    if (current >= activeList.length) current = Math.max(0, activeList.length - 1);
    markCurrent();
    highlightDiffContainer(node, { isStale: () => !node.isConnected });
    if (diffFindBar && !diffFindBar.hidden) applyDiffFind({ preserveIndex: true });
    viewEl.focus({ preventScroll: true });
  }

  function steps() {
    return [...viewEl.querySelectorAll(".changes-step")];
  }

  function hunks() {
    return [...viewEl.querySelectorAll(".changes-hunk-block")];
  }

  function markCurrent() {
    if (order === "walkthrough") {
      steps().forEach((step, index) => {
        if (index === current) step.setAttribute("aria-current", "step");
        else step.removeAttribute("aria-current");
      });
    } else {
      hunks().forEach((block, index) => {
        if (index === current) block.setAttribute("aria-current", "step");
        else block.removeAttribute("aria-current");
      });
    }
  }

  // ---- Find in diff (Cmd-F) -----------------------------------------------------------------
  let diffFindBar = null;
  let diffFindInput = null;
  let diffFindCount = null;
  let diffFindHits = [];
  let diffFindIdx = 0;

  function ensureDiffFindBar() {
    if (diffFindBar) return diffFindBar;

    diffFindBar = el("div", "code-find-bar changes-find-bar");
    diffFindBar.hidden = true;
    diffFindInput = el("input", "field code-find-input");
    diffFindInput.type = "text";
    diffFindInput.placeholder = "Find in diff (⌘F)";
    diffFindInput.autocomplete = "off";
    diffFindInput.spellcheck = false;
    diffFindCount = el("span", "meta code-find-count");
    const prevBtn = el("button", "button", "↑");
    prevBtn.type = "button";
    prevBtn.title = "Previous match (⇧↵)";
    const nextBtn = el("button", "button", "↓");
    nextBtn.type = "button";
    nextBtn.title = "Next match (↵)";
    const closeBtn = el("button", "button", "×");
    closeBtn.type = "button";
    closeBtn.title = "Close (Esc)";
    diffFindInput.addEventListener("input", () => applyDiffFind({ jump: true }));
    diffFindInput.addEventListener("keydown", (event) => {
      if (isComposing(event)) return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        closeFind();
      } else if (event.key === "Enter") {
        event.preventDefault();
        stepDiffFind(event.shiftKey ? -1 : 1);
      }
    });
    prevBtn.addEventListener("click", () => stepDiffFind(-1));
    nextBtn.addEventListener("click", () => stepDiffFind(1));
    closeBtn.addEventListener("click", () => closeFind());
    diffFindBar.append(diffFindInput, diffFindCount, prevBtn, nextBtn, closeBtn);

    return diffFindBar;
  }

  function clearDiffFindMarks() {
    for (const elHit of viewEl.querySelectorAll(".changes-find-match")) {
      elHit.classList.remove("changes-find-match", "current");
    }
  }

  function applyDiffFind({ jump = false, preserveIndex = false } = {}) {
    const prevIdx = preserveIndex ? diffFindIdx : 0;
    clearDiffFindMarks();
    diffFindHits = [];
    diffFindIdx = 0;
    const raw = diffFindInput?.value ?? "";
    if (!raw) {
      if (diffFindCount) diffFindCount.textContent = "";

      return;
    }

    const needle = raw.toLowerCase();
    for (const span of viewEl.querySelectorAll(".changes-text")) {
      const text = (span.dataset.rawText ?? span.textContent ?? "").toLowerCase();
      if (text.includes(needle)) {
        const row = span.closest(".changes-line, .changes-split-cell") ?? span;
        row.classList.add("changes-find-match");
        diffFindHits.push(row);
      }
    }

    if (diffFindHits.length === 0) {
      if (diffFindCount) diffFindCount.textContent = "0 matches";

      return;
    }

    diffFindIdx = Math.min(prevIdx, diffFindHits.length - 1);
    const target = diffFindHits[diffFindIdx];
    target.classList.add("current");
    if (diffFindCount) diffFindCount.textContent = `${diffFindIdx + 1} / ${diffFindHits.length}`;
    if (jump) target.scrollIntoView({ block: "center", behavior: "auto" });
  }

  function stepDiffFind(delta) {
    if (diffFindHits.length === 0) return;

    diffFindHits[diffFindIdx]?.classList.remove("current");
    diffFindIdx = (diffFindIdx + delta + diffFindHits.length) % diffFindHits.length;
    const target = diffFindHits[diffFindIdx];
    target.classList.add("current");
    if (diffFindCount) diffFindCount.textContent = `${diffFindIdx + 1} / ${diffFindHits.length}`;
    target.scrollIntoView({ block: "center", behavior: "auto" });
  }

  function openFind() {
    if (!shown) return;

    const bar = ensureDiffFindBar();
    if (!bar.isConnected) viewEl.prepend(bar);
    bar.hidden = false;
    applyDiffFind();
    diffFindInput.focus();
    diffFindInput.select();
  }

  function closeFind() {
    if (!diffFindBar || diffFindBar.hidden) return false;

    diffFindBar.hidden = true;
    clearDiffFindMarks();
    diffFindHits = [];
    viewEl.focus({ preventScroll: true });

    return true;
  }

  let viewPaddingTop = null;
  function paddingTop() {
    if (viewPaddingTop === null)
      viewPaddingTop = parseFloat(getComputedStyle(viewEl).paddingTop) || 0;
    return viewPaddingTop;
  }

  // Closes the view. Not while a note is being written in it: it says so and returns false.
  function close() {
    if (!shown) return true;
    if (holdDraft("leaving the changes")) return false;

    closeInlineComposer();
    if (diffFindBar) diffFindBar.hidden = true;
    diffFindHits = [];
    diffFindIdx = 0;
    shown = null;
    read = null;
    focus = null;
    cachedMarks = null;
    cachedGuide = null;
    cited.stop();
    request += 1;
    viewEl.hidden = true;
    viewEl.replaceChildren();
    onClose();

    return true;
  }

  // Whether the note being written in the view holds text, which closing it would lose.
  function hasDraft() {
    return Boolean(inlineComposer?.node.querySelector("textarea").value.trim());
  }

  // With a note being written in the view, shows it and says to save or discard it before
  // `action`, and returns true; else false.
  function holdDraft(action) {
    if (!hasDraft()) return false;

    const label = inlineComposer.node.querySelector(".composer-label");
    label.textContent = `Save or discard this note before ${action}.`;
    label.classList.add("failed");
    const area = inlineComposer.node.querySelector("textarea");
    area.scrollIntoView({ block: "nearest" });
    area.focus();

    return true;
  }

  function closeInlineComposer() {
    if (inlineComposer) {
      inlineComposer.node.remove();
      inlineComposer = null;
    }
  }

  function openInlineComposer(anchorEl, path, line, snippet) {
    if (holdDraft("writing another")) return;

    closeInlineComposer();
    const row = anchorEl.closest(".changes-line, .changes-split-row");
    if (!row || !saveInlineNote) {
      close();
      addNote(path, line);

      return;
    }

    const box = el("div", "changes-inline-composer");
    const label = el("div", "composer-label", `Note on ${path}:${line}`);
    const area = el("textarea", "field");
    area.rows = 3;
    area.placeholder = "Write a note on this line… (⌘↵ to save)";
    const acts = el("div", "plan-gate-actions");
    const jumpBtn = el("button", "button", "Open in file");
    jumpBtn.type = "button";
    // The text written so far goes with the note to the file.
    jumpBtn.addEventListener("click", () => {
      if (saving) return;

      const text = area.value;
      closeInlineComposer();
      close();
      addNote(path, line, text);
    });
    const cancelBtn = el("button", "button", "Cancel");
    cancelBtn.type = "button";
    cancelBtn.addEventListener("click", () => {
      if (!saving) discardInlineComposer();
    });
    const saveBtn = el("button", "button primary", "Save note");
    saveBtn.type = "button";

    // One save at a time: ⌘↵ pressed twice must not write the note twice. Nor is the box let
    // go of meanwhile: the note it saves would go to the file a second time, or not be drawn.
    let saving = false;
    const busy = (on) => {
      saving = on;
      for (const button of [jumpBtn, cancelBtn, saveBtn]) button.disabled = on;
    };
    async function save() {
      const body = area.value.trim();
      if (!body || saving) return;

      busy(true);
      let err;
      try {
        err = await saveInlineNote({ path, line, snippet, body });
      } catch (error) {
        err = String(error?.message ?? error);
      } finally {
        busy(false);
      }

      if (err) {
        onError(err);

        return;
      }

      // The view may have closed, or another composer opened, while the note was saved: this
      // box is then gone, and what replaced it is not this save's to close.
      if (inlineComposer?.node !== box) return;

      closeInlineComposer();
      if (!shown || !read) return;

      cachedMarks = null;
      draw();
      onDraftLetGo();
    }
    saveBtn.addEventListener("click", () => void save());
    area.addEventListener("keydown", (e) => {
      // Escape cancelling an input method's candidate is not Escape closing the draft.
      if (isComposing(e)) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        if (!saving) discardInlineComposer();
      } else if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
        e.preventDefault();
        void save();
      }
    });
    acts.append(jumpBtn, cancelBtn, saveBtn);
    box.append(label, area, acts);
    row.after(box);
    inlineComposer = { path, line, node: box };
    area.focus();
  }

  // One listener for the line numbers of the new side: opens an inline note composer right
  // under the clicked diff line without leaving Changes view.
  viewEl.addEventListener("click", (event) => {
    const number = event.target.closest(".changes-number.new");
    if (!number) return;
    openInlineComposer(
      number,
      number.dataset.path,
      Number(number.dataset.line),
      number.dataset.snippet ?? "",
    );
  });

  viewEl.addEventListener("keydown", (event) => {
    // Keys typed into a field are its own; a ticked box takes no text.
    if (event.target.closest('textarea, input:not([type="checkbox"])')) return;

    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      if (closeFind()) return;

      // Pressed outside a note with text, it shows the note, where it discards it.
      if (inlineComposer) {
        if (!holdDraft("closing it")) discardInlineComposer();

        return;
      }

      close();

      return;
    }

    const held = event.metaKey || event.ctrlKey || event.altKey || event.shiftKey;
    if (held || !read) return;

    if (event.key === "n" || event.key === "p") {
      event.preventDefault();
      step(event.key === "n" ? 1 : -1);
    }
  });

  // Moves to the next (`by` 1) or previous (-1) step, or hunk when in Files order. Returns
  // whether it moved: nothing at either end.
  function step(by) {
    if (!shown || !read) return false;

    if (order === "walkthrough") {
      const all = steps();
      const next = current + by;
      if (next < 0 || next >= all.length) return false;

      // Read layout before mutating `aria-current` so the browser does not force a reflow.
      const top = all[next].offsetTop - paddingTop();
      current = next;
      markCurrent();
      scrollSmoothly(viewEl, top);

      return true;
    }

    const blocks = hunks();
    if (blocks.length === 0) return false;

    const next = Math.max(0, Math.min(blocks.length - 1, current + by));
    if (next === current && by !== 0) return false;

    current = next;
    markCurrent();
    scrollSmoothly(viewEl, blocks[next].offsetTop - paddingTop());

    return true;
  }

  // Returns `{ path, line }` for the first new-side line of the current walkthrough step or hunk.
  function currentTarget() {
    if (!shown) return null;

    const scope =
      order === "walkthrough"
        ? (steps()[current] ?? viewEl)
        : ([...viewEl.querySelectorAll(".changes-hunk-block")][current] ?? viewEl);
    const number = scope.querySelector(".changes-number.new");
    if (!number) return null;

    return { path: number.dataset.path, line: Number(number.dataset.line) };
  }

  // Opens a diff that is not a run's (`diff`, the reply of `GET api/working-diff`) directly in
  // Changes view.
  function showRawDiff(title, diff) {
    if (holdDraft("showing other changes")) return;

    closeInlineComposer();
    request += 1;
    shown = { from: "", to: "", run: null, rawTitle: title };
    focus = null;
    opened = new Set();
    grown = new Map();
    viewedFiles = new Set();
    cachedMarks = null;
    cachedGuide = null;
    order = "files";
    current = 0;
    read = { ...readDiff(diff), sinceNow: null };
    viewEl.hidden = false;
    draw();
    viewEl.scrollTop = 0;
    viewEl.focus();
  }

  return {
    show,
    showRawDiff,
    notesChanged,
    close,
    hasDraft,
    // Whether a note is being written in the view, with text in it or not yet.
    composing: () => inlineComposer !== null,
    holdDraft,
    step,
    currentTarget,
    openFind,
    closeFind,
    isOpen: () => shown !== null,
    // The runs shown, `{ from, to }`, or null: closed, or a diff of no runs.
    range: () => (shown?.from ? { from: shown.from, to: shown.to } : null),
  };
}
