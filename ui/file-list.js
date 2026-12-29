// The file list in the sidebar: the repository's files as a tree (file-tree.js) or, while the
// filter has text, the best fuzzy matches (fuzzy.js); the changed files; or a search's matches
// (repo-search.js).

import { $, el, isComposing } from "./dom.js";
import { fileRows, isFolderRow, rowOf, rowSelector, rowTarget } from "./file-rows.js";
import { fileTree } from "./file-tree.js";
import { preparePaths, rank, splitLine } from "./fuzzy.js";
import { openFolders } from "./open-folders.js";
import { repoSearch, searchResults } from "./repo-search.js";
import { ancestors } from "./tree.js";

// The most fuzzy matches the file filter lists. Arbitrary: more than fit on a screen, few
// enough that every keystroke rebuilds the list without a visible delay.
const MAX_MATCHES = 100;

// With more files than this, the list is drawn once a frame while the filter is typed in.
const MANY_FILES = 5000;

// What the filter's box says in each of the sidebar's modes.
const PLACEHOLDERS = {
  files: "Find file (or file:line)",
  changed: "Filter changed files…",
  search: "Search repository (git grep)…",
};

// `state` is the page's state: the list reads `repo`, `tree`, `expanded`, `noteCountByPath`,
// `file` and `wanted`, and keeps `expanded`. `openFile(path)` opens a file in the code pane and
// resolves to whether it was shown, and `openFileAtLine(path, line)` opens it at a line;
// `codeEl` takes the focus when the filter is left. `menu` is the context menu
// (context-menu.js), and `writeNote(path, target, { intent })` opens the dialog for a note on
// the whole file or folder (`target` "file" or "folder"), or for a question about it (`intent`
// "ask"). `analyzeDeeper(path)` starts Analyze deeper on it, which waits while `isAnalyzing()`.
export function fileList({
  state,
  filesEl,
  filterEl,
  codeEl,
  openFile,
  openFileAtLine,
  menu,
  writeNote,
  analyzeDeeper,
  isAnalyzing,
}) {
  // One of `PLACEHOLDERS`.
  let mode = "files";
  // Each mode keeps what was typed in it: a file's name is not what to search the files for,
  // nor which of the changed files to show.
  const typed = { files: "", changed: "", search: "" };
  const modeButtons = {
    files: $("mode-files"),
    changed: $("mode-changed"),
    search: $("mode-search"),
  };

  // The index of the highlighted row of a flat list, which Enter opens.
  let activeMatch = 0;
  // What Search or Changed was drawn from last, to tell a redraw of the same list from another:
  // the search (`repoSearch`) or the filter's text. Null once another list was drawn.
  let shownList = null;

  const { treeRow, flatRow } = fileRows(state);
  const tree = fileTree({ state, filesEl, treeRow, setFolderOpen });
  const folders = openFolders(state);
  const search = repoSearch(render);

  function setMode(next) {
    typed[mode] = filterEl.value;
    mode = next;
    filterEl.value = typed[next];
    filterEl.placeholder = PLACEHOLDERS[next];
    for (const [name, button] of Object.entries(modeButtons)) {
      button.classList.toggle("active", name === next);
    }

    if (next === "search") {
      startSearch();
    } else {
      search.stop();
      render();
    }
  }

  function showFilesMode() {
    if (mode !== "files") setMode("files");
  }

  function focusFilter() {
    filterEl.focus();
    filterEl.select();
  }

  function openSearch() {
    setMode("search");
    focusFilter();
  }

  function startSearch() {
    search.start(filterEl.value.trim());
  }

  modeButtons.files.addEventListener("click", () => setMode("files"));
  modeButtons.changed.addEventListener("click", () => setMode("changed"));
  modeButtons.search.addEventListener("click", openSearch);

  // The file to find and the line in it, of a filter such as `path:line`.
  function readFilter() {
    const { text, line } = splitLine(filterEl.value);
    return { needle: text.toLowerCase(), line };
  }

  function render() {
    const changed = Object.keys(state.repo?.fileStatus ?? {}).sort();
    renderChangedButton(changed.length);
    if (mode === "search") {
      renderSearch();

      return;
    }

    const { needle } = readFilter();
    if (mode === "changed") {
      renderChanged(changed, needle);

      return;
    }

    shownList = null;
    if (needle) {
      renderFlat(rank(needle, preparedFiles(), MAX_MATCHES), "No file by that name.");
    } else {
      tree.draw();
    }
  }

  function renderChangedButton(count) {
    const button = modeButtons.changed;
    button.setAttribute("aria-label", count > 0 ? `Changed (${count})` : "Changed");
    button.title = count > 0 ? `${count} changed file${count > 1 ? "s" : ""}` : "Changed files";
    $("changed-dot").hidden = count === 0;
  }

  // Drawn again with the same results (a change of the git status or of the notes), the list
  // keeps its scroll and the hit that has the focus.
  function renderSearch() {
    const current = search.current();
    if (shownList === current) return;

    shownList = current;
    tree.leave();
    filesEl.scrollTop = 0;
    filesEl.replaceChildren(
      searchResults(current, (path, line) => void openFileAtLine(path, line)),
    );
  }

  // The same list drawn again (the status changed) keeps its scroll, and the focus on the same
  // file's row; another filter starts at the top.
  function renderChanged(changed, needle) {
    const scroll = shownList === needle ? filesEl.scrollTop : 0;
    shownList = needle;
    const matches = changed.filter((path) => path.toLowerCase().includes(needle));
    renderFlat(
      matches.map((path) => ({ path })),
      changed.length === 0 ? "Working tree is clean." : "No matching changed files.",
      { preventScroll: true },
    );
    filesEl.scrollTop = scroll;
  }

  // Draws `matches`, each `{ path, positions }` (fuzzy.js, `rank`), as a flat list, or
  // `emptyText` when there are none. A row with the focus is replaced: the focus moves to the
  // new row of the same path, as `focusOptions` say.
  function renderFlat(matches, emptyText, focusOptions) {
    const focused = filesEl.contains(document.activeElement)
      ? document.activeElement.dataset.path
      : null;
    tree.leave();
    activeMatch = Math.min(activeMatch, Math.max(0, matches.length - 1));

    // One by one into a fragment, not spread into one call: a list can hold more rows than an
    // engine accepts as arguments (about 65,000 in JavaScriptCore).
    const rows = document.createDocumentFragment();
    for (const match of matches) rows.append(flatRow(match));
    rows.children[activeMatch]?.classList.add("active");
    filesEl.replaceChildren(matches.length > 0 ? rows : el("div", "empty", emptyText));
    if (focused) filesEl.querySelector(rowSelector(focused))?.focus(focusOptions);
  }

  // The files as `rank` reads them, made again only when `state.repo.files` is another list.
  let preparedSource = null;
  let prepared = [];
  function preparedFiles() {
    if (preparedSource !== state.repo.files) {
      preparedSource = state.repo.files;
      prepared = preparePaths(preparedSource);
    }

    return prepared;
  }

  function setFolderOpen(path, open) {
    if (open) state.expanded.add(path);
    else state.expanded.delete(path);
    render();
    folders.save();
  }

  // Opens the folders around `path` so its row exists, marks it as the open file, and scrolls
  // it into view. Moves the mark without rebuilding the list when no folder had to open.
  function reveal(path) {
    const closed = ancestors(path).filter((folder) => !state.expanded.has(folder));
    if (closed.length > 0) {
      for (const folder of closed) state.expanded.add(folder);
      // The file's new row has the mark, and Tab's stop unless another row has the focus.
      render();
      folders.save();
      if (tree.has(path)) tree.scrollTo(path);
      else fileRowOf(path)?.scrollIntoView({ block: "nearest" });

      return;
    }

    // Every row that has the mark, not only the file open before: one that could not be
    // read left no open file behind it, and its row would keep the mark.
    for (const marked of filesEl.querySelectorAll(".file.open")) marked.classList.remove("open");

    // The tree draws only the rows in view: scrolled to first, the file's row exists. Tab into
    // the tree lands on the open file, as it does after a rebuild.
    if (tree.has(path)) tree.stopAt(path);
    else fileRowOf(path)?.scrollIntoView({ block: "nearest" });
    fileRowOf(path)?.classList.add("open");
  }

  const fileRowOf = (path) => filesEl.querySelector(`.file${rowSelector(path)}`);

  filesEl.addEventListener("click", (event) => {
    const row = rowOf(event.target);
    if (!row) return;

    const { path } = row.dataset;
    if (isFolderRow(row)) setFolderOpen(path, row.getAttribute("aria-expanded") !== "true");
    else openFile(path);
  });

  // Right-click on a row: a note on the whole file or folder, for an agent, or a diagram of it.
  filesEl.addEventListener("contextmenu", (event) => {
    const row = rowOf(event.target);
    if (!row) return;

    event.preventDefault();
    const { path } = row.dataset;
    const target = rowTarget(row);

    // The context-menu key gives no pointer position: the menu opens at the row.
    const box = row.getBoundingClientRect();
    const x = event.clientX || box.left + 24;
    const y = event.clientY || box.bottom;
    menu.open(x, y, [
      {
        label: "Add Note…",
        detail: `on this ${target}`,
        key: "C",
        matches: (key) => key.key === "c" && !key.metaKey,
        run: () => writeNote(path, target),
      },
      {
        label: "Ask…",
        detail: `about this ${target}`,
        key: "Q",
        matches: (key) => key.key === "q" && !key.metaKey,
        run: () => writeNote(path, target, { intent: "ask" }),
      },
      {
        label: "Analyze Deeper",
        detail: `this ${target}`,
        disabled: isAnalyzing(),
        run: () => analyzeDeeper(path),
      },
    ]);
  });

  // The row Enter opens is lit while the filter has the keys (app.css, `.filter-has-keys`).
  // The page says so itself: a window that is not the front one matches no `:focus`.
  filterEl.addEventListener("focus", () => filesEl.classList.add("filter-has-keys"));
  filterEl.addEventListener("blur", () => filesEl.classList.remove("filter-has-keys"));
  if (document.activeElement === filterEl) filesEl.classList.add("filter-has-keys");

  // The frame the filter's matches are drawn in, while one is waited for.
  let filterFrame = 0;

  filterEl.addEventListener("input", () => {
    activeMatch = 0;
    if (mode === "search") {
      startSearch();
    } else if ((state.repo?.files.length ?? 0) <= MANY_FILES) {
      render();
    } else if (!filterFrame) {
      filterFrame = requestAnimationFrame(() => {
        filterFrame = 0;
        render();
      });
    }
  });

  filterEl.addEventListener("keydown", (event) => {
    // An input method's keys pick its candidate: none of them moves, opens or clears here.
    if (isComposing(event)) return;

    if (event.key === "Escape") {
      // The window's Escape handler would otherwise discard an open draft note.
      event.stopPropagation();
      leaveFilter();

      return;
    }

    if (mode === "search") return;

    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      moveActiveMatch(event.key === "ArrowDown" ? 1 : -1);
    } else if (event.key === "Enter") {
      openActiveMatch();
    }
  });

  // Clears the filter and gives the focus to the code. A search gives way to the whole tree, as
  // before it: a filter left there would hide it unseen, the focus being in the code already.
  function leaveFilter() {
    filterEl.value = "";
    if (mode === "search") {
      typed.files = "";
      setMode("files");
    } else {
      render();
    }

    codeEl.focus();
  }

  // Whether the list is a flat one, with a row for Enter to open.
  const hasMatches = () => mode === "changed" || filterEl.value.trim() !== "";

  // The highlight moves among the rows shown. Ranking every path again on each key took 27 ms
  // in a repository of 50,000 files.
  function moveActiveMatch(step) {
    const rows = hasMatches() ? filesEl.querySelectorAll(".file") : [];
    if (rows.length === 0) return;

    rows[activeMatch]?.classList.remove("active");
    activeMatch = Math.min(rows.length - 1, Math.max(0, activeMatch + step));
    rows[activeMatch].classList.add("active");
    rows[activeMatch].scrollIntoView({ block: "nearest" });
  }

  function openActiveMatch() {
    if (!hasMatches()) return;

    if (filterFrame) {
      cancelAnimationFrame(filterFrame);
      filterFrame = 0;
      render();
    }

    const active = filesEl.querySelector(".file.active") ?? filesEl.querySelector(".file");
    if (!active) return;

    const { path } = active.dataset;
    const { line } = readFilter();
    // Focus moves to the code so the next `c` opens the composer instead of typing a letter. It
    // scrolls nothing: in WebKit that would stop the code on its way to the line.
    Promise.resolve(line ? openFileAtLine(path, line) : openFile(path)).then(
      (shown) => shown !== false && codeEl.focus({ preventScroll: true }),
    );
  }

  return {
    render,
    reveal,
    // Opens the folders down to the folder `path` and the folder itself, and puts the focus on
    // its row: where a folder note's dialog shows the folder.
    showFolder(path) {
      for (const folder of [...ancestors(path), path]) state.expanded.add(folder);
      // Search and Changed show no tree, and a filter shows matching files only: the folder's
      // row is in the whole tree.
      showFilesMode();
      filterEl.value = "";
      render();
      folders.save();
      tree.focus(path);
    },
    // Shows the files whose paths match `query` in the filter, in the files' mode, whichever
    // mode the sidebar was in: in Search the text would be searched for in the files instead.
    findFiles(query) {
      showFilesMode();
      filterEl.value = query;
      filterEl.dispatchEvent(new Event("input"));
      filterEl.focus();
    },
    // The filter with the focus, in the files' mode: among the changed files or in Search, Go
    // to File would look through those, or for its text in the files.
    openFilter() {
      showFilesMode();
      focusFilter();
    },
    openSearch,
    // The file or folder of the row that has the focus, for `c`; null when no row has it.
    focusedRow() {
      const row = filesEl.contains(document.activeElement) ? rowOf(document.activeElement) : null;
      return row ? { path: row.dataset.path, target: rowTarget(row) } : null;
    },
    loadFolders: folders.load,
    flushPendingSave: folders.flush,
  };
}
