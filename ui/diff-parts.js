// Shared diff-line text rendering and progressive tree-sitter syntax highlighting used by both
// `ui/changes-view.js` and `ui/pr-review-diff.js`.

import { appendSeen, appendTokens, el } from "./dom.js";

// Maps file path extensions to tree-sitter highlight language names for syntax-colored diff lines.
const DIFF_LANG_BY_EXT = {
  rs: "rust",
  js: "javascript",
  mjs: "javascript",
  cjs: "javascript",
  jsx: "javascript",
  ts: "typescript",
  tsx: "tsx",
  py: "python",
  go: "go",
  json: "json",
  css: "css",
  html: "html",
  htm: "html",
  sh: "bash",
  bash: "bash",
  zsh: "bash",
  toml: "toml",
  yaml: "yaml",
  yml: "yaml",
  md: "markdown",
  c: "c",
  h: "c",
  cpp: "cpp",
  cc: "cpp",
  hpp: "cpp",
  java: "java",
  rb: "ruby",
  sql: "sql",
};

// Lock files that are TOML, as src/highlight.rs has them.
const TOML_LOCK_FILES = new Set(["Cargo.lock", "poetry.lock", "uv.lock"]);

export function languageForPath(path) {
  if (TOML_LOCK_FILES.has(path.slice(path.lastIndexOf("/") + 1))) return "toml";

  const dot = path.lastIndexOf(".");
  if (dot <= 0) return null;

  return DIFF_LANG_BY_EXT[path.slice(dot + 1).toLowerCase()] ?? null;
}

export function renderTokensWithRange(span, tokens, range) {
  span.replaceChildren();
  if (!range || range.start >= range.end) {
    appendTokens(span, tokens);

    return;
  }

  const total = tokens.reduce((sum, [, slice]) => sum + slice.length, 0);
  let pos = 0;
  for (const [cls, slice] of tokens) {
    let local = 0;
    while (local < slice.length) {
      const abs = pos + local;
      const inHit = abs >= range.start && abs < range.end;
      const endAbs = inHit
        ? Math.min(pos + slice.length, range.end)
        : abs < range.start
          ? Math.min(pos + slice.length, range.start)
          : pos + slice.length;
      const part = slice.slice(local, endAbs - pos);
      const goesOn = endAbs < total;
      if (inHit) {
        const mark = appendSeen(el("mark", "changes-intraline"), part, goesOn);
        if (cls) mark.classList.add(cls);
        span.append(mark);
      } else if (cls) {
        span.append(appendSeen(el("span", cls), part, goesOn));
      } else {
        appendSeen(span, part, goesOn);
      }

      local = endAbs - pos;
    }
    pos += slice.length;
  }
}

export function renderDiffText(text, range = null, lang = null) {
  const span = el("span", "changes-text");
  span.dataset.rawText = text;
  if (lang) {
    span.dataset.lang = lang;
    if (range && range.start < range.end) {
      span.dataset.intraStart = String(range.start);
      span.dataset.intraEnd = String(range.end);
    }
  }

  if (!range || range.start >= range.end) {
    appendSeen(span, text);

    return span;
  }

  const isLast = range.end >= text.length;
  const changed = el("mark", "changes-intraline");
  if (range.start > 0) appendSeen(span, text.slice(0, range.start), true);
  span.append(appendSeen(changed, text.slice(range.start, range.end), !isLast));
  if (!isLast) appendSeen(span, text.slice(range.end));

  return span;
}

// Progressively syntax-colors visible `.changes-text[data-lang]` spans inside `container` using
// `POST api/highlight/batch`, preserving intraline `<mark class="changes-intraline">` highlights.
// Skips spans already marked `data-highlighted="1"` and resolves to true when highlighting ran.
export function highlightDiffContainer(container, { isStale, onDone } = {}) {
  const spans = [
    ...container.querySelectorAll('.changes-text[data-lang]:not([data-highlighted="1"])'),
  ];
  if (spans.length === 0) return Promise.resolve(false);

  const byLang = new Map();
  for (const span of spans) {
    const lang = span.dataset.lang;
    if (!byLang.has(lang)) byLang.set(lang, []);
    byLang.get(lang).push(span);
  }

  const groups = [...byLang.entries()];
  const blocks = groups.map(([language, groupSpans]) => ({
    language,
    text: groupSpans.map((s) => s.dataset.rawText ?? "").join("\n"),
  }));
  if (blocks.length === 0 || blocks.length > 64) return Promise.resolve(false);

  return fetch("api/highlight/batch", {
    method: "POST",
    body: JSON.stringify({ blocks }),
  })
    .then(async (response) => (response.ok ? response.json() : null))
    .then((payload) => {
      if (!payload?.results || isStale?.()) return false;

      groups.forEach(([, groupSpans], groupIdx) => {
        const lines = payload.results[groupIdx]?.lines;
        if (!lines) return;
        groupSpans.forEach((span, idx) => {
          if (!span.isConnected) return;

          if (!lines[idx]) {
            // `Lines::finish` omits a trailing blank line after `\n`; mark empty spans done so
            // cached diff views do not re-request highlighting for blank lines on later redraws.
            if ((span.dataset.rawText ?? "") === "") span.dataset.highlighted = "1";

            return;
          }

          const start = span.dataset.intraStart ? Number(span.dataset.intraStart) : null;
          const end = span.dataset.intraEnd ? Number(span.dataset.intraEnd) : null;
          const range = start !== null && end !== null ? { start, end } : null;
          renderTokensWithRange(span, lines[idx], range);
          span.dataset.highlighted = "1";
        });
      });
      onDone?.();

      return true;
    })
    .catch(() => false);
}
