// The file list's tree (file-list.js): only the rows in view are drawn, and the arrow keys move
// between them. tree.js has its rules, and file-rows.js its rows.

import { isFolderRow, rowOf, rowSelector } from "./file-rows.js";
import { once } from "./motion.js";
import { ancestors, folderCounts, visibleRows } from "./tree.js";

// The height of a row in pixels, as app.css has it (`.file, .dir { height: var(--control-lg) }`),
// and how many rows are drawn above and below those in view, for smooth scrolling.
const ROW_HEIGHT = 32;
const OVERSCAN = 20;
const PADDING_BOTTOM = 8;

// Rows new to a tree already drawn arrive one after another (`.arriving` in app.css), each
// `--i` steps after the first, and those past `MAX_STAGGER` with it.
const MAX_STAGGER = 10;

// `treeRow(item, totals)` draws a row (file-rows.js), and `setFolderOpen(path, open)` opens or
// closes a folder and draws the list again.
export function fileTree({ state, filesEl, treeRow, setFolderOpen }) {
  // Whether the list shows the tree now, rather than a flat list or a search's hits.
  let shown = false;
  // Every row of the open folders (`visibleRows`), each one's index by its path, and the notes
  // in each folder.
  let items = [];
  let indexByPath = new Map();
  let totals = new Map();
  // The repository whose tree is drawn: another one's rows are not new to this tree.
  let root = null;
  // The rows drawn, `[first, last)`.
  let drawn = { first: 0, last: 0 };
  // One row is in the Tab order, and the arrow keys move between rows (the ARIA tree pattern):
  // without this, Tab would stop on every file. The row's path, and the row while it is drawn.
  let tabStopPath = null;
  let tabStopRow = null;

  const has = (path) => indexByPath.has(path);
  const viewHeight = () => filesEl.clientHeight || 600;

  function focusedPath() {
    return filesEl.contains(document.activeElement) ? document.activeElement.dataset.path : null;
  }

  // Draws the tree as `state` has it now. The row with the focus is replaced, and the focus
  // moves to the new row of the same path.
  function draw() {
    shown = true;
    filesEl.setAttribute("role", "tree");
    totals = folderCounts(state.noteCountByPath);
    const known = indexByPath;
    items = visibleRows(state.tree, state.expanded);
    indexByPath = new Map(items.map(({ path }, index) => [path, index]));
    // A folder just opened, or a file just made: not the first tree, nor another project's.
    const sameRoot = root === (state.repo?.root ?? null);
    root = state.repo?.root ?? null;
    const added = items.filter(({ path }) => !known.has(path)).map(({ path }) => path);
    const arriving = new Set(sameRoot && known.size > 0 ? added : []);
    tabStopPath =
      [focusedPath(), state.file?.path, tabStopPath].find(has) ?? items[0]?.path ?? null;

    drawWindow({ force: true, arriving });
  }

  // The list shows something else: nothing of the tree is left to scroll or to take the arrow
  // keys.
  function leave() {
    shown = false;
    filesEl.removeAttribute("role");
    filesEl.style.paddingTop = "";
    filesEl.style.paddingBottom = "";
    items = [];
    indexByPath = new Map();
    drawn = { first: 0, last: 0 };
  }

  // Draws the rows in view and those around them, unless they are drawn already (`force` draws
  // them all the same). The rows of the paths in `arriving` come in one after another.
  function drawWindow({ force = false, arriving = new Set() } = {}) {
    if (!shown) return;

    const count = items.length;
    if (count === 0) {
      drawn = { first: 0, last: 0 };
      tabStopRow = null;
      filesEl.style.paddingTop = "";
      filesEl.style.paddingBottom = "";
      filesEl.replaceChildren();

      return;
    }

    const height = viewHeight();
    const maxScroll = Math.max(0, count * ROW_HEIGHT + PADDING_BOTTOM - height);
    const wasScrolledTo = filesEl.scrollTop;
    const scrollTop = Math.min(wasScrolledTo, maxScroll);
    const firstInView = Math.max(0, Math.floor(scrollTop / ROW_HEIGHT));
    const lastInView = Math.min(count, Math.ceil((scrollTop + height) / ROW_HEIGHT) + 1);
    if (!force && !isNearEdge(firstInView, lastInView)) return;

    const first = Math.max(0, firstInView - OVERSCAN);
    const last = Math.min(count, lastInView + OVERSCAN);
    drawn = { first, last };

    // A row not drawn can hold neither Tab's stop nor the focus: both move to the first row
    // in view, or Tab would pass the tree by and the arrow keys would stop with the focus lost.
    const isDrawn = (path) => {
      const index = indexByPath.get(path);
      return index !== undefined && index >= first && index < last;
    };
    if (!isDrawn(tabStopPath)) tabStopPath = items[firstInView]?.path ?? null;
    let focused = focusedPath();
    if (focused && !isDrawn(focused)) focused = tabStopPath;

    tabStopRow = null;
    let step = 0;
    const fragment = document.createDocumentFragment();
    for (const item of items.slice(first, last)) {
      const row = treeRow(item, totals);
      if (arriving.has(item.path)) {
        row.classList.add("arriving");
        once(row, "arriving");
        row.style.setProperty("--i", String(Math.min(step++, MAX_STAGGER)));
      }
      const isTabStop = item.path === tabStopPath;
      row.tabIndex = isTabStop ? 0 : -1;
      if (isTabStop) tabStopRow = row;
      fragment.append(row);
    }

    // The room of the rows not drawn is the margin of the first and the last drawn. As the
    // list's own padding it would make the list as tall, and all its rows would be in view.
    fragment.firstChild.style.marginTop = `${first * ROW_HEIGHT}px`;
    fragment.lastChild.style.marginBottom = `${(count - last) * ROW_HEIGHT}px`;
    filesEl.replaceChildren(fragment);
    filesEl.style.paddingTop = "0px";
    filesEl.style.paddingBottom = `${PADDING_BOTTOM}px`;
    if (wasScrolledTo > maxScroll) filesEl.scrollTop = maxScroll;
    if (focused) filesEl.querySelector(rowSelector(focused))?.focus({ preventScroll: true });
  }

  // Whether the rows in view, `[first, last)`, reach the last of those drawn, or nearly do with
  // more to draw there.
  function isNearEdge(first, last) {
    return (
      first < drawn.first ||
      last > drawn.last ||
      (first - drawn.first < OVERSCAN / 2 && drawn.first > 0) ||
      (drawn.last - last < OVERSCAN / 2 && drawn.last < items.length)
    );
  }

  // Scrolls the row of `path` into view, and so draws it.
  function scrollTo(path) {
    const top = indexByPath.get(path) * ROW_HEIGHT;
    const bottom = top + ROW_HEIGHT;
    if (top < filesEl.scrollTop) filesEl.scrollTop = top;
    else if (bottom > filesEl.scrollTop + viewHeight()) filesEl.scrollTop = bottom - viewHeight();

    drawWindow();
  }

  function setTabStop(row) {
    if (tabStopRow && tabStopRow !== row && tabStopRow.isConnected) tabStopRow.tabIndex = -1;
    tabStopRow = row;
    tabStopRow.tabIndex = 0;
    tabStopPath = row.dataset.path;
  }

  // Scrolls to the row of `path`, makes it Tab's stop, and gives it; null when the tree does
  // not have it.
  function stopAt(path) {
    if (!has(path)) return null;

    // Before the scroll, whose drawing would else choose another.
    tabStopPath = path;
    scrollTo(path);
    const row = filesEl.querySelector(rowSelector(path));
    if (row) setTabStop(row);

    return row;
  }

  function focus(path) {
    stopAt(path)?.focus({ preventScroll: true });
  }

  let scrollFrame = 0;
  filesEl.addEventListener(
    "scroll",
    () => {
      if (!shown || scrollFrame) return;
      scrollFrame = requestAnimationFrame(() => {
        scrollFrame = 0;
        drawWindow();
      });
    },
    { passive: true },
  );
  new ResizeObserver(() => drawWindow()).observe(filesEl);

  filesEl.addEventListener("focusin", (event) => {
    const row = rowOf(event.target);
    if (row && shown) setTabStop(row);
  });

  // The keys of a file tree in an IDE: up and down move between visible rows; right opens a
  // folder, or moves into an open one; left closes an open folder, or moves to the parent.
  // Enter and Space are the buttons' own: open the file, or toggle the folder.
  filesEl.addEventListener("keydown", (event) => {
    const row = rowOf(event.target);
    if (!row || !shown) return;

    const { path } = row.dataset;
    const index = indexByPath.get(path);
    const isFolder = isFolderRow(row);
    const isOpen = row.getAttribute("aria-expanded") === "true";
    const focusAt = (at) => focus(items[at]?.path);
    switch (event.key) {
      case "ArrowDown":
        focusAt(index + 1);
        break;
      case "ArrowUp":
        focusAt(index - 1);
        break;
      case "Home":
        focusAt(0);
        break;
      case "End":
        focusAt(items.length - 1);
        break;
      case "ArrowRight":
        if (isFolder && !isOpen) setFolderOpen(path, true);
        else if (isFolder) focusAt(index + 1);
        break;
      case "ArrowLeft":
        if (isFolder && isOpen) setFolderOpen(path, false);
        else focus(ancestors(path).at(-1));
        break;
      default:
        return;
    }

    event.preventDefault();
  });

  return { draw, leave, has, scrollTo, stopAt, focus };
}
