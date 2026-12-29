// The changes view: what a run, or a thread of runs, changed, shown in the code pane over the
// open file (docs/design.md, "The changes view"). One unified diff per file, from the snapshot
// before the first run to the one after the last (`GET api/run/changes`), with each note
// beside the line its lines end on. A click on a line number of the new side opens a note
// composer under that line, in the diff, so the engineer writes the next note on the change
// itself; its "Open in file" writes it on the file instead. While the runs' thread is open, what is
// written there is a comment to its agent instead (changes-comments.js).
// ui/patch.js reads the diff.
//
// A single run with the author's report shows in Walkthrough order (docs/review-assist.md,
// "Guided walkthrough and risk"): the report's steps, each with the hunks its lines overlap,
// then the hunks no step names. Each hunk shows its rating, `mechanical` hunks start folded,
// and a review's findings show beside their lines. Files order is the diff's own.

import { changesComments } from "./changes-comments.js";
import { changesComposer } from "./changes-composer.js";
import { changesFind } from "./changes-find.js";
import { INITIAL_LINE_BUDGET, LINES_SHOWN, changesHunks } from "./changes-hunks.js";
import { changesWalkthrough } from "./changes-walkthrough.js";
import { highlightDiffContainer } from "./diff-parts.js";
import { countText, el, errorText, keepFocus, scrollSmoothly, seenCode } from "./dom.js";
import { onLines } from "./note-place.js";
import { findingsByLine, notesByLine, parsePatch, walkthrough } from "./patch.js";
import { segmented } from "./settings-controls.js";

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
// null, or why it was refused; `onError(text)` shows a failure; `onClose(unsent)` runs when
// the view closes, to give the pane back to the file, `unsent` comments being left in it;
// `openMemory(id)` opens the team memory a finding names; `onDraftLetGo()` runs once a note
// written in the view is saved or discarded. `comments` keeps the comments on runs' changes
// (run-comments.js): `targetOf(from)`, `list(target)`, `save(target, comment)`,
// `remove(target, comments)`, `isLatestEdit(to)`, and `send(target, text)`, which resolves once
// they are taken.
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
  onDraftLetGo,
  comments,
}) {
  const view = {
    // What is shown: `{ title, from, to, run, side }`, or null while the view is closed. `side`
    // is the diff's side the working tree's lines, and so the notes', are on: a run's changes
    // start from the working tree ("old"), the working tree's own diff ends on it ("new").
    shown: null,

    // The diff once read: `{ files, cutShort, newFilesLeftOut, sinceNow }`, and `paths`, its
    // files' paths, once `notesKey` asked for them.
    read: null,

    // "walkthrough" or "files", and whether steps rated `eyes` come first.
    order: "files",
    eyesFirst: false,

    // "unified" or "split" (side-by-side) diff rendering.
    diffMode: "unified",

    // The thread that takes comments on what is shown, or null (run-comments.js, `commentTarget`).
    takes: null,

    // The box a note is being written in (changes-composer.js), or null.
    composer: null,

    // The folded hunks a click opened, kept while the view shows the same changes.
    opened: new Set(),
  };

  let request = 0;

  // Paths marked "Viewed" by the engineer in the current diff session.
  let viewedFiles = new Set();

  // The lines "Show more" added to a file (`file:<path>`), a step (`step:<number>`) or the
  // hunks no step names (`rest`), kept through a redraw while the view shows the same changes.
  let grown = new Map();

  // Which of the drawn steps is the current one, or in Files order which hunk (`places`).
  let current = 0;

  const { findInDiff, openFind, closeFind, dropFind, openBar } = changesFind({ viewEl });
  const { discardComposer, placeComposer, hasDraft, holdDraft, closeComposer, openComposer } =
    changesComposer({
      view,
      viewEl,
      addNote,
      saveInlineNote,
      saveComment,
      onError,
      onDraftLetGo,
      notesChanged,
      saved: () => {
        cachedMarks = null;
        draw();
        viewEl.focus({ preventScroll: true });
      },
      close,
    });
  const commented = changesComments({
    view,
    comments,
    edit: (comment, line) => openComposer(numberOf(comment.path, line), { editing: comment }),
    holdDraft,
    letGo: discardComposer,
    draw: () => {
      draw();
      viewEl.focus({ preventScroll: true });
    },
    changed: notesChanged,
    onError,
  });
  const { cited, noHunks, hiddenMarks, moreButton, hunkView, riskLabel, findingCards } =
    changesHunks({
      view,
      viewEl,
      noteCard,
      commentCard: commented.commentCard,
      openMemory,
      aim,
      redraw,
    });
  const { walkthroughParts } = changesWalkthrough({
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
    const same = view.shown?.from === from && view.shown.to === to;
    if (same && view.read && !view.read.sinceNow) {
      // A review that ended since brings its findings.
      const runChanged = view.shown.run !== run;
      view.shown.run = run;

      // A run whose report is no longer known (its cache let it go) has no steps to walk.
      if (view.order === "walkthrough" && !hasSteps()) {
        view.order = "files";
        current = 0;
      }

      if (take) viewEl.focus();
      if (match || runChanged || viewEl.childElementCount === 0) focusOn(match);

      return;
    }

    if (holdDraft("showing other changes")) return;

    const kept =
      same && !take
        ? {
            viewed: viewedFiles,
            order: view.order,
            scroll: viewEl.scrollTop,
            files: fileTexts(view.read),
          }
        : null;
    const within = viewEl.contains(document.activeElement);
    const asked = open({ title: runTitle(from, to), from, to, run, side: "old" });
    if (hasSteps()) view.order = kept?.order ?? "walkthrough";
    setHeader(view.shown.title, "", []);
    viewEl.replaceChildren(el("div", "empty", "Reading the changes…"));
    if (take || within) viewEl.focus();
    let reply;
    try {
      const query = `from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}`;
      const response = await fetch(`api/run/changes?${query}`);
      reply = response.ok ? await response.json() : { problem: await response.text() };
    } catch (error) {
      reply = { problem: errorText(error) };
    }

    // A newer show, or a close, while this was in flight.
    if (asked !== request) return;

    if (reply.problem) {
      viewEl.replaceChildren(el("div", "empty", reply.problem));
      onError(reply.problem);

      return;
    }

    view.read = { ...readDiff(reply), sinceNow: reply.after === null };
    if (kept) {
      const now = fileTexts(view.read);
      for (const path of kept.viewed) {
        if (now.has(path) && now.get(path) === kept.files.get(path)) viewedFiles.add(path);
      }
    }

    focusOn(match);
    if (kept) viewEl.scrollTop = kept.scroll;
  }

  // Opens the view for `shown` (`view.shown`), with nothing kept of what it showed before, and
  // returns the number of this opening, `request` until the next one or a close.
  function open(shown) {
    closeComposer();
    view.shown = shown;
    view.takes = null;
    view.read = null;
    view.order = "files";
    view.eyesFirst = false;
    view.opened = new Set();
    focus = null;
    grown = new Map();
    viewedFiles = new Set();
    current = 0;
    viewEl.hidden = false;
    request += 1;

    return request;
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
      for (const file of view.read.files) {
        for (const hunk of file.hunks) if (match(file, hunk)) view.opened.add(hunk);
      }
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
    } else {
      const block = scrollTarget.closest(".changes-hunk-block");
      if (block) current = hunks().indexOf(block);
    }

    markCurrent();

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
    const draft = view.composer;
    return entries.some(
      ({ file, hunk }) =>
        focus?.(file, hunk) ||
        (file.path === draft?.path && hunk?.lines.some((line) => line.new === draft.line)),
    );
  }

  // Draws one more page of lines under `key` (`grown`).
  function grow(key) {
    grown.set(key, (grown.get(key) ?? 0) + LINES_SHOWN);
  }

  // How many lines each part of one draw gets, in the order it is asked: all of them where the
  // focus is, `LINES_SHOWN` for one with a note, a comment or a finding, which so never starts
  // collapsed, and else what is left of `INITIAL_LINE_BUDGET`; and what "Show more" added to it.
  // A part that `drawsNone` of its lines leaves them to those after it.
  function lineLimits(marks) {
    let left = INITIAL_LINE_BUDGET;

    return (entries, key, { drawsNone = false } = {}) => {
      if (holdsFocus(entries)) return Infinity;

      const first = hasPlacedMarks(entries, marks) ? LINES_SHOWN : Math.min(LINES_SHOWN, left);
      const limit = first + (grown.get(key) ?? 0);
      const total = entries.reduce((sum, { hunk }) => sum + (hunk?.lines.length ?? 0), 0);
      if (!drawsNone) left = Math.max(0, left - Math.min(total, limit));

      return limit;
    };
  }

  // Whether a note, a comment or a finding is beside a line of `entries`.
  function hasPlacedMarks(entries, marks) {
    return entries.some(({ file, hunk }) => {
      const { notes: placed, comments: written, findings } = marks.get(file);
      const beside = [placed, written, findings.placed];

      return hunk?.lines.some(
        (line) => line.new !== null && beside.some((byLine) => byLine.has(line.new)),
      );
    });
  }

  // `element`, drawn for `hunk` of `file`, is what `focusOn`'s draw scrolls to when it is the
  // first that `focus` asks for.
  function aim(element, file, hunk) {
    if (aiming && !target && focus?.(file, hunk)) target = element;
  }

  const fileKey = (file) => `file:${file.path}`;

  // A file's hunks as entries, or the file alone when it has none.
  function entriesOf(file) {
    return file.hunks.length ? file.hunks.map((hunk) => ({ file, hunk })) : [{ file, hunk: null }];
  }

  function hasSteps() {
    return (view.shown.run?.report?.steps.length ?? 0) > 0;
  }

  function runTitle(from, to) {
    return from === to ? `Changes in ${from}` : `Changes in ${from} to ${to}`;
  }

  // With `keepFind` the find bar stays at the match it was at, else it goes to the first.
  function draw({ keepFind = false } = {}) {
    const { files, sinceNow, cutShort, newFilesLeftOut } = view.read;
    view.takes = targetNow();
    const added = files.reduce((sum, file) => sum + file.added, 0);
    const removed = files.reduce((sum, file) => sum + file.removed, 0);
    setHeader(
      view.shown.title,
      `${countText(files.length, "file")} · +${added} -${removed}`,
      controls(),
    );
    const parts = [];
    const notice = (text) => parts.push(el("div", "changes-notice", text));
    // The run is under way, or ended without a snapshot after it: the files as they are now
    // stand in for it, and may hold changes made since.
    if (sinceNow) {
      notice("Compared with the files as they are now: the run has no snapshot after it.");
    }

    if (newFilesLeftOut) notice(NEW_FILES_LEFT_OUT);
    // The server stopped reading a diff of hundreds of megabytes: what it had read is here.
    if (cutShort) {
      notice("These changes are too large to read whole: the files after these are not listed.");
    }

    if (files.length === 0) parts.push(el("div", "empty", "No file changed."));
    const marks = marksOf(files);
    const guide = guideOf(files);
    const loose = (view.shown.run?.findings ?? []).filter(
      (finding) =>
        !finding.path || (view.order === "files" && !files.some((f) => f.path === finding.path)),
    );
    if (loose.length) parts.push(findingCards(loose));
    const strays = commented.strayCards();
    if (strays) parts.push(strays);
    if (view.order === "walkthrough") parts.push(...walkthroughParts(guide, files, marks));
    else {
      const risks = risksOf(guide);
      const limitOf = lineLimits(marks);
      for (const file of files) {
        const drawsNone = viewedFiles.has(file.path);
        const limit = limitOf(entriesOf(file), fileKey(file), { drawsNone });
        parts.push(fileView(file, marks, risks, limit));
      }
    }

    const send = commented.sendBar();
    if (send) parts.push(send);
    const typing = view.composer?.node.contains(document.activeElement) ?? false;
    const bar = openBar();
    viewEl.replaceChildren(...(bar ? [bar, ...parts] : parts));
    drawnNotes = notesKey();
    placeComposer(typing);
    markCurrent();
    highlightVisibleDiff();
    if (bar) findInDiff({ keep: keepFind });
  }

  // The line notes on the diff's files and the comments, as text: what the cards beside its lines
  // are drawn from.
  let drawnNotes = null;
  function notesKey() {
    view.read.paths ??= new Set(view.read.files.map((file) => file.path));
    const shown = notes().filter((note) => onLines(note) && view.read.paths.has(note.path));

    return JSON.stringify([shown, view.takes?.thread, commented.current().key]);
  }

  // The thread that takes comments on what is shown, now.
  const targetNow = () => (view.shown.from ? comments.targetOf(view.shown.from) : null);

  // The runs, or their threads, changed: whether the comments can be sent now, and whether what is
  // shown still takes them, as a thread applied since does not.
  function runsChanged() {
    if (!view.shown || !view.read) return;

    view.takes = targetNow();
    commented.drawBar();
    notesChanged();
  }

  // Keeps a comment written or edited in the view: null, or why it could not.
  function saveComment(comment) {
    if (!view.takes) return "This thread ended: its agent takes no more comments.";

    comments.save(view.takes, comment);

    return null;
  }

  // The number of new-side line `line` of `path`, as drawn; undefined when it is not.
  function numberOf(path, line) {
    return [...viewEl.querySelectorAll(".changes-number.new")].find(
      (number) => number.dataset.path === path && Number(number.dataset.line) === line,
    );
  }

  // Opens the box for a comment that starts from `text`, on the first new-side line of the current
  // step or hunk (`currentTarget`), and returns true; false where the view takes no comments.
  function writeComment(text) {
    const target = currentTarget();
    if (!view.takes || !target) return false;

    openComposer(numberOf(target.path, target.line), { text });

    return true;
  }

  // The notes changed (app.js, `redrawNotes`): the view is drawn again when those on its files
  // did, or a note deleted, resolved or edited in its dialog would keep its card as it was.
  // Not under a note being written: a redraw moves its box, which ends an input method's
  // composition, and a run's updates would do so again and again. Drawn once it is let go.
  function notesChanged() {
    if (view.shown && view.read && !view.composer && notesKey() !== drawnNotes) draw();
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
    const mode = segmented(
      "changes-mode",
      [
        ["unified", "Unified"],
        ["split", "Split"],
      ],
      view.diffMode,
      choose((value) => (view.diffMode = value)),
    );
    // A diff with no steps to walk has one order.
    if (!hasSteps()) return [mode];

    const order = segmented(
      "changes-order",
      [
        ["walkthrough", "Walkthrough"],
        ["files", "Files"],
      ],
      view.order,
      choose((value) => (view.order = value)),
    );
    if (view.order === "files") return [order, mode];

    const risk = segmented(
      "changes-risk",
      [
        ["all", "All"],
        ["eyes", "Eyes first"],
      ],
      view.eyesFirst ? "eyes" : "all",
      choose((value) => (view.eyesFirst = value === "eyes")),
    );

    return [order, risk, mode];
  }

  // Each file's notes, comments and findings by line, cached per `(files, notes, comments,
  // findings)`.
  let cachedMarks = null;
  function marksOf(files) {
    const all = notes();
    const findings = view.shown.run?.findings ?? [];
    const written = commented.current();
    const known = cachedMarks;
    const same = known?.files === files && known.notes === all && known.findings === findings;
    if (same && known.written === written) return known.value;

    // A file that changed type is two, one deleted and one added: its findings show once, with
    // the file as it is now.
    const isReplaced = (file) =>
      file.status === "deleted" &&
      files.some((other) => other !== file && other.path === file.path);
    const value = new Map(
      files.map((file) => [
        file,
        {
          notes: notesByLine(file, all, view.shown.side),
          comments: commented.commentsByLine(file),
          findings: findingsByLine(file, isReplaced(file) ? [] : findings),
        },
      ]),
    );
    cachedMarks = { files, notes: all, written, findings, value };

    return value;
  }

  // The report's steps with the hunks of each, cached per `(files, steps)`; null without one.
  let cachedGuide = null;
  function guideOf(files) {
    const steps = view.shown.run?.report?.steps ?? null;
    if (!steps) return null;

    if (cachedGuide?.files === files && cachedGuide.steps === steps) return cachedGuide.value;

    const value = walkthrough(files, steps);
    cachedGuide = { files, steps, value };

    return value;
  }

  // The rating of each hunk under the report: its step's, `eyes` for a hunk no step names.
  // Empty without a report, which rates nothing.
  function risksOf(guide) {
    const risks = new Map();
    if (!guide) return risks;

    for (const { step, entries } of guide.groups) {
      for (const { hunk } of entries) if (hunk) risks.set(hunk, step.risk);
    }

    for (const { hunk } of guide.rest) if (hunk) risks.set(hunk, "eyes");

    return risks;
  }

  // A file in Files order: its header, its findings beside no line, and up to `limit` lines of its
  // hunks, each with its rating in `risks`; none of them once it is ticked Viewed.
  function fileView(file, marks, risks, limit) {
    const part = el("section", "changes-file");
    const head = fileHead(file);
    head.append(
      viewedBox(file, () => {
        const replacement = fileView(file, marks, risks, limit);
        redraw(part, replacement);
        replacement.querySelector("input[data-viewed]").focus({ preventScroll: true });
      }),
    );
    part.append(head);
    const unplaced = marks.get(file).findings.unplaced;
    if (unplaced.length) part.append(findingCards(unplaced));
    if (file.binary || file.hunks.length === 0) {
      part.append(noHunks(file));
      aim(part, file, null);

      return part;
    }

    if (viewedFiles.has(file.path)) {
      const hidden = hiddenMarks(entriesOf(file), marks, []);
      head.lastElementChild.before(el("span", "changes-stats", hidden.join(" · ")));

      return part;
    }

    const rows = el("div", "changes-rows");
    let drawn = 0;
    let left = 0;
    for (const hunk of file.hunks) {
      if (drawn >= limit) {
        left += hunk.lines.length;
        continue;
      }

      const risk = risks.get(hunk) ?? null;
      const shown = hunkView(file, hunk, { risk, marks: marks.get(file), limit: limit - drawn });
      drawn += shown.drawn;
      left += hunk.lines.length - shown.accounted;
      rows.append(shown.node);
    }

    part.append(rows);
    if (left > 0) {
      const more = () => {
        grow(fileKey(file));
        redraw(part, fileView(file, marks, risks, limit + LINES_SHOWN));
      };
      const entries = file.hunks.map((hunk) => ({ file, hunk }));
      const hidden = hiddenMarks(entries, marks, [rows]);
      part.append(moreButton(left, more, { collapsed: drawn === 0, hidden }));
    }

    return part;
  }

  function fileHead(file) {
    const head = el("header", "changes-file-head");
    const status = { added: "new", deleted: "deleted", modified: "" }[file.status];
    head.append(seenCode("span", "changes-path", file.path));
    if (status) head.append(el("span", `changes-status ${file.status}`, status));
    head.append(el("span", "changes-stats", `+${file.added} -${file.removed}`));

    return head;
  }

  const tickBoxOf = (path) =>
    [...viewEl.querySelectorAll("input[data-viewed]")].find((box) => box.dataset.viewed === path);

  // The box that ticks `file` Viewed, which folds it; `onToggle()` draws the file again.
  function viewedBox(file, onToggle) {
    const label = el("label", "changes-viewed");
    const checkbox = el("input");
    checkbox.type = "checkbox";
    checkbox.checked = viewedFiles.has(file.path);
    checkbox.dataset.viewed = file.path;
    checkbox.dataset.focusKey = `viewed:${file.path}`;
    checkbox.addEventListener("change", () => {
      // A file ticked Viewed draws no lines, and a note being written under one would go.
      if (checkbox.checked && view.composer?.path === file.path && holdDraft("folding its file")) {
        checkbox.checked = false;

        return;
      }

      const drops = checkbox.checked && view.composer?.path === file.path;
      if (checkbox.checked) viewedFiles.add(file.path);
      else viewedFiles.delete(file.path);
      onToggle();
      // Its empty box is let go of, and the view follows what it held back.
      if (drops) {
        discardComposer();
        tickBoxOf(file.path)?.focus({ preventScroll: true });
      }
    });
    label.append(checkbox, el("span", "", "Viewed"));

    return label;
  }

  // Colors the drawn lines, unless the view is drawn again meanwhile.
  let highlightSeq = 0;
  function highlightVisibleDiff() {
    const seq = ++highlightSeq;
    highlightDiffContainer(viewEl, { isStale: () => seq !== highlightSeq });
  }

  // Puts `node` in the place of `old`, a part drawn again whole. A step replaced loses its
  // mark as the current one, and the button clicked to replace it, which held the focus, is
  // gone: both come back, so `n` and `p` go on from where they were.
  function redraw(old, node) {
    const held = view.composer && old.contains(view.composer.node);
    old.replaceWith(node);

    // The note being written was in the part replaced: it goes under its line in the new one.
    if (held) placeComposer(false);
    current = Math.max(0, Math.min(current, places().length - 1));
    markCurrent();
    highlightDiffContainer(node, { isStale: () => !node.isConnected });
    if (openBar()) findInDiff({ keep: true });
    viewEl.focus({ preventScroll: true });
  }

  const steps = () => [...viewEl.querySelectorAll(".changes-step")];
  const hunks = () => [...viewEl.querySelectorAll(".changes-hunk-block")];

  // What `n` and `p` go through: the steps, or in Files order the hunks.
  const places = () => (view.order === "walkthrough" ? steps() : hunks());

  function markCurrent() {
    places().forEach((place, index) => {
      if (index === current) place.setAttribute("aria-current", "step");
      else place.removeAttribute("aria-current");
    });
  }

  let viewPaddingTop = null;
  function paddingTop() {
    viewPaddingTop ??= parseFloat(getComputedStyle(viewEl).paddingTop) || 0;
    return viewPaddingTop;
  }

  // Closes the view. Not while a note is being written in it: it says so and returns false.
  function close() {
    if (!view.shown) return true;
    if (holdDraft("leaving the changes")) return false;

    const unsent = commented.unsent();
    closeComposer();
    dropFind();
    view.shown = null;
    view.read = null;
    focus = null;
    cachedMarks = null;
    cachedGuide = null;
    cited.stop();
    request += 1;
    viewEl.hidden = true;
    viewEl.replaceChildren();
    onClose(unsent);

    return true;
  }

  // One listener for the line numbers of the new side, however many lines are drawn.
  viewEl.addEventListener("click", (event) => {
    const number = event.target.closest(".changes-number.new");
    if (number) openComposer(number);
  });

  viewEl.addEventListener("keydown", (event) => {
    // Keys typed into a field are its own; a ticked box takes no text.
    if (event.target.closest('textarea, input:not([type="checkbox"])')) return;

    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      if (closeFind()) return;

      // Pressed outside a note with text, it shows the note, where it discards it.
      if (view.composer) {
        if (!holdDraft("closing it")) discardComposer();

        return;
      }

      close();

      return;
    }

    const held = event.metaKey || event.ctrlKey || event.altKey || event.shiftKey;
    if (held || !view.read) return;

    if (event.key === "n" || event.key === "p") {
      event.preventDefault();
      step(event.key === "n" ? 1 : -1);
    }
  });

  // Moves to the next (`by` 1) or previous (-1) step, or hunk when in Files order. Returns
  // whether it moved: nothing at either end.
  function step(by) {
    const all = places();
    // Drawn again, the view may have fewer hunks than before, and `current` be past the last.
    const next =
      view.order === "walkthrough"
        ? current + by
        : Math.max(0, Math.min(all.length - 1, current + by));
    if (!all[next] || next === current) return false;

    // Read layout before mutating `aria-current` so the browser does not force a reflow.
    const top = all[next].offsetTop - paddingTop();
    current = next;
    markCurrent();
    scrollSmoothly(viewEl, top);

    return true;
  }

  // Returns `{ path, line }` for the first new-side line of the current walkthrough step or hunk.
  function currentTarget() {
    const number = (places()[current] ?? viewEl).querySelector(".changes-number.new");
    if (!number) return null;

    return { path: number.dataset.path, line: Number(number.dataset.line) };
  }

  // Opens a diff that is not a run's (`diff`, the reply of `GET api/working-diff`) directly in
  // Changes view. `side` is the one whose line numbers are the notes' (patch.js, `notesByLine`),
  // and `url` where the diff was read, when it may be another later (`rawUrl`).
  function showRawDiff(title, diff, { side = "new", url = null } = {}) {
    if (holdDraft("showing other changes")) return;

    open({ title, from: "", to: "", run: null, side, url });
    view.read = { ...readDiff(diff), sinceNow: false };
    draw();
    viewEl.scrollTop = 0;
    viewEl.focus();
  }

  // Draws `diff`, read again from `url`, in place of what the view read there before, at the
  // place scrolled to and with the focus where it was. A file that reads the same stays ticked
  // Viewed. Not while a note is being written, whose line would move under it: the page reads it
  // again once the note is let go (app.js, `onDraftLetGo`).
  function updateRawDiff(url, diff) {
    if (view.shown?.url !== url || view.composer) return;

    const before = fileTexts(view.read);
    const read = { ...readDiff(diff), sinceNow: false };
    const now = fileTexts(read);
    const isSame = (path) => now.get(path) === before.get(path);
    const saysSame =
      Boolean(read.cutShort) === Boolean(view.read.cutShort) &&
      Boolean(read.newFilesLeftOut) === Boolean(view.read.newFilesLeftOut);
    if (saysSame && now.size === before.size && [...now.keys()].every(isSame)) return;

    view.read = read;
    viewedFiles = new Set([...viewedFiles].filter(isSame));
    const { scrollTop } = viewEl;
    const hasFocus = () => viewEl.contains(document.activeElement);
    const had = hasFocus();
    keepFocus(viewEl, () => draw({ keepFind: true }), { preventScroll: true });

    // What had it is not drawn any more: the view holds the keys.
    if (had && !hasFocus()) viewEl.focus({ preventScroll: true });
    viewEl.scrollTop = scrollTop;
  }

  return {
    show,
    showRawDiff,
    updateRawDiff,
    // Where the diff shown is read, or null: closed, or one that stays as it is.
    rawUrl: () => view.shown?.url ?? null,
    notesChanged,
    runsChanged,
    close,
    hasDraft,
    // Whether a note is being written in the view, with text in it or not yet.
    composing: () => view.composer !== null,
    holdDraft,
    step,
    currentTarget,
    writeComment,
    openFind,
    closeFind,
    isOpen: () => view.shown !== null,
    // The runs shown, `{ from, to }`, or null: closed, or a diff of no runs.
    range: () => (view.shown?.from ? { from: view.shown.from, to: view.shown.to } : null),
  };
}
