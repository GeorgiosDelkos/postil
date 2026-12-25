// The blocks of the safe HTML subset a Markdown text may hold, `<details>` among them. `read`
// reads the lines inside one into blocks (markdown.js, `blocksOf`).

import { inline } from "./markdown-inline.js";
import { DETAILS_CLOSE, HTML_BLOCK_OPEN, detailsOpening, fenceReader } from "./markdown-lines.js";
import { at, closingTag, decodeEntities, parseHtmlAttrs, tagOutsideCode } from "./markdown-text.js";

const SUMMARY_OPEN = /^\s*<summary(?:\s+[^>]*)?>/i;
const SUMMARY_CLOSE_TAG = /<\/summary\s*>/iy;

// What stands between the opening `<tag ...>` on `lines[start]` and the `</tag>` that balances
// it, tags inside fenced code left aside, as `{ inner, end, trailing }`: `end` is the closing
// tag's line, and `trailing` what follows it there. Null when it is not closed; `unclosed`
// remembers the tags no line closes, so that each is searched for once.
function collectHtmlTag(lines, start, tag, unclosed) {
  if (unclosed.has(tag)) return null;

  const opening = lines[start].match(new RegExp(`^\\s*<${tag}(?:\\s+[^>]*)?>`, "i"));
  if (!opening || opening[0].endsWith("/>")) return null;

  const openings = new RegExp(`<${tag}(?:\\s+[^>]*)?>`, "gi");
  const closings = new RegExp(`</${tag}\\s*>`, "gi");
  const inFence = fenceReader();
  const parts = [];
  let depth = 1;
  let sawClose = false;
  for (let index = start; index < lines.length; index += 1) {
    const text = index === start ? lines[start].slice(opening[0].length) : lines[index];
    if (index === start || !inFence(text)) {
      // Each looked for apart, as a closing tag may stand inside a broken opening one
      // (`<p </p>`), and no further than the tag that balances. Not with `matchAll`, which
      // copies the pattern on each call: in a text of many tags never closed, each line is
      // looked at again for each.
      let opens = at(openings, text, 0);
      let closes = at(closings, text, 0);
      while (opens || closes) {
        if (!closes || (opens && opens.index < closes.index)) {
          if (!opens[0].endsWith("/>")) depth += 1;
          opens = openings.exec(text);
          continue;
        }

        sawClose = true;
        depth -= 1;
        if (depth === 0) {
          parts.push(text.slice(0, closes.index));
          const trailing = text.slice(closes.index + closes[0].length);

          return { inner: parts.join("\n"), end: index, trailing };
        }

        closes = closings.exec(text);
      }
    }

    parts.push(text);
  }

  if (!sawClose) unclosed.add(tag);

  return null;
}

// The HTML block that `lines[start]` opens, as `{ blocks, end, trailing }` (`collectHtmlTag`),
// or null when it opens none, one that is not closed, or a list or table with nothing in it.
// `blocks()` reads its blocks: a file's footnotes are numbered as they are read, so what stands
// above it is read before.
export function htmlBlock(lines, start, read, unclosed) {
  const opening = lines[start].match(HTML_BLOCK_OPEN);
  if (!opening) return null;

  const tag = opening[1].toLowerCase();
  const found = collectHtmlTag(lines, start, tag, unclosed);
  const blocks = found && blocksIn(tag, opening[2] ?? "", found.inner, read);

  return blocks && { blocks, end: found.end, trailing: found.trailing };
}

// Reads the blocks of an HTML `tag` with `inner` inside it once called; null for a list with no
// item and a table with no cell.
function blocksIn(tag, attrs, inner, read) {
  const lines = () => inner.trim().split("\n");
  if (/^h[1-6]$/.test(tag)) {
    return () => [{ type: "heading", level: Number(tag[1]), inline: inline(inner.trim()) }];
  }
  if (tag === "pre") return () => [preBlock(inner)];
  if (tag === "blockquote") return () => [{ type: "quote", blocks: read(lines()) }];
  if (tag === "ul" || tag === "ol") return listBlocks(tag, attrs, inner, read);
  if (tag === "table") return tableBlocks(inner);

  // Container tags (`p`, `div`, `section`, `center`, etc.): unwrap and render inner Markdown/HTML.
  return () => read(lines());
}

function preBlock(inner) {
  let raw = inner;
  let lang = "";
  const code = inner.match(/^\s*<code(?:\s+([^>]*))?>([\s\S]*?)<\/code>\s*$/i);
  if (code) {
    const named = parseHtmlAttrs(code[1] ?? "").class?.match(/(?:language-|lang-)([a-z0-9_+-]+)/i);
    lang = named?.[1] ?? "";
    raw = code[2];
  }

  return { type: "code", lang, text: decodeEntities(raw.replace(/^\n/, "").replace(/\n$/, "")) };
}

// What stands inside each `<tag>` of `html`, those inside another of them left in it.
function insideEach(html, tag) {
  const opening = new RegExp(`<${tag}(?:\\s+[^>]*)?>`, "gi");
  const found = [];
  while (opening.exec(html)) {
    const start = opening.lastIndex;
    const close = closingTag(html, tag, start);
    if (!close) break;

    found.push(html.slice(start, close.index));
    opening.lastIndex = close.end;
  }

  return found;
}

function listBlocks(tag, attrs, inner, read) {
  const found = insideEach(inner, "li");
  if (found.length === 0) return null;

  return () => {
    const items = found.map((item) => ({ task: null, blocks: read(item.trim().split("\n")) }));
    const block = { type: "list", ordered: tag === "ol", loose: false, items };
    if (block.ordered) {
      const start = Number(parseHtmlAttrs(attrs).start);
      block.start = Number.isFinite(start) && start > 0 ? start : 1;
    }

    return [block];
  };
}

function tableBlocks(inner) {
  const rows = insideEach(inner, "tr")
    .map(cellsOf)
    .filter((row) => row.length > 0);
  if (rows.length === 0) return null;

  const width = Math.max(...rows.map((row) => row.length));
  const columns = Array.from({ length: width }, (_, column) => column);
  const filled = (row) => columns.map((column) => (row[column] ? inline(row[column].inner) : []));
  const [first] = rows;
  const headed = first.some((cell) => cell.isHeader);

  return () => [
    {
      type: "table",
      align: columns.map((column) => first[column]?.align ?? null),
      header: filled(headed ? first : []),
      rows: (headed ? rows.slice(1) : rows).map(filled),
    },
  ];
}

// The cells of a `<tr>` with `row` inside it.
function cellsOf(row) {
  const cells = row.matchAll(/<(th|td)(?:\s+([^>]*))?>([\s\S]*?)<\/\1\s*>/gi);

  return Array.from(cells, ([, tag, attrs, inner]) => {
    const align = parseHtmlAttrs(attrs ?? "").align?.toLowerCase();

    return {
      isHeader: tag.toLowerCase() === "th",
      align: ["left", "center", "right"].includes(align) ? align : null,
      inner: inner.trim(),
    };
  });
}

// The line that closes the `<details>` each line of `lines` opens, by the opening line's
// index (`pairs`): a closing tag alone on its line closes the last one still open; and the
// closing lines with none open (`free`), in order. Read in one pass, so a text of many that
// never close is not searched again for each. Fenced code holds no tags.
function detailsPairs(lines) {
  const pairs = new Map();
  const free = [];
  const open = [];
  const inFence = fenceReader();
  lines.forEach((line, index) => {
    if (inFence(line)) return;

    if (DETAILS_CLOSE.test(line)) {
      if (open.length > 0) pairs.set(open.pop(), index);
      else free.push(index);
    } else if (detailsOpening(line)?.close === null) {
      open.push(index);
    }
  });

  return { pairs, free };
}

// Finds the line that closes a `<details>` of `lines`, to which lines are added while they are
// read: `closing(index)` is that of the one `lines[index]` opens, or undefined, and
// `added(index)` says that a line was put in there. The pairs are found once for all of them,
// and only when one opens.
export function detailsCloser(lines) {
  let pairs = null;

  // The closing lines no `<details>` took, the next of them at `freeAt`.
  let free = [];
  let freeAt = 0;

  // The lines added since the pairs were found: every line still to come has moved down by that
  // many. And the last of them.
  let moved = 0;
  let addedLine = -1;

  return {
    added(index) {
      moved += 1;
      addedLine = index;
    },
    closing(index) {
      if (!pairs) {
        ({ pairs, free } = detailsPairs(lines));
        moved = 0;
        addedLine = -1;
      }

      const from = index - moved;
      let found = pairs.get(from);
      if (index === addedLine) {
        // An added line was no line when the pairs were found. Opened after the line it
        // came from (`from`, as the pairs count), it is closed by the first closing line
        // after that which no other took, as the others opened after it nest inside it.
        while (free[freeAt] <= from) freeAt += 1;
        found = free[freeAt];
        if (found !== undefined) freeAt += 1;
      }

      return found === undefined ? undefined : found + moved;
    },
  };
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
