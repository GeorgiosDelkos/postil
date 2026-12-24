// The file list in the sidebar: the repository's files as a tree, or, while the filter has
// text, the best fuzzy matches. ui/tree.js and ui/fuzzy.js have the rules.

import { el, isComposing, latestOnly } from "./dom.js";
import { showError } from "./toast.js";
import { icon } from "./ui-icons.js";
import { preparePaths, rank, splitLine } from "./fuzzy.js";
import { fileIcon, folderIcon } from "./icons.js";
import { ancestors, folderCounts, visibleRows } from "./tree.js";

// The most fuzzy matches the file filter lists. Arbitrary: more than fit on a screen, few
// enough that every keystroke rebuilds the list without a visible delay.
const MAX_MATCHES = 100;

// Pixels of indent per level of the tree, and before the first level.
const INDENT = 12;
const INDENT_BASE = 4;

// Fixed row height in pixels (matches `.file, .dir { height: var(--control-lg); }` = 32px in
// app.css) and overscan rows kept above/below the viewport for smooth scrolling.
const ROW_HEIGHT = 32;
const TREE_OVERSCAN = 20;
const TREE_PADDING_BOTTOM = 8;

// How the server begins a refused save of another project's folders (`Error::ProjectChanged`).
const PROJECT_CHANGED = "another project opened";

const rowSelector = (path) => `[data-path="${CSS.escape(path)}"]`;

// What a note on a row's whole path is on: "folder" for a folder's row, "file" otherwise.
const rowTarget = (row) => (row.classList.contains("dir") ? "folder" : "file");

// `state` is the page's state: the list reads `repo.files`, `tree`, `expanded`,
// `noteCountByPath` and `file`, and keeps `expanded`. `openFile(path)` opens a file in the code
// pane and resolves to whether it was shown; `codeEl` takes the focus when the filter is left.
// `menu` is the context menu (context-menu.js), and `writeNote(path, target, { intent })` opens
// the dialog for a note on the whole file or folder (`target` "file" or "folder"), or for a
// question about it (`intent` "ask"). `analyzeDeeper(path)` starts Analyze deeper on it, which
// waits while `isAnalyzing()`.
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
  // The index of the highlighted row while the file filter has text.
  let activeMatch = 0;

  // Sidebar mode: "files" | "changed" | "search".
  let sidebarMode = "files";
  let searchSeq = 0;
  let searchTimer = 0;
  let searchResults = [];
  let searchBusy = false;
  let searchError = null;

  const modeFilesBtn = document.getElementById("mode-files");
  const modeChangedBtn = document.getElementById("mode-changed");
  const modeSearchBtn = document.getElementById("mode-search");

  // Each mode keeps what was typed in it: a file's name is not what to search the files for,
  // nor which of the changed files to show.
  const typed = { files: "", changed: "", search: "" };

  function setMode(next) {
    typed[sidebarMode] = filterEl.value;
    sidebarMode = next;
    filterEl.value = typed[next];
    modeFilesBtn?.classList.toggle("active", sidebarMode === "files");
    modeChangedBtn?.classList.toggle("active", sidebarMode === "changed");
    modeSearchBtn?.classList.toggle("active", sidebarMode === "search");
    if (sidebarMode === "search") {
      filterEl.placeholder = "Search repository (git grep)…";
      triggerRepoSearch();
    } else {
      clearTimeout(searchTimer);
      searchTimer = null;
      searchSeq += 1;
      searchBusy = false;
      filterEl.placeholder =
        sidebarMode === "changed" ? "Filter changed files…" : "Find file (or file:line)";
      renderFiles();
    }
  }

  modeFilesBtn?.addEventListener("click", () => setMode("files"));
  modeChangedBtn?.addEventListener("click", () => setMode("changed"));
  modeSearchBtn?.addEventListener("click", () => {
    setMode("search");
    filterEl.focus();
    filterEl.select();
  });

  function triggerRepoSearch() {
    clearTimeout(searchTimer);

    // Numbered before the empty box returns: a search still in flight must not bring its
    // matches back once the box was cleared.
    const seq = ++searchSeq;
    const q = filterEl.value.trim();
    if (!q) {
      searchResults = [];
      searchBusy = false;
      searchError = null;
      renderFiles();

      return;
    }

    searchBusy = true;
    searchError = null;
    renderFiles();
    searchTimer = setTimeout(async () => {
      try {
        const res = await fetch(`api/search?q=${encodeURIComponent(q)}`);
        if (seq !== searchSeq) return;
        if (!res.ok) throw new Error(await res.text());

        const data = await res.json();
        if (seq !== searchSeq) return;

        searchResults = data.matches ?? [];
        searchError = null;
      } catch (error) {
        if (seq !== searchSeq) return;
        searchResults = [];
        searchError = String(error?.message ?? error);
      } finally {
        if (seq === searchSeq) {
          searchBusy = false;
          renderFiles();
        }
      }
    }, 180);
  }

  // Parses `path:line` syntax from the file filter input.
  function parseFilterNeedle(raw) {
    const { text, line } = splitLine(raw);
    return { needle: text.toLowerCase(), line };
  }

  // Virtualized tree state: flat list of visible rows, folder note totals, path -> index lookup,
  // rendered `[first, last)` window, and the path currently holding `tabIndex = 0`.
  let treeData = [];
  let treeTotals = new Map();
  let treeIndexByPath = new Map();
  let treeWindow = { first: 0, last: 0 };
  let tabStopPath = null;

  // The flat list drawn last in Search or Changed mode, `{ mode, key }`: what it was drawn
  // from, to tell a redraw of the same list from another.
  let shownList = null;

  function renderFiles() {
    const statusMap = state.repo?.fileStatus ?? {};
    const changedCount = Object.keys(statusMap).length;
    if (modeChangedBtn) {
      const label = changedCount > 0 ? `Changed (${changedCount})` : "Changed";
      modeChangedBtn.setAttribute("aria-label", label);
      modeChangedBtn.title =
        changedCount > 0
          ? `${changedCount} changed file${changedCount > 1 ? "s" : ""}`
          : "Changed files";
      document.getElementById("changed-dot").hidden = changedCount === 0;
    }

    if (sidebarMode === "search") {
      // Drawn again with the same results (a change of the git status or of the notes), the
      // list keeps its scroll and the hit that has the focus.
      const search = [filterEl.value.trim(), searchBusy, searchError, searchResults];
      if (shownList?.mode === "search" && search.every((part, i) => part === shownList.key[i])) {
        return;
      }

      shownList = { mode: "search", key: search };
      leaveTree();
      filesEl.scrollTop = 0;
      renderSearchResults();

      return;
    }

    const { needle } = parseFilterNeedle(filterEl.value);

    // A row with keyboard focus is replaced; focus moves to the new row for the same path.
    const focused = filesEl.contains(document.activeElement)
      ? document.activeElement.dataset.path
      : null;

    if (sidebarMode === "changed") {
      // The same list drawn again (the status changed) keeps its scroll, and the focus on the
      // same file's row; another filter starts at the top.
      const same = shownList?.mode === "changed" && shownList.key === needle;
      const scroll = same ? filesEl.scrollTop : 0;
      shownList = { mode: "changed", key: needle };
      leaveTree();
      const changedPaths = Object.keys(statusMap).sort();
      const filtered = needle
        ? changedPaths.filter((p) => p.toLowerCase().includes(needle))
        : changedPaths;
      if (filtered.length === 0) {
        filesEl.replaceChildren(
          el(
            "div",
            "empty",
            changedCount === 0 ? "Working tree is clean." : "No matching changed files.",
          ),
        );
      } else {
        activeMatch = Math.min(activeMatch, Math.max(0, filtered.length - 1));
        replaceRows(
          filesEl,
          filtered.map((path, index) => flatRow(path, path, index)),
        );
      }

      filesEl.scrollTop = scroll;
      if (focused) filesEl.querySelector(rowSelector(focused))?.focus({ preventScroll: true });

      return;
    }

    shownList = null;

    if (needle) {
      leaveTree();
      const rows = filteredFileRows(needle);
      if (rows.length === 0) filesEl.replaceChildren(el("div", "empty", "No file by that name."));
      else replaceRows(filesEl, rows);

      if (focused) filesEl.querySelector(rowSelector(focused))?.focus();
    } else {
      filesEl.setAttribute("role", "tree");
      treeTotals = folderCounts(state.noteCountByPath);
      treeData = visibleRows(state.tree, state.expanded);
      treeIndexByPath = new Map(treeData.map((row, index) => [row.path, index]));
      if (focused && treeIndexByPath.has(focused)) tabStopPath = focused;
      else if (state.file?.path && treeIndexByPath.has(state.file.path)) {
        tabStopPath = state.file.path;
      } else if (!tabStopPath || !treeIndexByPath.has(tabStopPath)) {
        tabStopPath = treeData[0]?.path ?? null;
      }

      renderTreeWindow({ force: true, focused });
    }
  }

  // The list shows something other than the tree (the filter's matches, the changed files, a
  // search's hits): nothing of the tree's window is left to scroll or to take the arrow keys.
  function leaveTree() {
    filesEl.removeAttribute("role");
    filesEl.style.paddingTop = "";
    filesEl.style.paddingBottom = "";
    treeData = [];
    treeIndexByPath = new Map();
    treeWindow = { first: 0, last: 0 };
  }

  function renderTreeWindow({ force = false, focused = null } = {}) {
    if (filesEl.getAttribute("role") !== "tree") return;

    const count = treeData.length;
    if (count === 0) {
      treeWindow = { first: 0, last: 0 };
      tabStopRow = null;
      filesEl.style.paddingTop = "";
      filesEl.style.paddingBottom = "";
      filesEl.replaceChildren();

      return;
    }

    const viewHeight = filesEl.clientHeight || 600;
    const maxScroll = Math.max(0, count * ROW_HEIGHT + TREE_PADDING_BOTTOM - viewHeight);
    const rawScrollTop = filesEl.scrollTop;
    const scrollTop = Math.min(rawScrollTop, maxScroll);
    const visibleFirst = Math.max(0, Math.floor(scrollTop / ROW_HEIGHT));
    const visibleLast = Math.min(count, Math.ceil((scrollTop + viewHeight) / ROW_HEIGHT) + 1);
    const { first, last } = treeWindow;
    const covered = visibleFirst >= first && visibleLast <= last;
    const nearEdge =
      (visibleFirst - first < TREE_OVERSCAN / 2 && first > 0) ||
      (last - visibleLast < TREE_OVERSCAN / 2 && last < count);
    if (!force && covered && !nearEdge) return;

    const newFirst = Math.max(0, visibleFirst - TREE_OVERSCAN);
    const newLast = Math.min(count, visibleLast + TREE_OVERSCAN);
    treeWindow = { first: newFirst, last: newLast };

    let activePath =
      focused ??
      (filesEl.contains(document.activeElement) ? document.activeElement.dataset.path : null);

    // A row not drawn can hold neither Tab's stop nor the focus: both move to the first row
    // in view, or Tab would pass the tree by and the arrow keys would stop with the focus lost.
    const drawn = (path) => {
      const index = treeIndexByPath.get(path);
      return index !== undefined && index >= newFirst && index < newLast;
    };
    if (!drawn(tabStopPath)) tabStopPath = treeData[visibleFirst]?.path ?? null;
    if (activePath && !drawn(activePath)) activePath = tabStopPath;
    let nextTabStopRow = null;
    const fragment = document.createDocumentFragment();
    for (let index = newFirst; index < newLast; index += 1) {
      const button = buildTreeRow(treeData[index], treeTotals);
      if (treeData[index].path === tabStopPath) nextTabStopRow = button;
      fragment.append(button);
    }

    tabStopRow = nextTabStopRow;
    filesEl.replaceChildren(fragment);
    filesEl.style.paddingTop = `${newFirst * ROW_HEIGHT}px`;
    filesEl.style.paddingBottom = `${(count - newLast) * ROW_HEIGHT + TREE_PADDING_BOTTOM}px`;
    if (rawScrollTop > maxScroll) filesEl.scrollTop = maxScroll;
    if (activePath) {
      filesEl.querySelector(rowSelector(activePath))?.focus({ preventScroll: true });
    }
  }

  function scrollToIndex(index) {
    const top = index * ROW_HEIGHT;
    const bottom = top + ROW_HEIGHT;
    const viewHeight = filesEl.clientHeight || 600;
    if (top < filesEl.scrollTop) filesEl.scrollTop = top;
    else if (bottom > filesEl.scrollTop + viewHeight) {
      filesEl.scrollTop = bottom - viewHeight;
    }

    renderTreeWindow();
  }

  function focusTreePath(path) {
    const index = treeIndexByPath.get(path);
    if (index === undefined) return;

    tabStopPath = path;
    scrollToIndex(index);
    const row = filesEl.querySelector(rowSelector(path));
    if (row) {
      setTabStop(row);
      row.focus({ preventScroll: true });
    }
  }

  // Replaces the children one by one instead of spreading them into one call: a folder can
  // hold more children than an engine accepts as arguments (about 65,000 in JavaScriptCore).
  function replaceRows(container, rows) {
    const fragment = document.createDocumentFragment();
    for (const row of rows) fragment.append(row);
    container.replaceChildren(fragment);
  }

  // Cached pre-lowercased file paths for fuzzy filtering, refreshed when `state.repo.files`
  // changes.
  let preparedSource = null;
  let preparedFiles = [];

  // With a filter: a flat list of the best fuzzy matches, with the matched characters marked.
  // The row at `activeMatch` is the one Enter opens.
  function filteredFileRows(needle) {
    if (preparedSource !== state.repo.files) {
      preparedSource = state.repo.files;
      preparedFiles = preparePaths(preparedSource);
    }

    const matches = rank(needle, preparedFiles, MAX_MATCHES);
    activeMatch = Math.min(activeMatch, Math.max(0, matches.length - 1));

    return matches.map(({ path, positions }, index) =>
      flatRow(path, markedPath(path, positions), index),
    );
  }

  // A row of a flat list (the filter's matches, the changed files): the file's whole path as
  // `label`, with its icon, highlighted when it is the one Enter opens.
  function flatRow(path, label, index) {
    const row = fileRow(path, label);
    row.prepend(icon(fileIcon(path.split("/").at(-1))));
    row.classList.toggle("active", index === activeMatch);

    return row;
  }

  // `path` as a label with contiguous runs of matched characters wrapped in <mark>.
  function markedPath(path, positions) {
    const label = el("span", "name");
    let cursor = 0;
    let i = 0;
    while (i < positions.length) {
      const start = positions[i];
      if (start > cursor) label.append(path.slice(cursor, start));
      let end = start + 1;
      while (i + 1 < positions.length && positions[i + 1] === end) {
        i += 1;
        end += 1;
      }

      label.append(el("mark", "", path.slice(start, end)));
      cursor = end;
      i += 1;
    }

    if (cursor < path.length) label.append(path.slice(cursor));

    return label;
  }

  // Without a filter: a single tree row element. A closed folder carries the count of notes
  // inside it, so collapsing it does not hide that they exist; an open folder, the count of
  // notes on the folder itself.
  function buildTreeRow(row, totals) {
    const button = row.kind === "folder" ? folderRow(row, totals) : fileRow(row.path, row.name);
    // Files get an empty chevron slot, so names line up with their folder's siblings.
    if (row.kind === "file") button.prepend(el("span", "chevron"), icon(fileIcon(row.name)));
    button.style.paddingLeft = `${INDENT_BASE + INDENT * row.depth}px`;
    button.tabIndex = row.path === tabStopPath ? 0 : -1;
    button.setAttribute("role", "treeitem");
    button.setAttribute("aria-level", String(row.depth + 1));

    return button;
  }

  function folderRow(row, totals) {
    const button = el("button", "dir");
    button.type = "button";
    button.dataset.path = row.path;
    button.title = row.path;
    button.setAttribute("aria-expanded", String(row.open));
    button.append(
      el("span", "chevron"),
      icon(folderIcon(row.name, row.open)),
      el("span", "name", row.name),
    );

    // Open, its files show their own counts, so it shows only the notes on the folder itself.
    const count = row.open ? state.noteCountByPath.get(row.path) : totals.get(row.path);
    if (count) button.append(el("span", "count", String(count)));

    return button;
  }

  function renderSearchResults() {
    const q = filterEl.value.trim();
    if (!q) {
      filesEl.replaceChildren(el("div", "empty", "Type to search the repository (git grep)."));

      return;
    }

    if (searchBusy) {
      filesEl.replaceChildren(el("div", "empty", "Searching…"));

      return;
    }

    if (searchError) {
      filesEl.replaceChildren(el("div", "empty", searchError));

      return;
    }

    if (searchResults.length === 0) {
      filesEl.replaceChildren(el("div", "empty", "No matches."));

      return;
    }

    const grouped = new Map();
    for (const m of searchResults) {
      if (!grouped.has(m.path)) grouped.set(m.path, []);
      grouped.get(m.path).push(m);
    }

    const frag = document.createDocumentFragment();
    for (const [path, hits] of grouped) {
      const group = el("div", "search-group");
      group.append(el("div", "search-group-path", `${path} (${hits.length})`));
      for (const hit of hits) {
        const btn = el("button", "search-hit");
        btn.type = "button";
        btn.append(
          el("span", "search-hit-line", String(hit.line)),
          el("span", "search-hit-text", hit.text.trim()),
        );
        btn.addEventListener("click", () => {
          if (openFileAtLine) void openFileAtLine(hit.path, hit.line);
          else void openFile(hit.path);
        });
        group.append(btn);
      }

      frag.append(group);
    }

    filesEl.replaceChildren(frag);
  }

  // `label` is the text to show, or an element (the filter marks matched characters).
  function fileRow(path, label) {
    const row = el("button", "file");
    row.type = "button";
    row.dataset.path = path;
    // A name too long for the rail ends in an ellipsis: the hover text has it whole.
    row.title = path;
    row.append(typeof label === "string" ? el("span", "name", label) : label);
    // The file the pane is for: the open one, or the one it says it could not read.
    if ((state.file?.path ?? state.wanted) === path) row.classList.add("open");

    const gitStatus = state.repo?.fileStatus?.[path];
    if (gitStatus) {
      row.append(
        el(
          "span",
          `git-badge git-badge-${gitStatus === "?" ? "u" : gitStatus.toLowerCase()}`,
          gitStatus,
        ),
      );
    }

    const count = state.noteCountByPath.get(path);
    if (count) row.append(el("span", "count", String(count)));

    return row;
  }

  // One row of the tree is in the Tab order; the arrow keys move between rows (the ARIA tree
  // pattern). Without this, Tab would stop on every visible file.
  let tabStopRow = null;
  function setTabStop(row) {
    if (tabStopRow && tabStopRow !== row && tabStopRow.isConnected) tabStopRow.tabIndex = -1;
    tabStopRow = row ?? null;
    if (tabStopRow) {
      tabStopRow.tabIndex = 0;
      tabStopPath = tabStopRow.dataset.path;
    }
  }

  function setFolderOpen(path, open) {
    if (open) state.expanded.add(path);
    else state.expanded.delete(path);
    renderFiles();
    saveFolders();
  }

  // The folders open when the project was last shown (src/folders.rs), read once as it opens.
  // One that cannot be read leaves the tree closed, as before folders were kept.
  async function loadFolders() {
    const response = await fetch("api/folders");
    if (response.ok) state.expanded = new Set((await response.json()).open);
  }

  // Saves the open folders a moment after the last change: a key held on a folder, or opening
  // a file deep in the tree, changes several at once.
  // Saves go one at a time, the latest last, so a slow save is never written after a newer one.
  // Each names its project: one the server reads once another is open is refused (409, with
  // `PROJECT_CHANGED`'s words), and is dropped without a word, as the folders it would keep
  // are of a project no longer shown. Any other refusal says why.
  let foldersTimer = null;
  const putFolders = latestOnly(async (body) => {
    try {
      const response = await fetch("api/folders", { method: "PUT", body });
      if (response.ok) return;

      const why = await response.text();
      if (response.status !== 409 || !why.startsWith(PROJECT_CHANGED)) showError(why);
    } catch (error) {
      showError(error);
    }
  });

  // Settles once every save asked for so far is written.
  let foldersSaved = Promise.resolve();
  function sendFolders() {
    foldersTimer = null;
    const open = [...state.expanded].sort();
    foldersSaved = putFolders(JSON.stringify({ root: state.repo.root, open }));
  }
  // A change made while another project opens could land in that project: it waits for the
  // open to end (`state.whenSettled`). A refused open lets it go; one that opens reloads the
  // page, which drops what waited.
  function sendWhenSettled() {
    foldersTimer = null;
    if (!state.switching) {
      sendFolders();
    } else if (!state.whenSettled.includes(sendFolders)) {
      state.whenSettled.push(sendFolders);
    }
  }
  function saveFolders() {
    clearTimeout(foldersTimer);
    foldersTimer = setTimeout(sendWhenSettled, 300);
  }

  // Opens the folders around `path` so its row exists, marks it as the open file, and scrolls
  // it into view. Moves the mark without rebuilding the list when no folder had to open.
  function revealFile(path) {
    const closed = ancestors(path).filter((folder) => !state.expanded.has(folder));
    for (const folder of closed) state.expanded.add(folder);

    const rebuilt = closed.length > 0;
    if (rebuilt) {
      renderFiles();
      saveFolders();
    } else {
      // Every row that has the mark, not only the file open before: one that could not be
      // read left no open file behind it, and its row would keep the mark.
      for (const marked of filesEl.querySelectorAll(".file.open")) marked.classList.remove("open");
    }

    // The tree draws only the rows in view: scrolled to first, the file's row exists.
    const inTree = filesEl.getAttribute("role") === "tree" && treeIndexByPath.has(path);
    if (inTree) {
      if (!rebuilt) tabStopPath = path;
      scrollToIndex(treeIndexByPath.get(path));
    }

    const row = filesEl.querySelector(`.file${rowSelector(path)}`);
    if (!inTree) row?.scrollIntoView({ block: "nearest" });
    // A rebuild drew the row as the open file, and chose Tab's stop.
    if (rebuilt || !row) return;

    row.classList.add("open");
    // Tab into the tree lands on the open file, as it does after a rebuild.
    if (inTree) setTabStop(row);
  }

  let treeScrollRaf = 0;
  filesEl.addEventListener(
    "scroll",
    () => {
      if (filesEl.getAttribute("role") !== "tree" || treeScrollRaf) return;
      treeScrollRaf = requestAnimationFrame(() => {
        treeScrollRaf = 0;
        renderTreeWindow();
      });
    },
    { passive: true },
  );
  new ResizeObserver(() => {
    if (filesEl.getAttribute("role") === "tree") renderTreeWindow();
  }).observe(filesEl);

  filesEl.addEventListener("click", (event) => {
    const row = event.target.closest(".file, .dir");
    if (!row) return;
    if (row.classList.contains("dir")) {
      setFolderOpen(row.dataset.path, row.getAttribute("aria-expanded") !== "true");
    } else {
      openFile(row.dataset.path);
    }
  });

  // Right-click on a row: a note on the whole file or folder, for an agent, or a diagram of it.
  filesEl.addEventListener("contextmenu", (event) => {
    const row = event.target.closest(".file, .dir");
    if (!row) return;

    event.preventDefault();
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
        run: () => writeNote(row.dataset.path, target),
      },
      {
        label: "Ask…",
        detail: `about this ${target}`,
        key: "Q",
        matches: (key) => key.key === "q" && !key.metaKey,
        run: () => writeNote(row.dataset.path, target, { intent: "ask" }),
      },
      {
        label: "Analyze Deeper",
        detail: `this ${target}`,
        disabled: isAnalyzing(),
        run: () => analyzeDeeper(row.dataset.path),
      },
    ]);
  });

  filesEl.addEventListener("focusin", (event) => {
    const row = event.target.closest(".file, .dir");
    if (row && filesEl.getAttribute("role") === "tree") setTabStop(row);
  });

  // The keys of a file tree in an IDE: up and down move between visible rows; right opens a
  // folder, or moves into an open one; left closes an open folder, or moves to the parent.
  // Enter and Space are the buttons' own: open the file, or toggle the folder.
  filesEl.addEventListener("keydown", (event) => {
    const key = event.key;
    if (
      key !== "ArrowDown" &&
      key !== "ArrowUp" &&
      key !== "Home" &&
      key !== "End" &&
      key !== "ArrowRight" &&
      key !== "ArrowLeft"
    ) {
      return;
    }

    const row = event.target.closest(".file, .dir");
    if (!row || filesEl.getAttribute("role") !== "tree") return;

    const path = row.dataset.path;
    const index = treeIndexByPath.get(path);
    const folder = row.classList.contains("dir");
    const open = row.getAttribute("aria-expanded") === "true";

    if (key === "ArrowDown" && index !== undefined && index + 1 < treeData.length) {
      focusTreePath(treeData[index + 1].path);
    } else if (key === "ArrowUp" && index !== undefined && index > 0) {
      focusTreePath(treeData[index - 1].path);
    } else if (key === "Home" && treeData.length > 0) {
      focusTreePath(treeData[0].path);
    } else if (key === "End" && treeData.length > 0) {
      focusTreePath(treeData[treeData.length - 1].path);
    } else if (key === "ArrowRight" && folder && !open) setFolderOpen(path, true);
    else if (key === "ArrowRight" && folder && index !== undefined && index + 1 < treeData.length) {
      focusTreePath(treeData[index + 1].path);
    } else if (key === "ArrowLeft" && folder && open) setFolderOpen(path, false);
    else if (key === "ArrowLeft") {
      const parent = ancestors(path).at(-1);
      if (parent !== undefined) focusTreePath(parent);
    }

    event.preventDefault();
  });

  let filterFrame = 0;

  // The row Enter opens is lit while the filter has the keys (app.css, `.filter-has-keys`).
  // The page says so itself: a window that is not the front one matches no `:focus`.
  filterEl.addEventListener("focus", () => filesEl.classList.add("filter-has-keys"));
  filterEl.addEventListener("blur", () => filesEl.classList.remove("filter-has-keys"));
  if (document.activeElement === filterEl) filesEl.classList.add("filter-has-keys");

  filterEl.addEventListener("input", () => {
    activeMatch = 0;
    if (sidebarMode === "search") {
      triggerRepoSearch();

      return;
    }

    if ((state.repo?.files.length ?? 0) > 5000) {
      if (filterFrame) return;
      filterFrame = requestAnimationFrame(() => {
        filterFrame = 0;
        renderFiles();
      });

      return;
    }

    renderFiles();
  });
  filterEl.addEventListener("keydown", (event) => {
    // An input method's keys pick its candidate: none of them moves, opens or clears here.
    if (isComposing(event)) return;
    if (sidebarMode === "search") {
      if (event.key === "Escape") {
        event.stopPropagation();
        filterEl.value = "";

        // The whole tree, as before the search: a filter left there would hide it unseen,
        // the focus being in the code already.
        typed.files = "";
        setMode("files");
        codeEl.focus();
      }
      return;
    }
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();

      // The highlight moves among the rows shown. Ranking every path again on each key took
      // 27 ms in a repository of 50,000 files.
      const rows =
        filterEl.value.trim() || sidebarMode === "changed" ? filesEl.querySelectorAll(".file") : [];
      if (rows.length === 0) return;

      rows[activeMatch]?.classList.remove("active");
      const step = event.key === "ArrowDown" ? 1 : -1;
      activeMatch = Math.min(rows.length - 1, Math.max(0, activeMatch + step));
      rows[activeMatch].classList.add("active");
      rows[activeMatch].scrollIntoView({ block: "nearest" });
    } else if (event.key === "Enter") {
      // With no filter text there is no match.
      if (!filterEl.value.trim() && sidebarMode !== "changed") return;

      if (filterFrame) {
        cancelAnimationFrame(filterFrame);
        filterFrame = 0;
        renderFiles();
      }

      const active = filesEl.querySelector(".file.active") ?? filesEl.querySelector(".file");
      const { line } = parseFilterNeedle(filterEl.value);
      // Focus moves to the code so the next `c` opens the composer instead of typing a letter.
      if (active) {
        const go =
          line && openFileAtLine
            ? openFileAtLine(active.dataset.path, line)
            : openFile(active.dataset.path);
        Promise.resolve(go).then((shown) => shown !== false && codeEl.focus());
      }
    } else if (event.key === "Escape") {
      // The window's Escape handler would otherwise discard an open draft note.
      event.stopPropagation();
      filterEl.value = "";
      renderFiles();
      codeEl.focus();
    }
  });

  // Opens the folders down to the folder `path` and the folder itself, and puts the focus on
  // its row: where a folder note's dialog shows the folder.
  function showFolder(path) {
    for (const folder of [...ancestors(path), path]) state.expanded.add(folder);
    // Search and Changed show no tree: the folder's row is in the files'.
    if (sidebarMode !== "files") setMode("files");
    // A filter shows matching files only, never a folder's row.
    filterEl.value = "";
    renderFiles();
    saveFolders();
    focusTreePath(path);
  }

  return {
    render: renderFiles,
    reveal: revealFile,
    showFolder,
    // Shows the files whose paths match `query` in the filter, in the files' mode, whichever
    // mode the sidebar was in: in Search the text would be searched for in the files instead.
    findFiles(query) {
      if (sidebarMode !== "files") setMode("files");
      filterEl.value = query;
      filterEl.dispatchEvent(new Event("input"));
      filterEl.focus();
    },
    // The filter with the focus, in the files' mode: among the changed files or in Search, Go
    // to File would look through those, or for its text in the files.
    openFilter() {
      if (sidebarMode !== "files") setMode("files");
      filterEl.focus();
      filterEl.select();
    },
    openSearch() {
      setMode("search");
      filterEl.focus();
      filterEl.select();
    },
    // The file or folder of the row that has the focus, for `c`; null when no row has it.
    focusedRow: () => {
      const row = filesEl.contains(document.activeElement)
        ? document.activeElement.closest(".file, .dir")
        : null;
      return row ? { path: row.dataset.path, target: rowTarget(row) } : null;
    },
    loadFolders,
    // Sends a save still waiting now, and settles once every save is written: called before
    // another project opens, so the folders land in this project rather than the next, and are
    // kept when the open is refused. Four workers answer the page, so the open must wait.
    flushPendingSave: () => {
      if (foldersTimer !== null) {
        clearTimeout(foldersTimer);
        sendFolders();
      }
      return foldersSaved;
    },
  };
}
