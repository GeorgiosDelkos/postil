// What a Markdown text points to: files of the repository, and headings by their anchors.

const FILE_TARGET = /^([^\s:#?*<>|"'`]+?)(?::(\d+)(?:[-:]\d+)?|#L(\d+)(?:-L?\d+)?)?$/;
const SPACED_FILE_TARGET =
  /^([^\t\n\v\f\r:#?*<>|"'`]+?)(?::(\d+)(?:[-:]\d+)?|#L(\d+)(?:-L?\d+)?)?$/;

// A place in a file as agents write it: `src/a.rs`, `src/a.rs:12`, `src/a.rs:12-20`,
// `src/a.rs:12:5` or `src/a.rs#L12-L20`, as `{ path, line }` with `line` null when it names
// none. Null for what is no path: an address with a scheme, a page's `#anchor`, text with
// spaces unless `spaces` allows them, as a Markdown link's address does
// (`[a](<docs/my notes.md>)`).
export function fileTarget(written, { spaces = false } = {}) {
  const match = written.match(spaces ? SPACED_FILE_TARGET : FILE_TARGET);
  if (!match) return null;

  const line = match[2] ?? match[3];

  return { path: match[1], line: line === undefined ? null : Number(line) };
}

// Whether `path` names a Markdown file rendered in the code pane by default.
export function isMarkdownPath(path) {
  return typeof path === "string" && /\.(?:md|markdown)$/i.test(path);
}

// GitHub-compatible heading anchor slug for `text`. When `seen` (a Map) is given, duplicate
// slugs receive `-1`, `-2`, ... suffixes without colliding with earlier headings.
export function headingSlug(text, seen = null) {
  const base = String(text ?? "")
    .trim()
    .toLowerCase()
    .replace(/[^\p{L}\p{N} _-]/gu, "")
    .replace(/ /g, "-");
  if (!base) return "";
  if (!seen) return base;

  let slug = base;
  let suffix = seen.get(base) ?? 0;
  while (seen.has(slug)) {
    suffix += 1;
    slug = `${base}-${suffix}`;
  }

  seen.set(base, suffix);
  seen.set(slug, 0);

  return slug;
}

function normalizeSegments(segments) {
  const out = [];
  for (const seg of segments) {
    if (!seg || seg === ".") continue;
    if (seg === "..") {
      if (out.length === 0) return null;
      out.pop();
    } else {
      out.push(seg);
    }
  }
  return out.length > 0 ? out.join("/") : null;
}

// Resolves `targetPath` relative to `basePath` (both repo-relative, `/`-separated). Returns
// the normalized repo-relative path, or null when traversal escapes the repository root.
export function resolveRelativePath(basePath, targetPath) {
  if (!basePath || !targetPath) return null;
  if (targetPath.startsWith("/")) return normalizeSegments(targetPath.slice(1).split("/"));

  const dir = basePath.includes("/") ? basePath.slice(0, basePath.lastIndexOf("/")).split("/") : [];

  return normalizeSegments([...dir, ...targetPath.split("/")]);
}

// Finds the file of the repository a path an agent wrote names. `files` are the repository's
// paths and `root` its folder. The answer is the path itself, with `./` or the root before it
// taken away; or the one file that ends with it (`dialog-parts.js` for
// `ui/dialog-parts.js`), and null when none or several do.
export function fileIndex(files, root = null) {
  const known = new Set(files);
  const byName = new Map();
  for (const file of files) {
    const name = file.slice(file.lastIndexOf("/") + 1);
    const same = byName.get(name);
    if (same) same.push(file);
    else byName.set(name, [file]);
  }

  return (written) => {
    let path = written.replace(/^\.\//, "");
    if (root && path.startsWith(`${root}/`)) path = path.slice(root.length + 1);
    if (known.has(path)) return path;
    if (path.startsWith("/") || path.startsWith("..")) return null;

    const ending = `/${path}`;
    const found = (byName.get(path.slice(path.lastIndexOf("/") + 1)) ?? []).filter((file) =>
      file.endsWith(ending),
    );

    return found.length === 1 ? found[0] : null;
  };
}
