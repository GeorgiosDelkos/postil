// The code pane: the open file as a virtual list, the selection of lines and the keyboard's cursor
// on them. Its other parts are in code-find.js, code-jump.js, code-composer.js, code-copy.js,
// code-menu.js and code-marks.js.

import { codeComposer } from "./code-composer.js";
import { codeCopy } from "./code-copy.js";
import { codeFind } from "./code-find.js";
import { codeJump } from "./code-jump.js";
import {
  drawMark,
  drawMemoryMark,
  drawNoteMark,
  memoryButton,
  memoryTick,
  noteTick,
} from "./code-marks.js";
import { codeMenu } from "./code-menu.js";
import {
  $,
  appendTokens,
  countText,
  el,
  isComposing,
  keepFocus,
  plainButton,
  scrollSmoothly,
} from "./dom.js";
import { showError } from "./toast.js";
import { memoriesInOrder, memoryLook, memoryMark, memoryTicks, ticksAt } from "./memory-marks.js";
import { scrollToMarkdownAnchor } from "./markdown-links.js";
import { fillMarkdown } from "./markdown-view.js";
import { isMarkdownPath } from "./markdown-targets.js";
import { lineText, onLines } from "./note-place.js";
import { controlButton, segmented } from "./settings-controls.js";
import { shouldReveal, whyNotShown } from "./tree.js";
import { uiIcon } from "./ui-icons.js";

// `.code-rows` has this much padding above the first and below the last line (app.css).
const ROWS_PADDING = 12;
// How tall a tick on the code's right edge is, in px (`.memory-tick`, `.note-rail-tick`).
const TICK_HEIGHT = 14;
// Lines rendered beyond each edge of the viewport. Arbitrary: enough that a fast flick
// does not show blank space before the next render, few enough that a render stays cheap.
const OVERSCAN = 40;

// `state` is the page's state: the view keeps `file`, `wanted`, `selection` and `composer`,
// and reads `noteByLine`, `noteMarkByLine`, `markByLine`, `mapMarkers`, `memories`,
// `memoryMarkByLine` and `memoriesLoading`. `menu` is the context menu (context-menu.js) and
// `files` the file list (file-list.js), which `reveal`s the open file.
// The callbacks:
// - `indexNotes()` derives `noteByLine`, `noteMarkByLine` and `noteCountByPath` again after the
//   file or the notes changed, `indexMarks()` derives `markByLine` after the file changed, and
//   `indexMemories()` `memories` and `memoryMarkByLine`;
// - `openMemory(id)` opens a team memory's dialog, a click on its mark;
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
  railEl,
  menu,
  files,
  indexNotes,
  indexMarks,
  indexMemories,
  openMemory,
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

  // How far down a card beside the last lines reaches (notes-margin.js), in px of the content.
  let overhang = 0;

  // The memories' ticks drawn on the code's right edge (`drawRail`).
  let railTicks = [];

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
    drawRail();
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
      if (draftHolds()) return false;

      if (state.composer) {
        dropComposer();
        onComposerClosed();
      }

      state.selection = null;
      visualMode = false;

      // No line is the place of a note here: the dock's Note and `c` both write on the file.
      landed = null;
      if (findIsOpen()) closeFind();
    }

    markdownMode = next;
    if (resetScroll) codeEl.scrollTop = 0;
    if (!headerHeld()) renderHeader(state.file.path);
    syncMarkdownView({ forceCode: next === "source" });
    onActiveLine();
    onModeChanged();

    return true;
  }

  // Turns a Markdown file shown rendered to its source, where lines can be shown.
  function showSource() {
    if (isRendered()) setMarkdownMode("source", { resetScroll: false });
  }

  // Whether a draft note holds the pane; it gets the focus then.
  function draftHolds() {
    if (!state.composer?.text.trim()) return false;

    state.composer.node.querySelector("textarea").focus();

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
    if (draftHolds()) return "held";

    // The changes view and the send step's prompt cover the code pane: the file opened takes
    // their place, unless a note being written in the changes view holds it.
    if (beforeOpen() === false) return "held";

    const seq = ++openSeq;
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
      recordHistory && !isStepping() && state.file && state.file.path !== path
        ? currentPlace()
        : null;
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
      codeEmptyEl.hidden = lines > 0;
      codeEmptyEl.classList.toggle("has-problem", lines === 0);
      if (lines === 0) codeEmptyEl.querySelector(".problem").textContent = `${path} is empty.`;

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
        gitStatus: state.repo?.fileStatus?.[path],
      });
    }

    indexNotes();
    indexMarks();
    indexMemories();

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
      if (findIsOpen()) dropFind();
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
    if (findIsOpen() && !isRendered()) findInFile({ keep: keepView && previous === path });
    onFileShown();
  }

  function renderHeader(path) {
    const parts = path.split("/");
    const crumbs = $("crumbs");
    const folders = parts.slice(0, -1).map((part) => `${part} / `);
    crumbs.replaceChildren(el("b", "", parts.at(-1)));
    if (folders.length > 0) crumbs.prepend(el("span", "crumb-folders", folders.join("")));
    const meta = $("file-meta");
    const memories = state.file ? [...loadingInHeader(), ...memoriesInHeader()] : [];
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
      toggle.classList.add("markdown-mode");

      // In its place where the pane is too narrow for both choices (styles/work.css).
      const [other, text] =
        markdownMode === "source" ? ["rendered", "Rendered"] : ["source", "Source"];
      const swap = controlButton(
        text,
        "markdown-mode-other",
        () => setMarkdownMode(other),
        "markdown-mode-other",
      );
      swap.setAttribute("aria-label", `Show ${text.toLowerCase()}`);
      passFocusOnHide(toggle, () => swap);
      passFocusOnHide(swap, () => toggle.querySelector('[aria-checked="true"]'));

      keepFocus(meta, () =>
        meta.replaceChildren(
          ...memories,
          toggle,
          swap,
          el("span", "meta-counts", countText(state.file.lines.length, "line")),
        ),
      );
    } else {
      const count = state.file ? countText(state.file.lines.length, "line") : "";
      keepFocus(meta, () => meta.replaceChildren(...memories, el("span", "meta-counts", count)));
    }
  }

  // Gives the focus to `next()` when `control` loses it because the pane's new width hides it.
  // WebKit tells of that with a `focusout` that names nothing focused after it.
  function passFocusOnHide(control, next) {
    control.addEventListener("focusout", ({ target, relatedTarget }) => {
      if (relatedTarget || !target.isConnected || target.checkVisibility()) return;

      const shown = next();
      if (shown?.checkVisibility()) shown.focus();
    });
  }

  // Says the open file's memories are loading, or that it has none, or nothing.
  function loadingInHeader() {
    if (state.memoriesNone) {
      const none = el("span", "meta-counts memory-none", "No memories");
      none.title = "Found none tied to this file. The Memory tab lists what may be related.";

      return [none];
    }
    if (!state.memoriesLoading) return [];

    const said = el("span", "memory-loading");
    said.title = "Loading memories…";
    said.append(uiIcon("refresh"), el("span", "memory-loading-words", said.title));

    return [said];
  }

  // The button of every memory of the open file, those on no line too: `[button]`, or none. It
  // lists them down the file, and choosing one goes to its line.
  function memoriesInHeader() {
    if (state.memories.length === 0) return [];

    const button = memoryButton(memoryMark(state.memories));
    button.dataset.focusKey = "file-memories";
    button.addEventListener("click", () => {
      const { left, bottom } = button.getBoundingClientRect();
      goToOneOf(state.memories, left, bottom + 4);
    });

    return [button];
  }

  // Goes to the one memory of `found`, or lists them at (`x`, `y`) to choose from.
  function goToOneOf(found, x, y) {
    const { path } = state.file;
    const memories = memoriesInOrder(found, lineCount());
    if (memories.length === 1) {
      void goToMemory(memories[0], path);

      return;
    }

    menu.open(
      x,
      y,
      memories.map((memory, index) => ({
        ...memoryAction(memory),
        detail: memory.line ? `line ${memory.line}` : "whole file",
        separated: index > 0 && !memory.line && Boolean(memories[index - 1].line),
        run: () => goToMemory(memory, path),
      })),
    );
  }

  function memoryAction(memory) {
    const { word, icon, tone } = memoryLook(memory);

    return { label: `${word}: ${memory.summary}`, icon: uiIcon(icon, `memory-icon ${tone}`) };
  }

  // Goes to the line of the file `path` that `memory` is on, where its mark opens it; one of the
  // whole file opens here. Another file opened since the list was drawn does not have the line.
  async function goToMemory(memory, path) {
    if (!memory.line) {
      openMemory(memory.id);

      return;
    }

    await goToLine(memory.line, path);
  }

  // Goes to 1-based line `line` of the file `path`, if it is still the open one. As a jump to a
  // definition: Cmd-[ goes back, and a line already gone to is no new place.
  async function goToLine(line, path) {
    if (state.file?.path !== path) return;

    const isThere = !isRendered() && landedLine() === line - 1;
    const left = currentPlace();
    const landing = { path, line, scrollTop: null, selection: null };
    if ((await showPlace(landing)) !== "shown") return;

    if (!isThere) history.jump(left, landing);
    codeEl.focus({ preventScroll: true });
  }

  // Draws a tick on the code's right edge for each line with a memory and each line a note
  // starts on, where the line is in the whole file, or in a file shorter than the pane beside the
  // line itself. The memories of the whole file share one at the top, above the others.
  function drawRail() {
    const pane = viewportHeight || codeEl.clientHeight;
    const whole = Math.max(2 * ROWS_PADDING + lineCount() * lineHeight, overhang, pane);
    const half = TICK_HEIGHT / 2;
    const ofFile = memoriesInOrder(state.memories, lineCount()).filter(({ line }) => !line);
    const topFrom = (first) => (line) => {
      const top = Math.round(((lineTop(line) + lineHeight / 2) / whole) * pane);

      return Math.max(first, Math.min(pane - half, top));
    };
    const underFile = topFrom(ofFile.length > 0 ? half + TICK_HEIGHT : half);
    railTicks = isRendered() ? [] : memoryTicks(state.memoryMarkByLine, underFile, TICK_HEIGHT);
    if (!isRendered() && ofFile.length > 0) {
      railTicks.unshift({ lines: [], top: half, mark: memoryMark(ofFile) });
    }

    const starts = [...state.noteMarkByLine].filter(([, mark]) => mark.chip).map(([line]) => line);
    const noteTicks = isRendered()
      ? []
      : ticksAt(starts, topFrom(half), TICK_HEIGHT).map((group) => ({
          ...group,
          notes: group.lines.map((line) => state.noteMarkByLine.get(line)),
        }));

    const key = JSON.stringify([
      railTicks.map(({ lines, top, mark }) => [lines, top, mark.key]),
      noteTicks.map(({ lines, top, notes }) => [lines, top, notes.map((mark) => mark.key)]),
    ]);
    if (railEl.dataset.key === key) return;

    railEl.dataset.key = key;
    railEl.hidden = railTicks.length + noteTicks.length === 0;
    railEl.replaceChildren(
      ...railTicks.map((tick) => memoryTick(tick)),
      ...noteTicks.map((tick) => noteTick(tick)),
    );
  }

  // The rail is beside the code, not in it: a wheel over a tick scrolls the code all the same.
  railEl.addEventListener("wheel", (event) => {
    event.preventDefault();
    codeEl.scrollBy({ top: event.deltaY, left: event.deltaX, behavior: "auto" });
  });

  railEl.addEventListener("click", (event) => {
    if (event.target.classList.contains("note-rail-tick")) {
      goToLine(Number(event.target.dataset.line) + 1, state.file?.path);

      return;
    }

    const tick = railTicks[[...railEl.children].indexOf(event.target)];
    if (!tick) return;

    // Several memories of one line are one place to go to: its mark lists them. Those of the whole
    // file, on no line, are listed here.
    const { memories } = tick.mark;
    const listed = tick.lines.length === 1 ? memories.slice(0, 1) : memories;
    goToOneOf(listed, event.clientX, event.clientY);
  });

  // Opens the one memory of `memories`, or a menu of them at (`x`, `y`).
  function openMemories(memories, x, y) {
    if (memories.length === 1) {
      openMemory(memories[0].id);

      return;
    }

    menu.open(
      x,
      y,
      memories.map((memory) => ({
        ...memoryAction(memory),
        run: () => openMemory(memory.id),
      })),
    );
  }

  // The memories of the open file changed (`indexMemories`): its lines, header and rail show them.
  function memoriesChanged() {
    if (!state.file) return;

    redecorateRows();
    drawRail();
    if (!headerHeld()) renderHeader(state.file.path);
  }

  // The open file's memories began or ended loading (`state.memoriesLoading`, `memoriesNone`).
  function memoriesLoadingChanged() {
    if (state.file && !headerHeld()) renderHeader(state.file.path);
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
  // caller shows it in the file list. Cmd-[ goes back from lines of the open file too, as from a
  // definition in it (`goToLine`); another file's opening keeps the place left itself.
  async function showAnchor(anchor) {
    const seq = ++anchorSeq;
    const lines = anchor.target === "lines" ? anchor.lines : null;
    // The line `held` is where the pane is, or is still gliding to: a hit clicked twice is one
    // jump, and one left on the way is come back to, not whatever line was passing.
    const isThere = !isRendered() && (held ?? landedLine()) === (lines?.start ?? 0) - 1;
    const left = lines && !isThere && state.file?.path === anchor.path ? currentPlace() : null;
    if (left && held !== null && landedLine() === null) {
      left.line = held + 1;
      left.scrollTop = thirdDown(held);
    }

    if (!(await bringFile(anchor.path))) return false;
    if (seq !== anchorSeq) return false;
    if (left) {
      history.jump(left, {
        path: anchor.path,
        line: lines.start,
        scrollTop: null,
        selection: null,
      });
    }

    if (lines) showSource();
    mapped = lines && { path: anchor.path, start: lines.start - 1, end: lines.end - 1 };
    held = lines && lines.start - 1;
    landed = held;
    redecorateRows();
    scrollSmoothly(codeEl, lines ? thirdDown(lines.start - 1) : 0);

    return true;
  }

  // Opens a line or file note's file, at the note's lines or at the top. A folder note has no
  // file: the file list shows it (file-list.js, `showFolder`).
  async function showNote(note) {
    if (!(await bringFile(note.path))) return;
    if (onLines(note)) showSource();
    // The note's lines, not the map's node, are what the pane shows now; a pane already there
    // does not scroll, so the map is told here.
    held = null;
    landed = onLines(note) ? note.lines.start - 1 : null;
    onActiveLine();
    scrollSmoothly(codeEl, onLines(note) ? thirdDown(note.lines.start - 1) : 0);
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

  // The scroll offset with line `index` a third of the way down, which reads better than the very
  // top edge.
  function thirdDown(index) {
    return lineTop(index) - codeEl.clientHeight / 3;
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
      for (let index = first; index < newFirst; index += 1) rowsEl.firstElementChild.remove();
      for (let index = newLast; index < last; index += 1) rowsEl.lastElementChild.remove();
      rowsEl.prepend(...rowsBetween(newFirst, first));
      rowsEl.append(...rowsBetween(last, newLast));
    } else {
      rowsEl.replaceChildren(...rowsBetween(newFirst, newLast));
    }

    setRowsPadding();
  }

  // New rows of the lines from `first` up to `last`, which is not one of them.
  function rowsBetween(first, last) {
    const rows = [];
    for (let index = first; index < last; index += 1) rows.push(lineRow(index));

    return rows;
  }

  // Stands in for the lines that are not rendered, and leaves room under the last one for the
  // cards that reach past it.
  function setRowsPadding() {
    const { first, last } = rendered;
    const end = 2 * ROWS_PADDING + lineCount() * lineHeight;
    const below = Math.max(0, overhang - end);
    rowsEl.style.paddingTop = `${ROWS_PADDING + first * lineHeight}px`;
    rowsEl.style.paddingBottom = `${ROWS_PADDING + (lineCount() - last) * lineHeight + below}px`;
    drawRail();
  }

  function lineRow(index) {
    const row = el("div", "ln");
    row.dataset.line = String(index);

    // The + that hovering a line number shows, as in GitHub's and GitLab's diff views. It is
    // out of the Tab order: the keyboard way is a selection and `c`.
    const add = plainButton("add-note", "+");
    add.tabIndex = -1;
    add.setAttribute("aria-label", `Add a note on line ${index + 1}`);
    row.append(add, el("span", "n", String(index + 1)));

    row.append(appendTokens(el("span", "c"), state.file.lines[index]));

    decorateRow(row, index);

    return row;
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

    const memory = state.memoryMarkByLine.get(index) ?? null;
    if ((row.dataset.memoryKey ?? null) !== (memory?.key ?? null)) drawMemoryMark(row, memory);
  }

  function redecorateRows() {
    if (!isRendered()) {
      for (const row of rowsEl.querySelectorAll(".ln")) decorateRow(row, Number(row.dataset.line));
    }

    drawRail();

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
    // A press on the +, on a map or note stripe/chip or on a memory's icon starts neither a text
    // selection nor a drag, whose release would clear the selection: its click adds or opens.
    if (
      event.target.closest(
        ".add-note, .map-stripe, .map-chip, .map-chip-more, .note-stripe, .note-chip, .note-chip-more, .memory-mark",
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
    const on = (selector) => event.target.closest(selector);
    const pick = (others) => menu.open(event.clientX, event.clientY, others);
    if (on(".map-stripe")) {
      if (mark) openMapNode(mark.diagramId, mark.nodeId);
    } else if (on(".map-chip")) {
      if (mark?.chip) openMapNode(mark.chip.diagramId, mark.chip.nodeId);
    } else if (on(".map-chip-more")) {
      if (!mark?.chip?.others) return;
      pick(
        mark.chip.others.map((other) => ({
          label: other.label,
          detail: other.diagramTitle,
          run: () => openMapNode(other.diagramId, other.nodeId),
        })),
      );
    } else if (on(".note-stripe")) {
      if (noteMark) openNote(noteMark.noteId);
    } else if (on(".note-chip")) {
      if (noteMark?.chip) openNote(noteMark.chip.noteId);
    } else if (on(".note-chip-more")) {
      if (!noteMark?.chip?.others) return;
      pick(
        noteMark.chip.others.map((other) => ({
          label: other.noteId,
          detail: other.body,
          run: () => openNote(other.noteId),
        })),
      );
    } else if (on(".memory-mark")) {
      const memory = state.memoryMarkByLine.get(line);
      if (memory) openMemories(memory.memories, event.clientX, event.clientY);
    } else if (on(".add-note")) {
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

  function clearSelection() {
    visualMode = false;

    // The cursor stays where it was, with nothing selected.
    landed ??= state.selection?.head ?? null;
    state.selection = null;
    redecorateRows();
  }

  const { textSelectionLines, selectedCodeText, linesText, copyLines, copyText } = codeCopy({
    state,
    codeEl,
    rowsEl,
    selectedRange,
  });

  // The line the last jump landed on, 0-based, marked until the next jump: { path, index }.
  let jumped = null;

  const {
    history,
    isStepping,
    nameAtPoint,
    jumpFromPoint,
    cancelJump,
    goToDefinition,
    jumpToName,
    stepHistory,
  } = codeJump({ state, rowsEl, currentPlace, showPlace, draftHolds });

  codeMenu({
    state,
    rowsEl,
    menu,
    lineOfEvent,
    selectedRange,
    redecorateRows,
    selectedCodeText,
    linesText,
    copyText,
    openComposer,
    nameAtPoint,
    goToDefinition,
    traceFromHere,
    deleteNote,
    workDeletedWith,
  });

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
    if (!returning) {
      showSource();
    } else if (place.markdownMode && isMarkdownFile()) {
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
    else scrollSmoothly(codeEl, thirdDown(place.line - 1));

    return "shown";
  }

  // Shows line `line` (1-based) of the open file a third of the way down, marked as a jump
  // marks it: find in file's match. Not the map's node mark, which would stay on the line and
  // move the map, and at once, not smoothly, as each key typed in the find box moves it.
  function showLine(line) {
    if (!state.file) return;
    showSource();
    jumped = { path: state.file.path, index: line - 1 };
    landed = line - 1;
    redecorateRows();
    codeEl.scrollTo({ top: thirdDown(line - 1), behavior: "auto" });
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
  }

  codeEl.addEventListener("keydown", (event) => {
    if (isComposing(event) || state.composer || !state.file || isRendered()) return;
    if (event.target.matches("input, textarea, select, [contenteditable]")) return;
    if (event.metaKey || event.ctrlKey || event.altKey) return;

    const max = lineCount() - 1;
    if (max < 0) return;
    if (event.key !== "g" || event.shiftKey) lastGAt = 0;
    const currentLine = cursorLine();
    const step = { j: 1, J: 1, ArrowDown: 1, k: -1, K: -1, ArrowUp: -1 }[event.key];
    if (step) {
      event.preventDefault();
      moveCursor(currentLine + step, event.shiftKey || visualMode);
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

  const { openFind, closeFind, dropFind, findIsOpen, findInFile, applyFindHighlight } = codeFind({
    state,
    lineCount,
    redecorateRows,
    showLine,
    showSource,
    codeEl,
  });

  // ---- Composer ---------------------------------------------------------------------------

  const { showAskWarning, saveNote, buildComposer, hostComposer, dropComposer, placeComposer } =
    codeComposer({
      state,
      codeEl,
      lineTop,
      linesText,
      marginBox,
      noteChange,
      indexNotes,
      closeComposer,
    });

  // Opens the composer on `range` (0-based lines), by default the selection. The context
  // menu passes the lines it was opened on, so its Add note acts on them whatever happened
  // to the selection between the right-click and the click. With `intent` "ask" it asks a
  // question about the lines instead (docs/review-assist.md, "Ask without changing"): saving
  // sends it at once to the default agent, which only reads.
  function openComposer(range = selectedRange() ?? cursorRange(true), options = {}) {
    const { intent = "change", text = "" } = options;
    if (!range || state.composer) return;
    showSource();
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
      codeEl.scrollTop = thirdDown(range.start);
    }

    const composer = { ...range, intent, text, saving: false, node: null };
    composer.node = buildComposer(composer);
    hostComposer(composer);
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

  // Saves the composer's text, and resolves to whether it was. When it was not, the composer
  // stays open with the reason in its label.
  async function saveComposer(composer) {
    composer.saving = true;
    // What is sent is the text as it is now: an edit typed meanwhile would be lost when the
    // composer closes, so none can be made until the save ends.
    const textarea = composer.node.querySelector("textarea");
    const saveButton = composer.node.querySelector("[data-action=save]");
    textarea.readOnly = true;
    saveButton.disabled = true;
    let failure;
    try {
      failure = await saveNote(composer);
    } catch (error) {
      failure = `cannot ${composer.intent === "ask" ? "ask" : "save the note"}: ${error}`;
    }

    composer.saving = false;
    textarea.readOnly = false;
    saveButton.disabled = false;
    if (!failure) return true;

    const label = composer.node.querySelector(".composer-label");
    label.textContent = failure;
    label.classList.add("failed");

    return false;
  }

  // Closes the composer, saving its text as a note first when `save` is set. When saving
  // fails, the composer stays open, so the text is not lost.
  async function closeComposer({ save }) {
    const composer = state.composer;
    if (!composer || composer.saving) return;

    const saves = save && composer.text.trim() !== "";
    if (saves && !(await saveComposer(composer))) return;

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

  // A note on the selected lines or the cursor's, or, with neither, what `otherwise` offers.
  // With `keys`, `c` or `q` asked for it: a control elsewhere that has the focus keeps them, and
  // a cursor they may not write on yet is not passed over for the whole file.
  function noteHere(intent, otherwise, { keys = false } = {}) {
    const range = selectedRange() ?? cursorRange(keys);
    if (range) {
      openComposer(range, { intent });

      return;
    }

    const focused = document.activeElement;
    const elsewhere = focused !== document.body && !codeEl.contains(focused);
    if (keys && (elsewhere || landedLine() !== null)) return;

    if (state.file && !state.composer) otherwise(state.file.path);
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
    drawRail();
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
    memoriesChanged,
    memoriesLoadingChanged,
    setLineHeight,
    clearSelection,
    copyLines,
    openComposer,
    closeComposer,
    cancelJump,
    jumpToName,
    stepHistory,
    isRendered,
    scrollToAnchor,
  };
}
