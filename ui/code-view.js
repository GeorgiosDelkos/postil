// The code pane: the open file as a virtual list, the selection of lines, copying, the
// right-click menu's actions on the code, find in file, and the composer that writes a note.

import { definitionsDialog } from "./definitions-dialog.js";
import { NO_DEFINITION, jumpHistory, nameAt } from "./definitions.js";
import { askWarning } from "./dialog-parts.js";
import { attachDictation } from "./dictation.js";
import {
  $,
  appendTokens,
  countText,
  copyText as copyToClipboard,
  el,
  isComposing,
  keepFocus,
  scrollSmoothly,
} from "./dom.js";
import { showError, showToast } from "./toast.js";
import { uiIcon } from "./ui-icons.js";
import { fillMarkdown, scrollToMarkdownAnchor } from "./markdown-view.js";
import { isMarkdownPath } from "./markdown.js";
import { lineText, onLines } from "./note-place.js";
import { segmented } from "./settings-controls.js";
import { shouldReveal, whyNotShown } from "./tree.js";

// `.code-rows` has this much padding above the first and below the last line (app.css).
const ROWS_PADDING = 12;
// Lines rendered beyond each edge of the viewport. Arbitrary: enough that a fast flick
// does not show blank space before the next render, few enough that a render stays cheap.
const OVERSCAN = 40;
// How long to wait before asking again for definitions while the index is first built, in
// ms: the owner's choice (2026-11-26), as the settings dialog asks again during its scan.
const DEFINITIONS_POLL_MS = 250;

// Each line of a file read, as find in file compares it: its text, lowercased. Made once per
// read of the file, not on every key typed in the find box.
const searchable = new WeakMap();
function searchableLines(lines) {
  let texts = searchable.get(lines);
  if (!texts) {
    texts = lines.map((tokens) => lineText(tokens).toLowerCase());
    searchable.set(lines, texts);
  }
  return texts;
}

// `state` is the page's state: the view keeps `file`, `wanted`, `selection` and `composer`,
// and reads `noteByLine`, `noteMarkByLine`, `markByLine` and `mapMarkers`. `menu` is the context
// menu (context-menu.js) and `files` the file list (file-list.js), which `reveal`s the open file.
// The callbacks:
// - `indexNotes()` derives `noteByLine`, `noteMarkByLine` and `noteCountByPath` again after the
//   file or the notes changed, and `indexMarks()` derives `markByLine` after the file changed;
// - `openMapNode(diagramId, nodeId)` opens the map at a node, a click on its stripe or chip;
// - `openNote(id)` opens a note's detail dialog, a click on its stripe or chip;
// - `traceFromHere(path)` opens the map's Flows box, to trace a flow from the file at `path`;
// - `onActiveLine()` follows a change of the line the map follows (`activeLine`);
// - `deleteNote(note, withWork)` deletes a note, from the right-click menu;
//   `workDeletedWith(note)` names the work that goes with it (run.js), "" for none;
// - `beforeOpen()` clears what covers the code pane before a file opens there, and returns
//   false when a draft there holds the pane;
// - `headerHeld()` says whether another view holds the pane's header, so a file read again
//   under it leaves the header alone;
// - `onComposerClosed()` redraws what a saved note changes outside the code;
// - `onAsked()` follows the run a question asked from the composer started;
// - `marginBox()` is the box the notes beside the code stand in, or null while they do not;
// - `onFileShown()` is told a file was drawn, opened or read again;
// - `onFileOpened()` is told a file was opened, not read again (the Memory tab recalls for it);
// - `onModeChanged()` is told a Markdown file switched between Rendered and Source.
export function codeView({
  state,
  codeEl,
  rowsEl,
  markdownEl,
  codeEmptyEl,
  menu,
  files,
  indexNotes,
  indexMarks,
  openMapNode,
  openNote,
  traceFromHere,
  onActiveLine,
  deleteNote,
  workDeletedWith,
  noteChange,
  beforeOpen,
  headerHeld,
  onComposerClosed,
  onAsked,
  onFileOpened,
  onFileShown,
  onModeChanged = () => {},
  marginBox,
}) {
  // One code line's height in px: `--line-height` in app.css until the settings arrive, then
  // what they give (`setLineHeight`).
  let lineHeight = parseFloat(
    getComputedStyle(document.documentElement).getPropertyValue("--line-height"),
  );

  // The rendered window of lines: [first, last).
  let rendered = { first: 0, last: 0 };

  // Where the composer stands: over the page and beside its line, not among the rows, which are
  // taken out as the code scrolls.
  const hostEl = $("composer-host");

  // How far down a card beside the last lines reaches (notes-margin.js), in px of the content.
  let overhang = 0;

  let lastFileRaw = null;

  // How a Markdown file is shown: "rendered" by default, or "source" for line-anchored work.
  let markdownMode = "source";

  function isMarkdownFile() {
    return Boolean(state.file && isMarkdownPath(state.file.path));
  }

  function isRendered() {
    return isMarkdownFile() && markdownMode === "rendered";
  }

  function fileSourceText() {
    return state.file.lines.map((tokens) => lineText(tokens)).join("\n");
  }

  function scrollToAnchor(anchor) {
    return isRendered() ? scrollToMarkdownAnchor(markdownEl, anchor, codeEl) : false;
  }

  function syncMarkdownView({ forceCode = false } = {}) {
    const showingRendered = isRendered();
    rowsEl.hidden = showingRendered;
    markdownEl.hidden = !showingRendered;
    if (showingRendered) {
      fillMarkdown(markdownEl, fileSourceText(), {
        document: true,
        basePath: state.file.path,
        onAnchor: scrollToAnchor,
      });
    } else if (forceCode) {
      renderCode({ force: true });
    } else {
      redecorateRows();
    }
  }

  function setMarkdownMode(mode, { resetScroll = true } = {}) {
    if (!isMarkdownFile()) return false;

    const next = mode === "rendered" ? "rendered" : "source";
    if (next === markdownMode) return true;

    if (next === "rendered") {
      if (state.composer?.text.trim()) {
        state.composer.node.querySelector("textarea").focus();

        return false;
      }

      if (state.composer) {
        state.composer = null;
        dropComposer();
        onComposerClosed();
      }

      state.selection = null;
      visualMode = false;

      // No line is the place of a note here: the dock's Note and `c` both write on the file.
      landed = null;
      if (!findBar.hidden) closeFind();
    }

    markdownMode = next;
    if (resetScroll) codeEl.scrollTop = 0;
    if (!headerHeld()) renderHeader(state.file.path);
    syncMarkdownView({ forceCode: next === "source" });
    onActiveLine();
    onModeChanged();

    return true;
  }

  // The reply to `api/file`: { ok, body, raw }, the body a file view or the reason it failed.
  async function fetchFile(path) {
    const response = await fetch(`api/file?path=${encodeURIComponent(path)}`);
    const raw = await response.text();
    return {
      ok: response.ok,
      status: response.status,
      body: response.ok ? JSON.parse(raw) : raw,
      raw,
    };
  }

  // Opens `path` in the code pane. Returns whether it was shown: not when a draft note would
  // be lost (the composer is focused instead), and not when a newer open overtook this one.
  async function openFile(path) {
    return (await openFileFor(path, { onlyFound: false })) === "shown";
  }

  let openSeq = 0;

  // As `openFile`, saying why a file was not shown: "held" (a draft note keeps the pane),
  // "superseded" (a newer open overtook this one), "failed" (the read got no answer, which a
  // toast says), or, with `onlyFound`, "missing" (the file cannot be read, and the open file
  // stays, where `openFile` would show the reason instead).
  async function openFileFor(path, options) {
    const composer = state.composer;
    const outcome = await readAndShow(path, options);

    // An empty composer the open let go of closed without `closeComposer`: what waits for the
    // composer to close (a refresh it held back, app.js) is told all the same, or the notes
    // and the file list would stay as they were until the window next took the focus. Not
    // when a note was begun meanwhile: that composer says so when it closes.
    if (composer && !state.composer) onComposerClosed();

    return outcome;
  }

  async function readAndShow(path, { onlyFound, recordHistory = true }) {
    if (state.composer?.text.trim()) {
      state.composer.node.querySelector("textarea").focus();

      return "held";
    }

    // The changes view and the send step's prompt cover the code pane: the file opened takes
    // their place, unless a note being written in the changes view holds it.
    if (beforeOpen() === false) return "held";

    const seq = ++openSeq;
    state.composer = null;
    dropComposer();
    state.wanted = path;
    let reply;
    try {
      reply = await fetchFile(path);
    } catch (error) {
      if (seq !== openSeq) return "superseded";
      // A read that never got an answer: the open file stays as it was, and the empty
      // composer that was let go of is drawn away. Drawn even when this open let go of none:
      // an open this one overtook may have, and returned without drawing.
      if (state.wanted === path) state.wanted = state.file?.path ?? null;
      renderCode({ force: true });
      showError(`Cannot open ${path}: ${error?.message ?? error}`);

      return "failed";
    }

    if (seq !== openSeq || state.wanted !== path) return "superseded";

    // A note begun on the open file while this one was read holds the pane, as one begun
    // before: drawn over this file, it would be saved on it, at the other's lines.
    if (state.composer) {
      state.wanted = state.file?.path ?? null;

      return "held";
    }

    if (onlyFound && !reply.ok) {
      state.wanted = state.file?.path ?? null;
      // The file stays; an empty composer closed above, or by an open this one overtook, must
      // go from it too, or its node would stay drawn with no state behind its Save and Discard.
      renderCode({ force: true });

      return "missing";
    }

    const leftPlace =
      recordHistory && !stepping && state.file && state.file.path !== path ? currentPlace() : null;
    showFile(path, reply, { keepView: false });
    if (leftPlace && state.file) {
      history.jump(leftPlace, { path: state.file.path, line: 1, scrollTop: 0, selection: null });
    }

    onFileOpened();

    return "shown";
  }

  // Draws a reply of `fetchFile`. `keepView` is for the same file read again after it may have
  // changed on disk: the scroll position stays, and so does the selection while it still fits
  // in the file.
  function showFile(path, reply, { keepView }) {
    const previous = state.file?.path;
    const lines = reply.ok ? reply.body.lines.length : 0;
    const selected = Math.max(state.selection?.anchor ?? 0, state.selection?.head ?? 0);
    if (!keepView || selected >= lines) {
      state.selection = null;
      visualMode = false;
    }

    const unchanged =
      keepView && previous === path && reply.ok && reply.raw != null && reply.raw === lastFileRaw;
    const isMd = reply.ok && isMarkdownPath(path);
    if (!keepView || previous !== path) {
      markdownMode = isMd ? "rendered" : "source";
    } else if (!isMd) {
      markdownMode = "source";
    }

    if (reply.ok) {
      state.file = reply.body;
      lastFileRaw = reply.raw ?? null;
      codeEmptyEl.hidden = true;
      codeEmptyEl.classList.remove("has-problem");

      // The gutter fits the file's largest line number, and at least three digits so short
      // files keep one width.
      const digits = Math.max(3, String(lines).length);
      rowsEl.style.setProperty("--gutter-digits", String(digits));
    } else {
      state.file = null;
      lastFileRaw = null;
      markdownMode = "source";
      codeEmptyEl.hidden = false;
      // Beside the pane's two hints, which come back with the next project: not in their place.
      codeEmptyEl.classList.add("has-problem");
      codeEmptyEl.querySelector(".problem").textContent = whyNotShown(path, reply, {
        root: state.repo?.root,
        deleted: state.repo?.fileStatus?.[path] === "D",
      });
    }

    indexNotes();
    indexMarks();

    // The changes view and the send step's prompt hold the header while they are open over the
    // file; a refresh of the file under them (on focus, or as a run moves on) leaves it alone.
    if (!headerHeld()) renderHeader(path);
    if (shouldReveal(previous, path, { keepView })) files.reveal(path);
    if (!keepView) {
      codeEl.scrollTop = 0;
      held = null;
      landed = null;
    }

    if (isRendered()) {
      if (!findBar.hidden) {
        findBar.hidden = true;
        findMatcher = null;
      }
      syncMarkdownView();
    } else {
      markdownEl.hidden = true;
      rowsEl.hidden = false;
      if (unchanged) {
        redecorateRows();
      } else {
        renderCode({ force: true });
      }
    }

    onActiveLine();

    // The matches found in the lines shown before are another file's, or this one's before
    // its lines moved: found again, and from where the find was when the file is the same.
    if (!findBar.hidden && !isRendered()) findInFile({ keep: keepView && previous === path });
    onFileShown();
  }

  function renderHeader(path) {
    const parts = path.split("/");
    const crumbs = $("crumbs");
    crumbs.replaceChildren(
      parts
        .slice(0, -1)
        .map((part) => `${part} / `)
        .join(""),
    );
    crumbs.append(el("b", "", parts.at(-1)));
    const meta = $("file-meta");
    if (state.file && isMarkdownFile()) {
      const toggle = segmented(
        "markdown-mode",
        [
          ["rendered", "Rendered"],
          ["source", "Source"],
        ],
        markdownMode,
        (mode) => setMarkdownMode(mode),
        { label: "Markdown view" },
      );
      keepFocus(meta, () =>
        meta.replaceChildren(
          toggle,
          el("span", "meta-counts", countText(state.file.lines.length, "line")),
        ),
      );
    } else {
      meta.textContent = state.file ? countText(state.file.lines.length, "line") : "";
    }
  }

  // Gives the pane's header back to the open file when a view over it closes; clears it when
  // no file is open.
  function restoreHeader() {
    if (state.file) renderHeader(state.file.path);
    else {
      $("crumbs").replaceChildren();
      $("file-meta").textContent = "";
    }
  }

  // The lines of the map's node last shown in the code, tinted while that file is open:
  // `{ path, start, end }`, 0-based and inclusive, or null.
  let mapped = null;

  // The 0-based line of the open file the map follows in place of the first visible one, set
  // when the map showed its node's lines here, or null. Until the engineer scrolls, clicks or
  // types in the code: the scroll to those lines passes other nodes' lines on its way, and
  // ends with them a third of the way down, and the map must stay on the node clicked.
  let held = null;

  // The 0-based line last gone to (a file opened at a line, a definition, a match, a note saved),
  // or null: where the keyboard's line cursor goes on from (`cursorLine`), until a click or a
  // key of the cursor selects lines. The old selection, which a jump keeps, is elsewhere then.
  let landed = null;

  // The map follows the first visible line again, at once: a click or a key may move nothing
  // that would tell it.
  function release() {
    if (held === null) return;
    held = null;
    onActiveLine();
  }
  for (const type of ["wheel", "pointerdown", "keydown"]) {
    codeEl.addEventListener(type, release, { passive: true });
  }

  codeEl.addEventListener("pointerdown", () => (landed = null), { passive: true });

  // Brings the file at `path` into the pane: opens it, or, when it is the open file already,
  // clears what covers it (the changes view, the send step's prompt), as opening does. Resolves
  // to whether the pane shows it.
  async function bringFile(path) {
    if (state.file?.path !== path) return openFile(path);
    return beforeOpen() !== false;
  }

  let anchorSeq = 0;

  // Opens the file of the map's code reference `anchor` (diagram.js), with its lines a third
  // of the way down and tinted, or at the top for a whole file. A folder has no file: the
  // caller shows it in the file list.
  async function showAnchor(anchor) {
    const seq = ++anchorSeq;
    const lines = anchor.target === "lines" ? anchor.lines : null;
    if (!(await bringFile(anchor.path))) return false;
    if (seq !== anchorSeq) return false;
    if (lines && isRendered()) setMarkdownMode("source", { resetScroll: false });
    mapped = lines && { path: anchor.path, start: lines.start - 1, end: lines.end - 1 };
    held = lines && lines.start - 1;
    landed = held;
    redecorateRows();
    scrollSmoothly(codeEl, lines ? lineTop(lines.start - 1) - codeEl.clientHeight / 3 : 0);

    return true;
  }

  // Opens a line or file note's file, at the note's lines or at the top. A folder note has no
  // file: the file list shows it (file-list.js, `showFolder`).
  async function showNote(note) {
    if (!(await bringFile(note.path))) return;
    if (onLines(note) && isRendered()) setMarkdownMode("source", { resetScroll: false });
    // The note's lines, not the map's node, are what the pane shows now; a pane already there
    // does not scroll, so the map is told here.
    held = null;
    landed = onLines(note) ? note.lines.start - 1 : null;
    onActiveLine();

    // A third of the way down reads better than the very top edge.
    const top = onLines(note) ? lineTop(note.lines.start - 1) - codeEl.clientHeight / 3 : 0;
    scrollSmoothly(codeEl, top);
  }

  // ---- A virtual list ---------------------------------------------------------------------
  //
  // Only the lines near the viewport exist as elements. `.code-rows` gets top and bottom
  // padding equal to the height of the lines left out, so the scroll height is that of the
  // whole file.

  function lineCount() {
    return state.file ? state.file.lines.length : 0;
  }

  // The y position of the top of line `index` inside the scroll content.
  function lineTop(index) {
    return ROWS_PADDING + index * lineHeight;
  }

  // The line at scroll offset `y`: the inverse of `lineTop`.
  function lineAt(y) {
    const index = Math.floor((y - ROWS_PADDING) / lineHeight);
    return Math.max(0, Math.min(lineCount(), index));
  }

  let viewportHeight = 0;

  function renderCode({ force = false } = {}) {
    if (isRendered()) return;

    const count = lineCount();
    const viewHeight = viewportHeight || codeEl.clientHeight;
    const visibleFirst = lineAt(codeEl.scrollTop);
    const visibleLast = Math.min(count, lineAt(codeEl.scrollTop + viewHeight) + 1);

    // Scrolling inside the rendered window needs no new elements.
    const { first, last } = rendered;
    const covered = visibleFirst >= first && visibleLast <= last;
    const nearEdge =
      (visibleFirst - first < OVERSCAN / 2 && first > 0) ||
      (last - visibleLast < OVERSCAN / 2 && last < count);
    if (!force && covered && !nearEdge) return;

    const newFirst = Math.max(0, visibleFirst - OVERSCAN);
    const newLast = Math.min(count, visibleLast + OVERSCAN);
    rendered = { first: newFirst, last: newLast };

    // When scrolling overlaps the existing rendered window, incrementally remove exiting edge
    // rows and prepend/append entering edge rows instead of tearing down and rebuilding all ~120
    // rows.
    const canDiff =
      !force &&
      last > first &&
      newFirst < last &&
      newLast > first &&
      rowsEl.childElementCount === last - first;
    if (canDiff) {
      if (newFirst > first) {
        let drop = newFirst - first;
        while (drop > 0 && rowsEl.firstElementChild) {
          rowsEl.firstElementChild.remove();
          drop -= 1;
        }
      }

      if (newLast < last) {
        let drop = last - newLast;
        while (drop > 0 && rowsEl.lastElementChild) {
          rowsEl.lastElementChild.remove();
          drop -= 1;
        }
      }

      if (newFirst < first) {
        const before = document.createDocumentFragment();
        for (let index = newFirst; index < first; index += 1) before.append(lineRow(index));
        rowsEl.prepend(before);
      }

      if (newLast > last) {
        const after = document.createDocumentFragment();
        for (let index = last; index < newLast; index += 1) after.append(lineRow(index));
        rowsEl.append(after);
      }

      setRowsPadding();

      return;
    }

    const fragment = document.createDocumentFragment();
    for (let index = newFirst; index < newLast; index += 1) fragment.append(lineRow(index));
    rowsEl.replaceChildren(fragment);
    setRowsPadding();
  }

  // Stands in for the lines that are not rendered, and leaves room under the last one for the
  // cards that reach past it.
  function setRowsPadding() {
    const { first, last } = rendered;
    const end = 2 * ROWS_PADDING + lineCount() * lineHeight;
    const below = Math.max(0, overhang - end);
    rowsEl.style.paddingTop = `${ROWS_PADDING + first * lineHeight}px`;
    rowsEl.style.paddingBottom = `${ROWS_PADDING + (lineCount() - last) * lineHeight + below}px`;
  }

  function lineRow(index) {
    const row = el("div", "ln");
    row.dataset.line = String(index);

    // The + that hovering a line number shows, as in GitHub's and GitLab's diff views. It is
    // out of the Tab order: the keyboard way is a selection and `c`.
    const add = el("button", "add-note", "+");
    add.type = "button";
    add.tabIndex = -1;
    add.setAttribute("aria-label", `Add a note on line ${index + 1}`);
    row.append(add, el("span", "n", String(index + 1)));

    row.append(appendTokens(el("span", "c"), state.file.lines[index]));

    decorateRow(row, index);

    return row;
  }

  // Highlights inline find-in-file substring matches inside `.ln > .c` without dropping syntax
  // color tokens. When `findRegex` is null, restores the original token spans if previously marked.
  function applyFindHighlight(row, index) {
    const codeSpan = row.querySelector(".c");
    if (!codeSpan) return;

    const active = !findBar.hidden && findMatcher !== null;
    const isCurrent = active && findMatches[findIndex] === index + 1;
    const key = active ? `${findQueryKey}:${isCurrent ? 1 : 0}` : "";
    if ((codeSpan.dataset.findKey ?? "") === key) return;

    codeSpan.dataset.findKey = key;
    const tokens = state.file?.lines[index];
    if (!tokens) return;

    codeSpan.replaceChildren();
    if (!active) {
      appendTokens(codeSpan, tokens);

      return;
    }

    const text = lineText(tokens);
    findMatcher.lastIndex = 0;
    const ranges = [];
    let m;
    while ((m = findMatcher.exec(text)) !== null) {
      if (m[0].length === 0) {
        findMatcher.lastIndex += 1;
        if (findMatcher.lastIndex > text.length) break;
        continue;
      }
      ranges.push([m.index, m.index + m[0].length]);
      if (ranges.length >= 200) break;
    }

    if (ranges.length === 0) {
      appendTokens(codeSpan, tokens);

      return;
    }

    let pos = 0;
    let r = 0;
    for (const [cls, slice] of tokens) {
      let local = 0;
      while (local < slice.length) {
        const abs = pos + local;
        while (r < ranges.length && ranges[r][1] <= abs) r += 1;
        const hit = r < ranges.length && ranges[r][0] <= abs && abs < ranges[r][1];
        const endAbs = hit
          ? Math.min(pos + slice.length, ranges[r][1])
          : r < ranges.length
            ? Math.min(pos + slice.length, ranges[r][0])
            : pos + slice.length;
        const part = slice.slice(local, endAbs - pos);
        if (hit) {
          const mark = el("mark", isCurrent ? "find-hit current" : "find-hit", part);
          if (cls) mark.classList.add(cls);
          codeSpan.append(mark);
        } else if (cls) {
          codeSpan.append(el("span", cls, part));
        } else {
          codeSpan.append(part);
        }

        local = endAbs - pos;
      }
      pos += slice.length;
    }
  }

  // Applies selection, map and note styling to a row. Called for new rows and again when the
  // selection, the notes or the analysis change, so those changes do not rebuild the rows.
  function decorateRow(row, index) {
    row.classList.toggle("selected", isSelected(index));
    row.classList.toggle("jumped", jumped?.path === state.file?.path && jumped.index === index);
    const onMap = mapped?.path === state.file?.path && mapped.start <= index && index <= mapped.end;
    row.classList.toggle("mapped", onMap);
    applyFindHighlight(row, index);

    // The stripe and chip are replaced only when their key changes, as the remark below is.
    const mark = state.mapMarkers ? (state.markByLine.get(index) ?? null) : null;
    if ((row.dataset.markKey ?? null) !== (mark?.key ?? null)) drawMark(row, mark);

    const noteMark = state.noteMarkByLine.get(index) ?? null;
    row.classList.toggle("noted", Boolean(noteMark));
    if ((row.dataset.noteKey ?? null) !== (noteMark?.key ?? null)) drawNoteMark(row, noteMark);
  }

  // Draws `mark` (app.js, `markByLine`) on `row`, or nothing for null: the stripe at the
  // gutter's left edge, beside the line number rather than in it, whose press would start a
  // line selection; a flow's step number; and on the node's first line its chip, before any
  // note chip, and the count of other diagrams on the line.
  function drawMark(row, mark) {
    for (const old of row.querySelectorAll(".map-stripe, .map-step, .map-chip, .map-chip-more")) {
      old.remove();
    }

    if (mark === null) {
      delete row.dataset.markKey;

      return;
    }

    row.dataset.markKey = mark.key;
    const number = row.querySelector(".n");
    const stripe = el("button", "map-stripe");
    stripe.type = "button";
    stripe.tabIndex = -1;
    stripe.classList.toggle("outdated", mark.outdated);
    stripe.title = mark.outdated ? `${mark.label} (outdated)` : mark.label;
    stripe.setAttribute("aria-label", `Map: ${mark.label}`);
    number.before(stripe);
    if (mark.step !== null) number.before(el("span", "map-step", String(mark.step)));
    if (!mark.chip) return;

    const noteChip = row.querySelector(".note-chip, .note-chip-more");
    const chip = el("button", "map-chip", mark.chip.label);
    chip.type = "button";
    chip.tabIndex = -1;
    chip.title = mark.chip.label;
    row.insertBefore(chip, noteChip);
    const { others } = mark.chip;
    if (others.length === 0) return;

    const more = el("button", "map-chip-more", `+${others.length}`);
    more.type = "button";
    more.tabIndex = -1;
    const diagrams = others.length === 1 ? "diagram" : "diagrams";
    more.setAttribute("aria-label", `${others.length} more ${diagrams} on this line`);
    row.insertBefore(more, noteChip);
  }

  // Draws `mark` (app.js, `noteMarkByLine`) on `row`, or nothing for null: the amber stripe
  // along the gutter's right edge spanning the note's lines, its clickable chip on its first
  // line, and a `+N` menu button when other notes overlap on that line.
  function drawNoteMark(row, mark) {
    for (const old of row.querySelectorAll(".note-stripe, .note-chip, .note-chip-more")) {
      old.remove();
    }

    if (mark === null) {
      delete row.dataset.noteKey;

      return;
    }

    row.dataset.noteKey = mark.key;
    const number = row.querySelector(".n");
    const stripe = el("button", "note-stripe");
    stripe.type = "button";
    stripe.tabIndex = -1;
    stripe.classList.toggle("resolved", mark.resolved);
    stripe.title = mark.resolved ? `${mark.label} (resolved)` : mark.label;
    stripe.setAttribute("aria-label", `Note: ${mark.label}`);
    number.after(stripe);
    if (!mark.chip) return;

    const chip = el("button", "note-chip", mark.chip.label);
    chip.type = "button";
    chip.tabIndex = -1;
    chip.classList.toggle("resolved", mark.chip.resolved);
    chip.title = mark.chip.label;
    row.append(chip);
    const { others } = mark.chip;
    if (others.length === 0) return;

    const more = el("button", "note-chip-more", `+${others.length}`);
    more.type = "button";
    more.tabIndex = -1;
    const noun = others.length === 1 ? "note" : "notes";
    more.setAttribute("aria-label", `${others.length} more ${noun} on this line`);
    row.append(more);
  }

  function redecorateRows() {
    if (isRendered()) {
      onActiveLine();
      return;
    }
    for (const row of rowsEl.querySelectorAll(".ln")) {
      decorateRow(row, Number(row.dataset.line));
    }
    onActiveLine();
  }

  // The line the map follows (docs/review-assist.md, "Code to diagram"), `{ path, line }` with
  // `line` 1-based: the composer's first line, else the selection's moving end, else the line
  // the map showed (`held`), else the first visible line. Null with no file or an empty one.
  function activeLine() {
    const count = lineCount();
    if (count === 0) return null;
    if (isRendered()) return { path: state.file.path, line: 1 };

    const index =
      state.composer?.start ?? state.selection?.head ?? held ?? lineAt(codeEl.scrollTop);

    return { path: state.file.path, line: Math.min(Math.max(index, 0), count - 1) + 1 };
  }

  // A new code font size: the line at the top stays at the top. The scroll offset is in
  // pixels, and the same offset at another line height would show another part of the file.
  function setLineHeight(height) {
    if (height === lineHeight) return;

    if (isRendered()) {
      lineHeight = height;

      return;
    }

    const top = lineAt(codeEl.scrollTop);
    lineHeight = height;
    if (!state.file) return;

    // Update the spacer padding for the new line height first so setting `scrollTop` is not
    // clamped to the old document height, then render the visible rows once.
    setRowsPadding();
    codeEl.scrollTop = lineTop(top);
    renderCode({ force: true });
    placeComposer();
  }

  // ---- Selection --------------------------------------------------------------------------

  function selectedRange() {
    const selection = state.selection;
    if (!selection) return null;
    return {
      start: Math.min(selection.anchor, selection.head),
      end: Math.max(selection.anchor, selection.head),
    };
  }

  function isSelected(index) {
    const range = state.composer ?? selectedRange();
    return Boolean(range) && range.start <= index && index <= range.end;
  }

  function lineOfEvent(event) {
    const row = event.target.closest?.(".ln");
    return row ? Number(row.dataset.line) : null;
  }

  let dragging = false;

  rowsEl.addEventListener("mousedown", (event) => {
    if (event.button !== 0 || !event.target.classList.contains("n")) return;

    const line = lineOfEvent(event);
    if (line === null || state.composer) return;

    event.preventDefault();
    codeEl.focus();

    // A text selection elsewhere would otherwise stay highlighted, and be what Copy copies.
    window.getSelection().removeAllRanges();
    const anchor = event.shiftKey && state.selection ? state.selection.anchor : line;
    state.selection = { anchor, head: line };
    dragging = true;
    redecorateRows();
  });

  rowsEl.addEventListener(
    "mousemove",
    (event) => {
      // A refresh while dragging can drop the selection (the file shrank below it).
      if (!dragging || !state.selection) return;

      if ((event.buttons & 1) === 0) {
        dragging = false;

        return;
      }

      const line = lineOfEvent(event);
      if (line === null || line === state.selection.head) return;

      const prevHead = state.selection.head;
      state.selection.head = line;
      const lo = Math.min(prevHead, line);
      const hi = Math.max(prevHead, line);
      for (const row of rowsEl.children) {
        if (!row.classList.contains("ln")) continue;
        const idx = Number(row.dataset.line);
        if (idx >= lo && idx <= hi) row.classList.toggle("selected", isSelected(idx));
      }
    },
    { passive: true },
  );

  // A drag across the code text selects the lines it touches, as a drag in the gutter does, so
  // the next `c` or right-click acts on them. The text stays highlighted for copying. A plain
  // click in the code clears the selection, as in an editor, and leaves the cursor there.
  //
  // While the button is down, `textDrag.lines` follows the browser's selection. It is kept
  // rather than read once at the release: a drag that scrolls the pane makes the virtual list
  // rebuild its rows, and the browser drops the selection with the nodes it was in. The
  // release itself may land anywhere, the sidebar included.
  let textDrag = null;

  rowsEl.addEventListener("mousedown", (event) => {
    // A press on the + or on a map or note stripe/chip starts neither a text selection nor a
    // drag, whose release would clear the selection: its click adds/opens the note or map.
    if (
      event.target.closest(
        ".add-note, .map-stripe, .map-chip, .map-chip-more, .note-stripe, .note-chip, .note-chip-more",
      )
    ) {
      event.preventDefault();

      return;
    }

    // Cmd-click on a name jumps to its definition. It starts no drag, so the selection stays
    // as it was: the mouseup below finds no `textDrag`.
    if (event.button === 0 && event.metaKey && event.target.closest(".c")) {
      event.preventDefault();
      jumpFromPoint(event.clientX, event.clientY);

      return;
    }

    // Gutter click/drag always exits keyboard visual mode.
    visualMode = false;
    if (event.button !== 0 || event.target.classList.contains("n") || state.composer) return;

    textDrag = { lines: null, line: lineOfEvent(event) };
  });

  // The + on a line: a note on that line, or on the whole selection when the line is in it.
  // A map stripe or chip opens the map at its node; a note stripe or chip opens the note's
  // detail; and a `+N` button opens a menu of the other diagrams or notes on that line.
  rowsEl.addEventListener("click", (event) => {
    const line = lineOfEvent(event);
    const mark = state.markByLine.get(line);
    const noteMark = state.noteMarkByLine.get(line);
    if (event.target.closest(".map-stripe")) {
      if (mark) openMapNode(mark.diagramId, mark.nodeId);
    } else if (event.target.closest(".map-chip")) {
      if (mark?.chip) openMapNode(mark.chip.diagramId, mark.chip.nodeId);
    } else if (event.target.closest(".map-chip-more")) {
      if (!mark?.chip?.others) return;
      const others = mark.chip.others.map((other) => ({
        label: other.label,
        detail: other.diagramTitle,
        run: () => openMapNode(other.diagramId, other.nodeId),
      }));
      menu.open(event.clientX, event.clientY, others);
    } else if (event.target.closest(".note-stripe")) {
      if (noteMark) openNote(noteMark.noteId);
    } else if (event.target.closest(".note-chip")) {
      if (noteMark?.chip) openNote(noteMark.chip.noteId);
    } else if (event.target.closest(".note-chip-more")) {
      if (!noteMark?.chip?.others) return;
      const others = noteMark.chip.others.map((other) => ({
        label: other.noteId,
        detail: other.body,
        run: () => openNote(other.noteId),
      }));
      menu.open(event.clientX, event.clientY, others);
    } else if (event.target.closest(".add-note")) {
      const range = selectedRange();
      const inSelection = range && range.start <= line && line <= range.end;
      openComposer(inSelection ? range : { start: line, end: line });
    }
  });

  document.addEventListener("selectionchange", () => {
    if (textDrag) textDrag.lines = currentDragLines(textDrag.lines);
  });

  window.addEventListener("blur", () => {
    dragging = false;
    textDrag = null;
  });

  window.addEventListener("mouseup", (event) => {
    dragging = false;
    if (!textDrag || event.button !== 0) return;

    // `selectionchange` is delivered after the event that caused it, so the last change of
    // the drag may not have arrived yet: read the selection once more here.
    const lines = currentDragLines(textDrag.lines);
    const pressed = textDrag.line;
    textDrag = null;
    if (state.composer) return;

    visualMode = false;
    state.selection = lines ? { anchor: lines.start, head: lines.end } : null;

    // A plain click leaves the cursor on its line with nothing selected: the next `j`, `k`,
    // `c` or `q` starts from there, not from the top of the pane.
    if (!lines) landed = pressed;
    redecorateRows();
  });

  // The lines the drag covers now: those of the selection when it is in the code (none for a
  // collapsed one, a plain click), else the last ones seen (the rows it was in were rebuilt).
  function currentDragLines(last) {
    const selection = window.getSelection();
    const inCode = selection.rangeCount > 0 && rowsEl.contains(selection.anchorNode);
    return inCode ? textSelectionLines() : last;
  }

  // The lines the browser's text selection covers in the code, or null when nothing is
  // selected there. As in VS Code, the line a selection starts on counts even when it starts
  // at that line's end, and the line it ends on does not count when it ends at its start.
  function textSelectionLines() {
    const selection = window.getSelection();
    if (!selection || selection.isCollapsed || selection.rangeCount === 0) return null;

    const range = selection.getRangeAt(0);
    const lineOf = (node) => {
      const element = node.nodeType === Node.TEXT_NODE ? node.parentElement : node;
      const row = element?.closest(".ln");
      return row && rowsEl.contains(row) ? row : null;
    };
    const first = lineOf(range.startContainer);
    const last = lineOf(range.endContainer);
    if (!first || !last) return null;

    const start = Number(first.dataset.line);
    let end = Number(last.dataset.line);
    // A selection that runs to the very start of a line (a triple click, or a drag down to
    // the left edge) takes none of that line's text, so the line is not part of it.
    if (end > start) {
      const before = document.createRange();
      before.setStart(last.querySelector(".c") ?? last, 0);
      before.setEnd(range.endContainer, range.endOffset);
      if (before.toString() === "") end -= 1;
    }

    return { start, end };
  }

  function clearSelection() {
    visualMode = false;

    // The cursor stays where it was, with nothing selected.
    landed ??= state.selection?.head ?? null;
    state.selection = null;
    redecorateRows();
  }

  // ---- Copy -------------------------------------------------------------------------------

  // The text of lines `start` to `end` (0-based, inclusive) as the page shows them.
  function linesText({ start, end }) {
    return state.file.lines
      .slice(start, end + 1)
      .map((tokens) => lineText(tokens))
      .join("\n");
  }

  // The code the text selection covers, without the line numbers, map chips and note chips
  // that sit in the same rows: WebKit's own selection text includes them even though they cannot be
  // selected (seen 2026-11-22: a two-line selection copied the gutter's "3"). Null when the
  // selection is not in the code, or covers other lines than the selected ones (a leftover
  // from before the gutter or a right-click chose new lines).
  function selectedCodeText() {
    const lines = textSelectionLines();
    const chosen = selectedRange();
    if (!lines || !chosen || lines.start !== chosen.start || lines.end !== chosen.end) {
      return null;
    }

    const range = window.getSelection().getRangeAt(0);
    const code = (line) => rowsEl.querySelector(`.ln[data-line="${line}"] .c`);

    // How many characters of `cell` come before (container, offset), or null when that
    // position is not inside the cell (it is in the gutter, or on another line).
    const offsetIn = (cell, container, offset) => {
      if (!cell?.contains(container)) return null;

      const before = document.createRange();
      before.setStart(cell, 0);
      before.setEnd(container, offset);

      return before.toString().length;
    };

    const text = linesText(lines);
    const from = offsetIn(code(lines.start), range.startContainer, range.startOffset) ?? 0;
    const lastLine = linesText({ start: lines.end, end: lines.end });
    const to = offsetIn(code(lines.end), range.endContainer, range.endOffset) ?? lastLine.length;

    return text.slice(from, text.length - (lastLine.length - to));
  }

  rowsEl.addEventListener("copy", (event) => {
    const text = selectedCodeText();
    if (text === null) return;

    event.preventDefault();
    event.clipboardData.setData("text/plain", text);
  });

  // Cmd-C with lines selected. With text selected, the browser copies, and in the code the
  // `copy` handler fixes the text: returns false. Lines chosen in the gutter have no text
  // selection, so the whole lines are copied here: returns true.
  function copyLines() {
    if (selectedCodeText() !== null) return false;

    // Text selected elsewhere on the page (a run's message, the prompt) is what Cmd-C copies:
    // the lines chosen in the gutter stay chosen while the engineer reads another pane.
    const selection = window.getSelection();
    if (!selection.isCollapsed && !rowsEl.contains(selection.anchorNode)) return false;

    copyText(linesText(selectedRange()));

    return true;
  }

  // Copies `text` and gives the code its focus back when the fallback's selection took it.
  async function copyText(text) {
    if ((await copyToClipboard(text)) === "command") codeEl.focus();
  }

  // ---- Context menu -----------------------------------------------------------------------
  //
  // Right-click on the code opens actions for the selected lines. A click outside the
  // selection first selects the clicked line, as editors move the cursor there.

  rowsEl.addEventListener("contextmenu", (event) => {
    const line = lineOfEvent(event);
    if (line === null || !state.file) return;

    event.preventDefault();

    const range = selectedRange();
    if (!range || line < range.start || line > range.end) {
      window.getSelection().removeAllRanges();
      state.selection = { anchor: line, head: line };
      redecorateRows();
    }

    const name = state.file.definitions ? nameAtPoint(event.clientX, event.clientY) : null;
    menu.open(event.clientX, event.clientY, codeActions(line, name));
  });

  let armedDeleteNoteId = null;
  let armedDeleteTimer = null;

  function clearArmedDeleteNote() {
    armedDeleteNoteId = null;
    if (armedDeleteTimer !== null) {
      clearTimeout(armedDeleteTimer);
      armedDeleteTimer = null;
    }
  }

  function armDeleteNote(id) {
    clearArmedDeleteNote();
    armedDeleteNoteId = id;
    armedDeleteTimer = setTimeout(() => {
      armedDeleteNoteId = null;
      armedDeleteTimer = null;
    }, 5000);
  }

  // The actions for the selected lines; `line` is the one right-clicked, for its note, and
  // `name` the name right-clicked, `{ name, line }`, or null when the click was on none.
  function codeActions(line, name) {
    const range = selectedRange();
    const first = range.start + 1;
    const last = range.end + 1;
    const reference = `${state.file.path}:${first === last ? first : `${first}-${last}`}`;

    // The text selection when there is one inside the code, else the whole selected lines.
    const text = selectedCodeText() ?? linesText(range);
    // `matches` is the action's own key, which works while the menu is open, as it is shown.
    const actions = [
      {
        label: "Add Note",
        icon: uiIcon("note"),
        key: "C",
        matches: (event) => event.key === "c" && !event.metaKey,
        run: () => openComposer(range),
        disabled: Boolean(state.composer),
      },
      {
        label: "Ask",
        icon: uiIcon("ask"),
        key: "Q",
        matches: (event) => event.key === "q" && !event.metaKey,
        run: () => openComposer(range, { intent: "ask" }),
        disabled: Boolean(state.composer),
      },
      {
        label: "Copy",
        icon: uiIcon("copy"),
        key: "⌘C",
        matches: (event) => event.key === "c" && event.metaKey,
        run: () => copyText(text),
      },
      {
        label: "Copy Reference",
        icon: uiIcon("copy"),
        detail: reference,
        run: () => copyText(reference),
      },
      // From the file, not its lines: a flow starts at a node or a path
      // (src/analysis/prompt.rs, `subject`).
      {
        label: "Trace from Here",
        icon: uiIcon("route"),
        detail: state.file.path,
        run: () => traceFromHere(state.file.path),
      },
    ];
    if (name) {
      actions.push({
        label: "Go to Definition",
        icon: uiIcon("arrowRight"),
        detail: name.name,
        run: () => goToDefinition(name.name, name.line),
      });
    }

    const note = state.noteByLine.get(line);
    if (note) {
      // Require a second click within 5s before deleting from the context menu.
      const armed = armedDeleteNoteId === note.id;
      const work = workDeletedWith(note);
      const what = `Note ${note.id}${work && ` and ${work}`}`;
      actions.push({
        label: armed ? `Confirm Delete ${what}` : `Delete ${what}`,
        icon: uiIcon("trash"),
        separated: true,
        run: () => {
          if (armedDeleteNoteId === note.id) {
            clearArmedDeleteNote();
            deleteNote(note, Boolean(work));
          } else {
            armDeleteNote(note.id);
            showToast(`Right-click and choose "Confirm Delete ${what}" to delete.`);
          }
        },
      });
    }

    actions.push({
      label: "Open in Editor",
      icon: uiIcon("externalLink"),
      separated: true,
      run: async () => {
        const res = await fetch("api/open-editor", {
          method: "POST",
          body: JSON.stringify({ path: state.file.path, line: first }),
        });
        if (!res.ok) throw new Error(await res.text());
      },
    });

    return actions;
  }

  // ---- Jump to definition -----------------------------------------------------------------
  //
  // Cmd-click on a name, or Go to Definition in the right-click menu, asks the Rust process
  // where the name is defined (src/definitions.rs) and goes there; Cmd-[ and Cmd-] go back
  // and forward (app.js). The changes view and the send step's prompt do not jump.

  const picker = definitionsDialog($("definitions-dialog"));
  const history = jumpHistory();

  // Every ask is numbered; an answer to an older one, or to one cancelled, is dropped.
  let jumpAsked = 0;
  let jumpRetry = null;

  // The line the last jump landed on, 0-based, marked until the next jump: { path, index }.
  let jumped = null;

  // Set while Cmd-[ or Cmd-] opens a place, so a held key does not start a second step.
  let stepping = false;

  // The name under the point (`x`, `y`) in the code, with its 0-based line: `{ name, line }`,
  // or null on none, or on a string, keyword or comment. Walks `.c` text nodes so identifiers
  // split by `<mark class="find-hit">` resolve whole.
  function nameAtPoint(x, y) {
    const caret = document.caretRangeFromPoint(x, y);
    const node = caret?.startContainer;
    if (node?.nodeType !== Node.TEXT_NODE) return null;

    const token = node.parentElement;
    const cell = token?.closest(".c");
    if (!cell || !rowsEl.contains(cell)) return null;
    if (token !== cell && [...token.classList].some((cls) => NO_DEFINITION.has(cls))) return null;

    const walker = document.createTreeWalker(cell, NodeFilter.SHOW_TEXT);
    let totalOffset = 0;
    let foundNode = false;
    for (let cur = walker.nextNode(); cur; cur = walker.nextNode()) {
      if (cur === node) {
        totalOffset += caret.startOffset;
        foundNode = true;
        break;
      }
      totalOffset += cur.data.length;
    }

    if (!foundNode) return null;

    const fullText = cell.textContent ?? "";
    const found = nameAt(fullText, totalOffset);
    if (!found) return null;

    // Past a line's end, WebKit puts the caret after its last character: only a point on
    // the name itself counts.
    const range = document.createRange();
    const spanWalker = document.createTreeWalker(cell, NodeFilter.SHOW_TEXT);
    let pos = 0;
    let startSet = false;
    for (let cur = spanWalker.nextNode(); cur; cur = spanWalker.nextNode()) {
      const next = pos + cur.data.length;
      if (!startSet && found.start <= next) {
        range.setStart(cur, found.start - pos);
        startSet = true;
      }

      if (startSet && found.end <= next) {
        range.setEnd(cur, found.end - pos);
        break;
      }

      pos = next;
    }

    const box = range.getBoundingClientRect();
    if (x < box.left || x > box.right || y < box.top || y > box.bottom) return null;

    return { name: found.name, line: Number(cell.closest(".ln").dataset.line) };
  }

  function jumpFromPoint(x, y) {
    if (!state.file) return;

    if (!state.file.definitions) {
      showToast("No definitions for this file type.");

      return;
    }

    const found = nameAtPoint(x, y);
    if (found) goToDefinition(found.name, found.line);
  }

  // Drops a jump still asking: Escape, or a newer jump.
  function cancelJump() {
    jumpAsked += 1;
    clearTimeout(jumpRetry);
  }

  // Goes to where `name`, clicked on 0-based `line` of the open file, is defined.
  async function goToDefinition(name, line) {
    cancelJump();
    await askDefinitions(jumpAsked, name, state.file.path, line);
  }

  // Jumps to definition by spoken or typed `name`, opening the picker when several match.
  async function jumpToName(name) {
    cancelJump();
    await askDefinitions(jumpAsked, name, state.file?.path ?? "", -1);
  }

  async function askDefinitions(asked, name, from, line) {
    const query = `name=${encodeURIComponent(name)}&from=${encodeURIComponent(from)}`;
    const response = await fetch(`api/definitions?${query}`);

    // A newer jump, Escape, or another file opened meanwhile: the answer is not wanted.
    if (asked !== jumpAsked || (state.file?.path ?? "") !== from) return;

    if (!response.ok) {
      showError(await response.text());

      return;
    }

    const reply = await response.json();

    // An Escape during the parse: no further ask. A dialog opened while the index made the
    // jump wait drops it too: the list would open over that dialog, or the code under it move.
    if (asked !== jumpAsked || document.querySelector("dialog[open]")) return;

    if (reply.state === "building") {
      jumpRetry = setTimeout(() => askDefinitions(asked, name, from, line), DEFINITIONS_POLL_MS);

      return;
    }

    const { definitions, total } = reply;
    const here = (definition) =>
      line >= 0 && definition.path === from && definition.line === line + 1;
    if (definitions.length === 0) {
      showToast(`No definition found for ${name}.`);

      return;
    }

    // Taken before the list opens: a refresh while it is open may change the open file.
    const left = state.file ? currentPlace() : null;
    const target =
      definitions.length === 1 ? definitions[0] : await picker.open(name, definitions, total);
    if (!target || asked !== jumpAsked) return;

    if (here(target)) {
      showToast("This is the definition.");

      return;
    }

    const landed = { path: target.path, line: target.line, scrollTop: null, selection: null };
    const shown = await showPlace(landed);
    if (shown === "shown" && left) history.jump(left, landed);
    // The index has not seen the file go yet: it looks again on the next focus.
    else if (shown === "missing") showToast(`${target.path} is no longer there.`);
  }

  function currentPlace() {
    return {
      path: state.file.path,
      line: isRendered() ? 1 : lineAt(codeEl.scrollTop) + 1,
      scrollTop: codeEl.scrollTop,
      selection: state.selection && { ...state.selection },
      markdownMode: isMarkdownFile() ? markdownMode : null,
    };
  }

  // Shows `place`, opening its file when another one is open. A place left before comes back
  // with its scroll offset and selection; a new one has its line a third of the way down, and
  // the selection of the file it was jumped from when that is the same file. Resolves to
  // "shown", "missing" (its file is gone), or "superseded" (a draft note holds the pane, or
  // another open overtook this one), as `jumpHistory().step` takes.
  async function showPlace(place) {
    if (state.file?.path !== place.path) {
      const opened = await openFileFor(place.path, { onlyFound: true, recordHistory: false });
      if (opened === "held") return "superseded";
      if (opened !== "shown") return opened;
    }

    const returning = place.scrollTop !== null;
    if (!returning && isRendered()) {
      setMarkdownMode("source", { resetScroll: false });
    } else if (returning && place.markdownMode && isMarkdownFile()) {
      setMarkdownMode(place.markdownMode, { resetScroll: false });
    }

    if (returning && !isRendered()) {
      const fits = place.selection && Math.max(place.selection.anchor, place.selection.head);
      state.selection = fits !== null && fits < lineCount() ? { ...place.selection } : null;
    }

    // A place left before is wherever the pane was scrolled to: no line of it is marked.
    jumped = returning || isRendered() ? null : { path: place.path, index: place.line - 1 };
    landed = returning || isRendered() ? null : place.line - 1;
    held = null;
    redecorateRows();
    if (returning || isRendered()) codeEl.scrollTo({ top: place.scrollTop ?? 0, behavior: "auto" });
    else scrollSmoothly(codeEl, lineTop(place.line - 1) - codeEl.clientHeight / 3);

    return "shown";
  }

  // Shows line `line` (1-based) of the open file a third of the way down, marked as a jump
  // marks it: find in file's match. Not the map's node mark, which would stay on the line and
  // move the map, and at once, not smoothly, as each key typed in the find box moves it.
  function showLine(line) {
    if (!state.file) return;
    if (isRendered()) setMarkdownMode("source", { resetScroll: false });
    jumped = { path: state.file.path, index: line - 1 };
    landed = line - 1;
    redecorateRows();
    codeEl.scrollTo({ top: lineTop(line - 1) - codeEl.clientHeight / 3, behavior: "auto" });
  }

  async function stepHistory(direction) {
    if (stepping || !state.file) return;

    // A draft note keeps the pane, and its lines on screen: no step, not even in the file.
    if (state.composer?.text.trim()) {
      state.composer.node.querySelector("textarea").focus();

      return;
    }

    cancelJump();
    stepping = true;
    try {
      await history.step(direction, currentPlace(), showPlace);
    } finally {
      stepping = false;
    }
  }

  // ---- Keyboard line navigation & visual selection (j/k, arrows, v, gg/G) ------------------
  let visualMode = false;
  let lastGAt = 0;

  // The line last gone to, while it is on screen: scrolled away from, it is not where the
  // engineer reads.
  function landedLine() {
    if (landed === null || landed >= lineCount()) return null;

    const top = lineTop(landed);
    const visible =
      top + lineHeight > codeEl.scrollTop && top < codeEl.scrollTop + codeEl.clientHeight;

    return visible ? landed : null;
  }

  // The 0-based line the keyboard's cursor is on.
  function cursorLine() {
    return landedLine() ?? state.selection?.head ?? Math.max(0, (activeLine()?.line ?? 1) - 1);
  }

  function moveCursor(targetLine, extend) {
    const max = lineCount() - 1;
    if (max < 0) return;

    const clamped = Math.max(0, Math.min(max, targetLine));
    const anchor = extend ? (landedLine() ?? state.selection?.anchor ?? clamped) : clamped;
    state.selection = { anchor, head: clamped };
    landed = null;
    jumped = null;
    const top = lineTop(clamped);
    const bottom = top + lineHeight;
    if (top < codeEl.scrollTop + lineHeight) {
      codeEl.scrollTop = Math.max(0, top - lineHeight * 2);
    } else if (bottom > codeEl.scrollTop + codeEl.clientHeight - lineHeight) {
      codeEl.scrollTop = bottom - codeEl.clientHeight + lineHeight * 2;
    }

    redecorateRows();
    onActiveLine();
  }

  codeEl.addEventListener("keydown", (event) => {
    if (isComposing(event) || state.composer || !state.file || isRendered()) return;
    if (event.target.matches("input, textarea, select, [contenteditable]")) return;
    if (event.metaKey || event.ctrlKey || event.altKey) return;

    const max = lineCount() - 1;
    if (max < 0) return;
    if (event.key !== "g" || event.shiftKey) lastGAt = 0;
    const currentLine = cursorLine();
    if (event.key === "j" || event.key === "J" || event.key === "ArrowDown") {
      event.preventDefault();
      moveCursor(currentLine + 1, event.shiftKey || visualMode);
    } else if (event.key === "k" || event.key === "K" || event.key === "ArrowUp") {
      event.preventDefault();
      moveCursor(currentLine - 1, event.shiftKey || visualMode);
    } else if (event.key === "v" && !event.shiftKey) {
      event.preventDefault();
      visualMode = !visualMode;
      if (visualMode && (!state.selection || landedLine() !== null)) {
        moveCursor(currentLine, false);
      }
    } else if (event.key === "G") {
      event.preventDefault();
      moveCursor(max, visualMode);
    } else if (event.key === "g" && !event.shiftKey) {
      const now = Date.now();
      if (now - lastGAt < 500) {
        lastGAt = 0;
        event.preventDefault();
        moveCursor(0, visualMode);
      } else {
        lastGAt = now;
      }
    }
  });

  // ---- Find in file (Cmd-F) and go to line (Cmd-G) -----------------------------------------
  //
  // The bar above the code: what is typed is looked for in the open file's lines (with optional
  // case-sensitive and regex toggles), and `:` then a number goes to that line.

  const findBar = $("code-find-bar");
  const findInput = $("code-find-input");
  const findCount = $("code-find-count");
  const findCaseBtn = $("code-find-case");
  const findRegexBtn = $("code-find-regex");

  // The 1-based lines that match, and which of them the pane shows.
  let findMatches = [];
  let findIndex = 0;
  let findCaseSensitive = false;
  let findUseRegex = false;
  let findMatcher = null;
  let findQueryKey = "";

  function buildFindRegex(raw) {
    if (!raw || raw.startsWith(":")) return null;
    const source = findUseRegex ? raw : raw.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    return new RegExp(source, findCaseSensitive ? "g" : "gi");
  }

  // Finds what the box holds in the open file. `keep`: the file was read again (a refresh),
  // and the engineer is still where they were: the find goes on from the match at or after the
  // line last shown, not from the first.
  function findInFile({ keep = false } = {}) {
    const raw = findInput.value;
    const was = keep ? findMatches[findIndex] : undefined;
    findMatches = [];
    findIndex = 0;
    findMatcher = null;
    findQueryKey = `${findCaseSensitive ? 1 : 0}:${findUseRegex ? 1 : 0}:${raw}`;
    if (!state.file || !raw) {
      findCount.textContent = "";
      redecorateRows();

      return;
    }

    if (raw.startsWith(":")) {
      const line = Number(raw.slice(1).trim());
      const max = lineCount();
      if (Number.isInteger(line) && line >= 1 && line <= max) {
        findMatches = [line];
        findCount.textContent = `Line ${line}/${max}`;
      } else {
        findCount.textContent = `1–${max}`;
      }

      redecorateRows();

      return;
    }

    try {
      findMatcher = buildFindRegex(raw);
    } catch {
      findCount.textContent = "Invalid regex";
      redecorateRows();

      return;
    }

    if (!findCaseSensitive && !findUseRegex) {
      const needle = raw.toLowerCase();
      const lines = searchableLines(state.file.lines);
      for (let index = 0; index < lines.length; index += 1) {
        if (lines[index].includes(needle)) findMatches.push(index + 1);
      }
    } else {
      for (let index = 0; index < state.file.lines.length; index += 1) {
        findMatcher.lastIndex = 0;
        if (findMatcher.test(lineText(state.file.lines[index]))) findMatches.push(index + 1);
      }
    }

    if (was !== undefined && findMatches.length > 0) {
      const at = findMatches.findIndex((line) => line >= was);
      findIndex = at === -1 ? findMatches.length - 1 : at;
    }

    findCount.textContent = findMatches.length
      ? `${findIndex + 1} / ${findMatches.length}`
      : "0 matches";
    redecorateRows();
  }

  // Shows the match `delta` after the one shown (0 for that one), wrapping round.
  function stepFind(delta) {
    if (!state.file || findMatches.length === 0) return;

    findIndex = (findIndex + delta + findMatches.length) % findMatches.length;
    if (!findInput.value.startsWith(":")) {
      findCount.textContent = `${findIndex + 1} / ${findMatches.length}`;
    }

    showLine(findMatches[findIndex]);
  }

  // Opens the bar, with `initial` in its box when given: ":" for Cmd-G, the caret after it.
  function openFind(initial = "") {
    if (isRendered()) setMarkdownMode("source", { resetScroll: false });
    findBar.hidden = false;
    if (initial !== "") findInput.value = initial;
    findInFile();
    findInput.focus();
    if (initial === ":") findInput.setSelectionRange(1, 1);
    else findInput.select();
  }

  // Closes the bar, and returns whether it was open.
  function closeFind() {
    if (findBar.hidden) return false;

    findBar.hidden = true;
    findMatcher = null;
    redecorateRows();
    codeEl.focus();

    return true;
  }

  findCaseBtn?.addEventListener("click", () => {
    findCaseSensitive = !findCaseSensitive;
    findCaseBtn.setAttribute("aria-pressed", String(findCaseSensitive));
    findInFile({ keep: true });
    if (findMatches.length > 0 && !findInput.value.startsWith(":")) stepFind(0);
    findInput.focus();
  });
  findRegexBtn?.addEventListener("click", () => {
    findUseRegex = !findUseRegex;
    findRegexBtn.setAttribute("aria-pressed", String(findUseRegex));
    findInFile({ keep: true });
    if (findMatches.length > 0 && !findInput.value.startsWith(":")) stepFind(0);
    findInput.focus();
  });

  findInput.addEventListener("input", () => {
    findInFile();
    if (findMatches.length > 0 && !findInput.value.startsWith(":")) stepFind(0);
  });
  findInput.addEventListener("keydown", (event) => {
    if (isComposing(event)) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      closeFind();
    } else if (event.key === "Enter") {
      event.preventDefault();
      if (!findInput.value.startsWith(":")) stepFind(event.shiftKey ? -1 : 1);
      else if (findMatches.length > 0) {
        stepFind(0);
        closeFind();
      }
    }
  });
  $("code-find-prev").addEventListener("click", () => stepFind(-1));
  $("code-find-next").addEventListener("click", () => stepFind(1));
  $("code-find-close").addEventListener("click", closeFind);

  // ---- Composer ---------------------------------------------------------------------------

  // Opens the composer on `range` (0-based lines), by default the selection. The context
  // menu passes the lines it was opened on, so its Add note acts on them whatever happened
  // to the selection between the right-click and the click. With `intent` "ask" it asks a
  // question about the lines instead (docs/review-assist.md, "Ask without changing"): saving
  // sends it at once to the default agent, which only reads.
  function openComposer(range = selectedRange() ?? cursorRange(true), options = {}) {
    const { intent = "change", text = "" } = options;
    if (!range || state.composer) return;
    if (isRendered()) setMarkdownMode("source", { resetScroll: false });
    // A line asked for by number (a diff's, of a file that has shrunk since) may be past the
    // end: the note goes on the last line, as a composer past it would never be drawn.
    const last = lineCount() - 1;
    if (last < 0) return;
    if (range.end > last) range = { start: Math.min(range.start, last), end: last };
    state.selection = { anchor: range.start, head: range.end };
    landed = null;

    // The composer opens under the selection, so the selection must be on screen to see it.
    const top = lineTop(range.start);
    const bottom = lineTop(range.end) + lineHeight;
    if (top < codeEl.scrollTop || bottom > codeEl.scrollTop + codeEl.clientHeight) {
      codeEl.scrollTop = top - codeEl.clientHeight / 3;
    }

    const composer = { ...range, intent, text, saving: false, node: null };
    composer.node = buildComposer(composer);
    state.composer = composer;
    hostEl.replaceChildren(composer.node);
    hostEl.hidden = false;
    renderCode({ force: true });
    onActiveLine();
    const textarea = composer.node.querySelector("textarea");
    if (text) {
      textarea.value = text;
      textarea.style.height = `${textarea.scrollHeight}px`;
    }

    placeComposer();
    textarea.focus({ preventScroll: true });
    if (intent === "ask") showAskWarning(composer);
  }

  // The line the cursor was left on with nothing selected (a note just saved or put away, a
  // jump, a click): `c` and `q` write about it, as they would after one press of an arrow.
  // The cursor is not drawn, so with `keys` it counts only while the code has the keys: from
  // the Run tab or the notes, a key would open a note on a line nobody is looking at.
  function cursorRange(keys = false) {
    if (keys && !codeEl.contains(document.activeElement)) return null;
    const line = landedLine();
    return line === null ? null : { start: line, end: line };
  }

  // Asks a question about the selected lines, as `q` does.
  function askOnSelection() {
    openComposer(undefined, { intent: "ask" });
  }

  // The working tree's changes since the last commit, above the question once read: the agent
  // reads that commit, and the asked file's lines may differ there. Nothing when they cannot be
  // read: the question can go all the same.
  async function showAskWarning(composer) {
    const path = state.file.path;
    let reply = null;
    try {
      const response = await fetch(`api/run/uncommitted?file=${encodeURIComponent(path)}`);
      if (response.ok) reply = await response.json();
    } catch {
      // A request that never got an answer costs the warning only.
    }

    if (!reply || state.composer !== composer) return;

    const warning = askWarning(reply);
    if (!warning || state.composer !== composer) return;

    composer.node.querySelector("textarea").before(warning);
    placeComposer();
  }

  // Closes the composer, saving its text as a note first when `save` is set. When saving
  // fails, the composer stays open with the reason in its label, so the text is not lost.
  async function closeComposer({ save }) {
    const composer = state.composer;
    if (!composer || composer.saving) return;

    const saves = save && composer.text.trim() !== "";
    if (saves) {
      composer.saving = true;
      // What is sent is the text as it is now: an edit typed meanwhile would be lost when the
      // composer closes, so none can be made until the save ends.
      const textarea = composer.node.querySelector("textarea");
      const saveButton = composer.node.querySelector("[data-action=save]");
      textarea.readOnly = true;
      if (saveButton) saveButton.disabled = true;
      let failure;
      try {
        failure = await saveNote(composer);
      } catch (error) {
        failure = `cannot ${composer.intent === "ask" ? "ask" : "save the note"}: ${error}`;
      } finally {
        composer.saving = false;
        textarea.readOnly = false;
        if (saveButton) saveButton.disabled = false;
      }

      if (failure) {
        const label = composer.node.querySelector(".composer-label");
        label.textContent = failure;
        label.classList.add("failed");

        return;
      }
    }

    state.composer = null;
    dropComposer();
    state.selection = null;
    visualMode = false;
    landed = composer.end;
    renderCode({ force: true });
    onActiveLine();
    onComposerClosed();
    if (saves && composer.intent === "ask") onAsked();
    codeEl.focus();
  }

  // Sends the composer's note to the Rust process with the text the page showed on its lines,
  // so a file changed on disk meanwhile cannot attach the note to other text; a question goes
  // to `api/run/ask`, which saves it only once its run starts (src/run.rs, `Runner::ask`).
  // Returns the reason on failure, or null.
  async function saveNote(composer) {
    const note = {
      path: state.file.path,
      lines: { start: composer.start + 1, end: composer.end + 1 },
      snippet: linesText(composer),
      body: composer.text,
    };
    const outcome = await noteChange(() =>
      composer.intent === "ask"
        ? fetch("api/run/ask", { method: "POST", body: JSON.stringify({ note }) })
        : fetch("api/notes", { method: "POST", body: JSON.stringify(note) }),
    );
    if (!outcome.ok) return outcome.text;
    if (outcome.taken) indexNotes();

    return null;
  }

  // Builds the composer's element once, when it opens.
  function buildComposer(composer) {
    const node = $("composer-template").content.firstElementChild.cloneNode(true);

    const kind = composer.intent === "ask" ? "Ask" : "Note";
    const label =
      composer.start === composer.end
        ? `${kind} on line ${composer.start + 1}`
        : `${kind} on lines ${composer.start + 1} to ${composer.end + 1}`;
    node.querySelector("label").textContent = label;
    node.querySelector(".composer-line").textContent =
      composer.start === composer.end
        ? String(composer.start + 1)
        : `${composer.start + 1}-${composer.end + 1}`;
    const textarea = node.querySelector("textarea");
    textarea.placeholder = composer.intent === "ask" ? "Ask, then ⌘↵" : "Write, then ⌘↵";
    if (composer.intent === "ask") {
      const save = node.querySelector("[data-action=save]");
      save.title = "Ask (⌘↵)";
      save.setAttribute("aria-label", "Ask");
    }

    const dictation = attachDictation(textarea);
    node.querySelector(".buttons").prepend(dictation.button);
    const countLines = (text) => text.split("\n").length;
    let lastLength = composer.text.length;
    let lastLines = countLines(composer.text);
    let shrunk = false;
    let resizeRaf = null;
    textarea.addEventListener("input", () => {
      composer.text = textarea.value;
      const lines = countLines(textarea.value);
      if (textarea.value.length < lastLength || lines < lastLines) shrunk = true;
      lastLength = textarea.value.length;
      lastLines = lines;

      // Defer the resize and the composer's new place into a single animation frame, and
      // skip `height = "auto"` when text grew without overflowing the current height.
      if (resizeRaf !== null) return;

      resizeRaf = requestAnimationFrame(() => {
        resizeRaf = null;
        const needsShrink = shrunk;
        shrunk = false;
        if (!textarea.isConnected) return;

        if (needsShrink || textarea.scrollHeight > textarea.clientHeight) {
          textarea.style.height = "auto";
          textarea.style.height = `${textarea.scrollHeight}px`;
          placeComposer();
        }
      });
    });
    textarea.addEventListener("keydown", (event) => {
      // A candidate an input method has not confirmed yet is not the note's text.
      if (isComposing(event)) return;
      // Cmd-Shift-Enter is Send, which the window's handler answers.
      if (event.key === "Enter" && event.metaKey && !event.shiftKey) {
        closeComposer({ save: true });
      }
    });

    node.querySelector("[data-action=save]").addEventListener("click", () => {
      closeComposer({ save: true });
    });
    node.querySelector("[data-action=discard]").addEventListener("click", () => {
      closeComposer({ save: false });
    });

    return node;
  }

  function dropComposer() {
    hostEl.replaceChildren();
    hostEl.hidden = true;
  }

  // Puts the composer beside its first line, in the margin while the notes stand there, else
  // over the code's right end and under its last line; never past the code's own edges, so it
  // stays in sight when its line is scrolled away.
  function placeComposer() {
    const composer = state.composer;
    if (!composer) return;

    const pane = codeEl.getBoundingClientRect();
    const margin = marginBox();
    const width = margin ? margin.width : Math.min(320, pane.width - 32);
    hostEl.style.width = `${Math.round(width)}px`;
    hostEl.style.left = `${Math.round(margin ? margin.left : pane.right - width - 16)}px`;
    const height = hostEl.offsetHeight;
    const at = (index) => pane.top + lineTop(index) - codeEl.scrollTop;
    let top = margin ? at(composer.start) : at(composer.end + 1) + 4;
    if (!margin && top + height > pane.bottom - 8) top = at(composer.start) - height - 4;
    const last = pane.bottom - height - 8;
    hostEl.style.top = `${Math.round(Math.max(pane.top + 8, Math.min(top, last)))}px`;
  }

  // A note on the selected lines or the cursor's, or, with neither, what `otherwise` offers.
  function noteHere(intent, otherwise) {
    const range = selectedRange() ?? cursorRange();
    if (range) openComposer(range, { intent });
    else if (state.file) otherwise(state.file.path);
  }

  // ---- Scrolling --------------------------------------------------------------------------

  let renderQueued = false;
  codeEl.addEventListener(
    "scroll",
    () => {
      menu.close();
      placeComposer();
      if (renderQueued) return;

      renderQueued = true;
      requestAnimationFrame(() => {
        renderQueued = false;
        renderCode();
        // Inside the rendered window `renderCode` draws nothing, but the first visible line
        // moved all the same.
        onActiveLine();
      });
    },
    { passive: true },
  );

  new ResizeObserver((entries) => {
    const height = entries[0]?.contentRect.height ?? 0;
    if (height > 0) viewportHeight = height;
    renderCode();
    placeComposer();
  }).observe(codeEl);

  return {
    fetchFile,
    openFile,
    showFile,
    restoreHeader,
    bringFile,
    showNote,
    showAnchor,
    openFind,
    closeFind,
    lineCount,
    lineTop,
    setOverhang(next) {
      if (next === overhang) return;
      overhang = next;
      setRowsPadding();
    },
    placeComposer,
    noteHere,
    activeLine,
    render: renderCode,
    redecorate: redecorateRows,
    setLineHeight,
    clearSelection,
    copyLines,
    openComposer,
    askOnSelection,
    closeComposer,
    cancelJump,
    jumpToName,
    stepHistory,
    isRendered,
    scrollToAnchor,
  };
}
