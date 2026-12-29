// The rows of the file list (file-list.js): a file or a folder of the tree, and a file in a flat
// list, which the filter's matches and the changed files are.

import { el, plainButton } from "./dom.js";
import { fileIcon, folderIcon } from "./icons.js";
import { icon } from "./ui-icons.js";

// Pixels of indent per level of the tree, and before the first level.
const INDENT = 12;
const INDENT_BASE = 4;

const ROW = ".file, .dir";

export const rowSelector = (path) => `[data-path="${CSS.escape(path)}"]`;

// The row `node` is in, or null.
export const rowOf = (node) => node.closest(ROW);

export const isFolderRow = (row) => row.classList.contains("dir");

// What a note on a row's whole path is on.
export const rowTarget = (row) => (isFolderRow(row) ? "folder" : "file");

// The badge's class where it is not the git status's own letter: `?` untracked, `U` unmerged.
const BADGES = { "?": "u", U: "conflict" };

// `state` is the page's state: the rows read `noteCountByPath`, `repo.fileStatus`, and `file`
// and `wanted`.
export function fileRows(state) {
  // `label` is the element that says which file it is.
  function fileRow(path, label) {
    const row = plainButton("file");
    row.dataset.path = path;
    // A name too long for the rail ends in an ellipsis: the hover text has it whole.
    row.title = path;
    row.append(label);
    // The file the pane is for: the open one, or the one it says it could not read.
    if ((state.file?.path ?? state.wanted) === path) row.classList.add("open");

    const gitStatus = state.repo?.fileStatus?.[path];
    if (gitStatus) {
      const kind = BADGES[gitStatus] ?? gitStatus.toLowerCase();
      const badge = el("span", `git-badge git-badge-${kind}`, gitStatus);
      if (gitStatus === "U") badge.title = "In conflict: not merged yet";
      row.append(badge);
    }

    appendCount(row, state.noteCountByPath.get(path));

    return row;
  }

  // A closed folder carries the count of notes inside it (`totals`, by path), so collapsing it
  // does not hide that they exist. Open, its files show their own counts, so it shows only the
  // notes on the folder itself.
  function folderRow({ path, name, open }, totals) {
    const row = plainButton("dir");
    row.dataset.path = path;
    row.title = path;
    row.setAttribute("aria-expanded", String(open));
    row.append(el("span", "chevron"), icon(folderIcon(name, open)), el("span", "name", name));
    appendCount(row, open ? state.noteCountByPath.get(path) : totals.get(path));

    return row;
  }

  function appendCount(row, count) {
    if (count) row.append(el("span", "count", String(count)));
  }

  // A row of the tree, for `item` of `visibleRows` (tree.js).
  function treeRow(item, totals) {
    const isFolder = item.kind === "folder";
    const row = isFolder
      ? folderRow(item, totals)
      : fileRow(item.path, el("span", "name", item.name));
    // Files get an empty chevron slot, so names line up with their folder's siblings.
    if (!isFolder) row.prepend(el("span", "chevron"), icon(fileIcon(item.name)));
    row.style.paddingLeft = `${INDENT_BASE + INDENT * item.depth}px`;
    // For the guide lines of the levels above it (`[role="tree"] > .file` in app.css).
    row.style.setProperty("--depth", String(item.depth));
    row.setAttribute("role", "treeitem");
    row.setAttribute("aria-level", String(item.depth + 1));

    return row;
  }

  // A row of a flat list: the file's whole path, with the characters at `positions` marked, and
  // its icon.
  function flatRow({ path, positions = [] }) {
    const row = fileRow(path, markedPath(path, positions));
    row.prepend(icon(fileIcon(path.split("/").at(-1))));

    return row;
  }

  return { treeRow, flatRow };
}

// `path` as a label, with each run of the characters at `positions` in one <mark>.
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
