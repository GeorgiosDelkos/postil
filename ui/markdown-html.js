// The blocks of the safe HTML subset a Markdown text may hold, `<details>` among them. `read`
// reads the lines inside one into blocks (markdown.js, `blocksOf`).

import { DETAILS_CLOSE, HTML_HEADING_OPEN, detailsOpening, fenceOpen } from "./markdown-lines.js";
import { inline } from "./markdown-inline.js";
import { decodeEntities, parseHtmlAttrs, tagOutsideCode } from "./markdown-text.js";

const SUMMARY_OPEN = /^\s*<summary(?:\s+[^>]*)?>/i;
const SUMMARY_CLOSE_TAG = /<\/summary\s*>/iy;

// Collects the raw content between an opening `<tag ...>` on `lines[startIndex]` and its
// balanced `</tag>`, ignoring tags inside fenced code blocks. Returns `{ inner, endIndex }` or
// null when unclosed.
function collectHtmlTag(lines, startIndex, tag, unclosedHtml = null) {
  const key = tag.toLowerCase();
  if (unclosedHtml?.has(key)) return null;

  const openRe = new RegExp(`<${tag}(?:\\s+[^>]*)?>`, "gi");
  const closeRe = new RegExp(`</${tag}\\s*>`, "gi");
  const firstLine = lines[startIndex];
  const firstOpen = new RegExp(`^\\s*<${tag}(?:\\s+[^>]*)?>`, "i").exec(firstLine);
  if (!firstOpen || firstOpen[0].endsWith("/>")) return null;

  let depth = 1;
  let sawClose = false;
  let fence = null;
  const parts = [];
  let cursorLine = firstLine.slice(firstOpen[0].length);
  for (let i = startIndex; i < lines.length; i += 1) {
    const text = i === startIndex ? cursorLine : lines[i];
    if (i > startIndex) {
      if (fence) {
        parts.push(text);
        if (fence.close.test(text)) fence = null;
        continue;
      }
      const nextFence = fenceOpen(text);
      if (nextFence) {
        fence = nextFence;
        parts.push(text);
        continue;
      }
    }

    // Scan opens and closes in order on this line.
    const tokens = [];
    openRe.lastIndex = 0;
    closeRe.lastIndex = 0;
    let m;
    while ((m = openRe.exec(text)) !== null) {
      if (!m[0].endsWith("/>")) {
        tokens.push({ idx: m.index, end: m.index + m[0].length, open: true });
      }
    }

    while ((m = closeRe.exec(text)) !== null) {
      sawClose = true;
      tokens.push({ idx: m.index, end: m.index + m[0].length, open: false });
    }

    tokens.sort((a, b) => a.idx - b.idx);
    for (const tok of tokens) {
      if (tok.open) {
        depth += 1;
      } else {
        depth -= 1;
        if (depth === 0) {
          parts.push(text.slice(0, tok.idx));

          return { inner: parts.join("\n"), endIndex: i, trailing: text.slice(tok.end) };
        }
      }
    }

    parts.push(text);
  }

  if (!sawClose) unclosedHtml?.add(key);

  return null;
}

export function htmlHeadingBlock(lines, startIndex, unclosedHtml) {
  const m = lines[startIndex].match(HTML_HEADING_OPEN);
  if (!m) return null;

  const level = Number(m[1]);
  const collected = collectHtmlTag(lines, startIndex, `h${level}`, unclosedHtml);
  if (!collected) return null;

  return {
    endIndex: collected.endIndex,
    trailing: collected.trailing,
    block: { type: "heading", level, inline: inline(collected.inner.trim()) },
  };
}

export function htmlPreBlock(lines, startIndex, unclosedHtml) {
  const collected = collectHtmlTag(lines, startIndex, "pre", unclosedHtml);
  if (!collected) return null;

  let raw = collected.inner;
  let lang = "";
  const codeMatch = raw.match(/^\s*<code(?:\s+([^>]*))?>([\s\S]*?)<\/code>\s*$/i);
  if (codeMatch) {
    const attrs = parseHtmlAttrs(codeMatch[1] ?? "");
    const cls = attrs.class ?? "";
    const langMatch = cls.match(/(?:language-|lang-)([a-z0-9_+-]+)/i);
    if (langMatch) lang = langMatch[1];
    raw = codeMatch[2];
  }

  const text = decodeEntities(raw.replace(/^\n/, "").replace(/\n$/, ""));

  return {
    endIndex: collected.endIndex,
    trailing: collected.trailing,
    block: { type: "code", lang, text },
  };
}

function extractDirectTags(html, tag) {
  const results = [];
  const openRe = new RegExp(`<${tag}(?:\\s+([^>]*))?>`, "gi");
  const closeRe = new RegExp(`</${tag}\\s*>`, "gi");
  let pos = 0;
  while (pos < html.length) {
    openRe.lastIndex = pos;
    const open = openRe.exec(html);
    if (!open) break;

    const start = open.index + open[0].length;
    let depth = 1;
    let scan = start;
    while (scan < html.length && depth > 0) {
      openRe.lastIndex = scan;
      closeRe.lastIndex = scan;
      const nextOpen = openRe.exec(html);
      const nextClose = closeRe.exec(html);
      if (!nextClose) {
        scan = html.length;
        break;
      }

      if (nextOpen && nextOpen.index < nextClose.index) {
        depth += 1;
        scan = nextOpen.index + nextOpen[0].length;
      } else {
        depth -= 1;
        if (depth === 0) {
          results.push({
            attrs: parseHtmlAttrs(open[1] ?? ""),
            inner: html.slice(start, nextClose.index),
          });
        }
        scan = nextClose.index + nextClose[0].length;
      }
    }

    pos = scan;
  }

  return results;
}

function htmlListBlock(tag, attrs, inner, read) {
  const ordered = tag === "ol";
  const startNum = Number(attrs.start);
  const items = extractDirectTags(inner, "li").map((li) => {
    const rawLines = li.inner.trim().split("\n");
    return { task: null, blocks: read(rawLines) };
  });
  if (items.length === 0) return null;

  const block = { type: "list", ordered, loose: false, items };
  if (ordered) block.start = Number.isFinite(startNum) && startNum > 0 ? startNum : 1;

  return block;
}

function htmlTableBlock(inner) {
  const trList = extractDirectTags(inner, "tr");
  if (trList.length === 0) return null;

  const parsedRows = trList
    .map((tr) => {
      const cells = [];
      const re = /<(th|td)(?:\s+([^>]*))?>([\s\S]*?)<\/\1\s*>/gi;
      let m;
      while ((m = re.exec(tr.inner)) !== null) {
        const attrs = parseHtmlAttrs(m[2] ?? "");
        const align = ["left", "center", "right"].includes(attrs.align?.toLowerCase())
          ? attrs.align.toLowerCase()
          : null;
        cells.push({ isHeader: m[1].toLowerCase() === "th", align, inline: inline(m[3].trim()) });
      }

      return cells;
    })
    .filter((row) => row.length > 0);
  if (parsedRows.length === 0) return null;

  const cols = Math.max(...parsedRows.map((r) => r.length));
  const first = parsedRows[0];
  const hasHeader = first.some((c) => c.isHeader);
  const header = hasHeader
    ? Array.from({ length: cols }, (_, i) => first[i]?.inline ?? [])
    : Array.from({ length: cols }, () => []);
  const bodyRows = (hasHeader ? parsedRows.slice(1) : parsedRows).map((row) =>
    Array.from({ length: cols }, (_, i) => row[i]?.inline ?? []),
  );
  const align = Array.from({ length: cols }, (_, i) => first[i]?.align ?? null);

  return { type: "table", align, header, rows: bodyRows };
}

export function htmlContainerBlock(lines, startIndex, tag, attrs, read, unclosedHtml) {
  const collected = collectHtmlTag(lines, startIndex, tag, unclosedHtml);
  if (!collected) return null;

  if (tag === "blockquote") {
    return {
      endIndex: collected.endIndex,
      trailing: collected.trailing,
      blocks: [{ type: "quote", blocks: read(collected.inner.trim().split("\n")) }],
    };
  }

  if (tag === "ul" || tag === "ol") {
    const list = htmlListBlock(tag, attrs, collected.inner, read);

    return list
      ? { endIndex: collected.endIndex, trailing: collected.trailing, blocks: [list] }
      : null;
  }

  if (tag === "table") {
    const table = htmlTableBlock(collected.inner);

    return table
      ? { endIndex: collected.endIndex, trailing: collected.trailing, blocks: [table] }
      : null;
  }

  // Container tags (`p`, `div`, `section`, `center`, etc.): unwrap and render inner Markdown/HTML.
  const innerLines = collected.inner.trim().split("\n");

  return {
    endIndex: collected.endIndex,
    trailing: collected.trailing,
    blocks: read(innerLines),
  };
}

// The line that closes the `<details>` each line of `lines` opens, by the opening line's
// index (`pairs`): a closing tag alone on its line closes the last one still open; and the
// closing lines with none open (`free`), in order. Read in one pass, so a text of many that
// never close is not searched again for each. Fenced code holds no tags.
export function detailsPairs(lines) {
  const pairs = new Map();
  const free = [];
  const open = [];
  let fence = null;
  lines.forEach((line, index) => {
    if (fence) {
      if (fence.close.test(line)) fence = null;

      return;
    }

    fence = fenceOpen(line);
    if (fence) return;

    if (DETAILS_CLOSE.test(line)) {
      if (open.length > 0) pairs.set(open.pop(), index);
      else free.push(index);
    } else if (detailsOpening(line)?.close === null) {
      open.push(index);
    }
  });

  return { pairs, free };
}

// The `<details>` that `lines[start]` opens (`opening`, from `detailsOpening`) and
// `lines[close]` closes: its `<summary>`, when it starts with one, and the Markdown after it
// as blocks, which may hold other `<details>`.
export function detailsBlock(lines, start, close, opening, read) {
  const first = lines[start];
  const inner = opening.close
    ? first.slice(opening.from, opening.close.index)
    : [first.slice(opening.from), ...lines.slice(start + 1, close)].join("\n");
  let said = "";
  let body = inner;
  const summary = inner.match(SUMMARY_OPEN);
  const ends = summary ? tagOutsideCode(inner, SUMMARY_CLOSE_TAG, summary[0].length) : null;
  if (ends) {
    said = inner
      .slice(summary[0].length, ends.index)
      .replace(/\s*\n\s*/g, " ")
      .trim();
    body = inner.slice(ends.end);
  }

  return {
    type: "details",
    open: opening.open,
    summary: inline(said || "Details"),
    blocks: read(body.split("\n")),
  };
}
