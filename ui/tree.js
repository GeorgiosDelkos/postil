// The file tree in the sidebar: the repository's paths as folders and files, and the rows to
// draw for the folders that are open. Plain data in, plain data out; file-tree.js draws the rows.

// Names sort the way file managers and IDEs list them: case ignored, and digits by value, so
// "file2" comes before "file10". Names equal under those rules fall back to code-unit order,
// so the order never depends on the input order.
const collator = new Intl.Collator("en", { numeric: true, sensitivity: "base" });

// Fast ASCII natural comparator matching
// `Intl.Collator("en", { numeric: true, sensitivity: "base" })` for typical filenames (ASCII
// letters, digits, and common path punctuation). Falls back to `collator.compare` on any
// non-ASCII code unit.
function compareNatural(a, b) {
  const lenA = a.length;
  const lenB = b.length;
  let ia = 0;
  let ib = 0;
  while (ia < lenA && ib < lenB) {
    let ca = a.charCodeAt(ia);
    let cb = b.charCodeAt(ib);
    if (ca >= 128 || cb >= 128) return collator.compare(a, b);

    const da = ca >= 48 && ca <= 57;
    const db = cb >= 48 && cb <= 57;
    if (da && db) {
      // Compare arbitrarily long digit runs without float overflow: strip leading zeros,
      // compare significant-digit length, then compare significant digits char-by-char.
      let sa = ia;
      while (sa < lenA && a.charCodeAt(sa) === 48) sa += 1;
      let ea = sa;
      while (ea < lenA) {
        const d = a.charCodeAt(ea);
        if (d < 48 || d > 57) break;
        ea += 1;
      }

      let sb = ib;
      while (sb < lenB && b.charCodeAt(sb) === 48) sb += 1;
      let eb = sb;
      while (eb < lenB) {
        const d = b.charCodeAt(eb);
        if (d < 48 || d > 57) break;
        eb += 1;
      }

      const sigA = ea - sa;
      const sigB = eb - sb;
      if (sigA !== sigB) return sigA < sigB ? -1 : 1;

      for (let k = 0; k < sigA; k += 1) {
        const dA = a.charCodeAt(sa + k);
        const dB = b.charCodeAt(sb + k);
        if (dA !== dB) return dA < dB ? -1 : 1;
      }

      ia = ea;
      ib = eb;
      continue;
    }

    if (ca >= 65 && ca <= 90) ca += 32;
    if (cb >= 65 && cb <= 90) cb += 32;
    if (ca !== cb) {
      // Letters and digits sort consistently; delegate rare punctuation pairs to Intl.Collator
      // so collation order matches `en` exactly.
      const aAlnum = (ca >= 97 && ca <= 122) || da;
      const bAlnum = (cb >= 97 && cb <= 122) || db;
      if (aAlnum && bAlnum) return ca < cb ? -1 : 1;

      return collator.compare(a, b);
    }

    ia += 1;
    ib += 1;
  }

  if (ia < lenA) return a.charCodeAt(ia) >= 128 ? collator.compare(a, b) : 1;
  if (ib < lenB) return b.charCodeAt(ib) >= 128 ? collator.compare(a, b) : -1;

  return 0;
}

const byName = (a, b) =>
  compareNatural(a.name, b.name) || (a.name < b.name ? -1 : a.name > b.name ? 1 : 0);

// Builds the tree from repository paths, in any order. A folder is
// { name, path, folders: [folder], files: [{ name, path }] }, children sorted by name; the
// root folder has the path "".
export function buildTree(paths) {
  const root = newFolder("", "");
  // While building, `folders` is a Map by name for lookup; `sortTree` turns it into an array.
  for (const path of paths) {
    let folder = root;
    let start = 0;
    let slash = path.indexOf("/");
    while (slash !== -1) {
      const name = path.slice(start, slash);
      let child = folder.folders.get(name);
      if (!child) {
        child = newFolder(name, path.slice(0, slash));
        folder.folders.set(name, child);
      }

      folder = child;
      start = slash + 1;
      slash = path.indexOf("/", start);
    }

    folder.files.push({ name: start === 0 ? path : path.slice(start), path });
  }
  return sortTree(root);
}

function newFolder(name, path) {
  return { name, path, folders: new Map(), files: [] };
}

function sortTree(folder) {
  return {
    name: folder.name,
    path: folder.path,
    folders: [...folder.folders.values()].map(sortTree).sort(byName),
    files: folder.files.sort(byName),
  };
}

// The rows to draw, top to bottom: each folder's subfolders, then its files, and inside a
// subfolder only when its path is in `expanded`. A row is
// { kind: "folder" | "file", path, name, depth, open }, `open` only meaningful for folders.
// A folder inside a closed folder keeps its own entry in `expanded`, so it reopens as it was.
export function visibleRows(root, expanded) {
  const rows = [];
  const visit = (folder, depth) => {
    for (const child of folder.folders) {
      const open = expanded.has(child.path);
      rows.push({ kind: "folder", path: child.path, name: child.name, depth, open });
      if (open) visit(child, depth + 1);
    }
    for (const file of folder.files) {
      rows.push({ kind: "file", path: file.path, name: file.name, depth, open: false });
    }
  };
  visit(root, 0);

  return rows;
}

// Whether showing file `path` reveals it in the tree (opens its folders and scrolls to it).
// `previous` is the file shown before, or undefined; `keepView` is true when the same file
// is read again after it may have changed (a refresh, on focus or as a run edits). A file
// opened, or another file, is revealed. The same file read again is not: the refresh would
// open again every folder the engineer closed above it, and scroll the list back to it.
export function shouldReveal(previous, path, { keepView }) {
  return !keepView || previous !== path;
}

// What the code pane says in place of file `path` it could not read. `reply` is the answer to
// `api/file`: its status, and as `body` the server's words, which name the file by its place on
// the disk. `root` is the repository's folder; `gitStatus` is git's letter for the file, by which
// its row is still in the lists: "D" for one deleted and not committed, "U" for one in conflict.
export function whyNotShown(path, { status, body }, { root, gitStatus }) {
  if (status === 404) {
    if (gitStatus === "D") return `${path} is deleted, and that is not committed yet.`;
    if (gitStatus === "U") return `${path} is deleted, and its conflict is not resolved yet.`;

    return `${path} is not there any more.`;
  }

  const words = String(body ?? "");
  if (status === 422 && /as text: .*utf-?8/i.test(words)) {
    return `${path} is not text: there is nothing to show.`;
  }

  const said = root ? words.replaceAll(`${root}/`, "") : words;

  return said || `${path} cannot be shown.`;
}

// The folders that contain `path`, outermost first: the ones to open to show it.
export function ancestors(path) {
  const parts = path.split("/").slice(0, -1);
  return parts.map((_, index) => parts.slice(0, index + 1).join("/"));
}

// Note counts below each path: a path's total is the notes on it plus the notes on everything
// below it, at any depth, so a folder note counts in its own folder. `counts` maps the paths of
// files and folders to the notes on each; a file's total is its own count.
export function folderCounts(counts) {
  const totals = new Map();
  for (const [path, count] of counts) {
    for (const folder of [...ancestors(path), path]) {
      totals.set(folder, (totals.get(folder) ?? 0) + count);
    }
  }
  return totals;
}
