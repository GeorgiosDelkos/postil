// The Markdown an agent, a teammate or GitHub wrote, read into blocks the page builds elements
// from (markdown-view.js, `fillMarkdown`): the text is never parsed as HTML. No DOM here.
//
// Blocks: `paragraph` and `heading` (`inline`), `code` (`lang`, `text`), `hr`, `table`
// (`align`, `header`, `rows`), `quote` (`alert`, `blocks`), `details` (`open`, `summary`,
// `blocks`) and `list` (`ordered`, `start`, `loose`, `items` of `{ task, blocks }`). A list
// item and a quote hold blocks of their own, so a numbered step keeps its code and its
// bullets, and the numbers after it carry on.
//
// Inline parts: `text`, `code`, `br`, `strong`, `em` and `del` (`parts`), `link` (`href`,
// `parts`) and `ref` (`href`, `parts`): a link whose address is not an `https://` one, which
// the page does not follow (docs/design.md, "Architecture"). It shows as its label, and one
// that names a file of the repository opens it in the code pane (`fileTarget`).

// The deepest a list or a quote nests before what is inside is read as one paragraph: text
// someone else wrote must not be able to exhaust the stack.
const MAX_DEPTH = 12;

const FENCE = /^\s*(`{3,}|~{3,})\s*([^\s`]*)([^\n]*)$/;
const RULE = /^\s*([-*_])(?:[ \t]*\1){2,}[ \t]*$/;
const HEADING = /^ {0,3}(#{1,6})[ \t]+(.*?)(?:[ \t]+#+)?[ \t]*$/;
const QUOTE = /^\s*>[ \t]?(.*)$/;
// An item's marker, then its text. The text may be yet to come (`- `, `2.`), as it is for a
// moment in every list that streams; a number alone on its line is an item only when it is
// short, so a sentence that ends `in\n2024.` stays one.
const ITEM = /^(\s*)([-*+]|(\d{1,9})[.)])(?:(\s+)(\S.*))?\s*$/;
const DETAILS_OPEN = /^\s*<details(\s+open)?>\s*$/i;
const DETAILS_CLOSE = /^\s*<\/details>\s*$/i;
const ALERT = /^\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\]\s*$/i;
const TASK = /^\[([ xX])\]\s+(.*)$/;
const COMMENT_OPEN = /^\s*<!--/;

// The opening fence `line` is, as `{ close, lang, indent }`, or null. A backtick fence's
// info string holds no backtick: "```code```" on one line is a code span.
function fenceOpen(line) {
  const match = line.match(FENCE);
  if (!match) return null;
  const [, marks, lang, rest] = match;
  if (marks[0] === "`" && (lang + rest).includes("`")) return null;
  return {
    close: new RegExp(`^\\s*${marks[0]}{${marks.length},}\\s*$`),
    lang,
    indent: indentOf(line),
  };
}

// The columns of white space `line` starts with, a tab counting four.
function indentOf(line) {
  let columns = 0;
  for (const ch of line) {
    if (ch === " ") columns += 1;
    else if (ch === "\t") columns += 4;
    else break;
  }
  return columns;
}

// `line` without its first `columns` columns of leading white space, or without all of it
// when it has fewer.
function outdent(line, columns) {
  let at = 0;
  let left = columns;
  while (at < line.length && left > 0) {
    if (line[at] === " ") left -= 1;
    else if (line[at] === "\t") left -= 4;
    else break;
    at += 1;
  }
  return line.slice(at);
}

function itemOf(line) {
  const match = line.match(ITEM);
  if (!match || RULE.test(line)) return null;
  if (match[5] === undefined && match[3]?.length > 3) return null;
  const indent = indentOf(match[1]);
  // More than four spaces after the marker are the text's own (an indented block): one counts.
  const gap = match[4] === undefined || match[4].length > 4 ? 1 : match[4].length;
  return {
    indent,
    content: indent + match[2].length + gap,
    ordered: match[3] !== undefined,
    number: match[3] === undefined ? null : Number(match[3]),
    text: match[5] ?? "",
  };
}

// Whether `line` starts a block of its own, and so cannot carry on the paragraph above it.
function startsBlock(line) {
  return (
    fenceOpen(line) !== null ||
    RULE.test(line) ||
    HEADING.test(line) ||
    QUOTE.test(line) ||
    DETAILS_OPEN.test(line) ||
    DETAILS_CLOSE.test(line) ||
    COMMENT_OPEN.test(line)
  );
}

// The agent's text as blocks of Markdown: fenced code, GFM tables, headings, nested lists
// (with task boxes), blockquotes (with GitHub alerts), collapsible `<details>`, horizontal
// rules and paragraphs. HTML comments are left out, as GitHub leaves them out.
export function markdownBlocks(text) {
  return blocksOf(text.replace(/\r\n?/g, "\n").split("\n"), 0);
}

function blocksOf(lines, depth) {
  if (depth > MAX_DEPTH) {
    const rest = lines.join("\n").trim();
    return rest ? [{ type: "paragraph", inline: inline(rest) }] : [];
  }
  const blocks = [];
  let paragraph = [];
  const flush = () => {
    if (paragraph.length > 0)
      blocks.push({ type: "paragraph", inline: inline(paragraph.join("\n")) });
    paragraph = [];
  };
  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index];
    const fence = fenceOpen(line);
    if (fence) {
      flush();
      const code = [];
      for (index += 1; index < lines.length && !fence.close.test(lines[index]); index += 1) {
        code.push(outdent(lines[index], fence.indent));
      }
      blocks.push({ type: "code", lang: fence.lang, text: code.join("\n") });
      continue;
    }
    if (COMMENT_OPEN.test(line)) {
      // A comment, to the line that closes it, or to the end while a reply still streams it.
      let end = index;
      let from = line.indexOf("<!--") + 4;
      while (end < lines.length && !lines[end].includes("-->", from)) {
        end += 1;
        from = 0;
      }
      if (end >= lines.length) break;
      const after = lines[end].slice(lines[end].indexOf("-->", from) + 3);
      index = end;
      if (after.trim() !== "") paragraph.push(after.trim());
      continue;
    }
    if (RULE.test(line)) {
      flush();
      blocks.push({ type: "hr" });
      continue;
    }
    const detailsOpen = line.match(DETAILS_OPEN);
    if (detailsOpen) {
      const parsed = detailsBlock(lines, index, Boolean(detailsOpen[1]), depth);
      if (parsed) {
        flush();
        blocks.push(parsed.block);
        index = parsed.endIndex;
        continue;
      }
    }
    if (index + 1 < lines.length && line.includes("|") && isTableSeparator(lines[index + 1])) {
      const headerCells = splitTableRow(line);
      const sepCells = splitTableRow(lines[index + 1]);
      if (headerCells.length > 0 && headerCells.length === sepCells.length) {
        flush();
        const align = sepCells.map(tableCellAlign);
        const rows = [];
        index += 1;
        while (index + 1 < lines.length) {
          const next = lines[index + 1];
          if (next.trim() === "" || !next.includes("|") || startsBlock(next)) break;
          index += 1;
          const cells = splitTableRow(next);
          const row = [];
          for (let col = 0; col < align.length; col += 1) row.push(inline(cells[col] ?? ""));
          rows.push(row);
        }
        blocks.push({ type: "table", align, header: headerCells.map(inline), rows });
        continue;
      }
    }
    const quote = line.match(QUOTE);
    if (quote) {
      flush();
      const quoted = [quote[1]];
      while (index + 1 < lines.length) {
        const next = lines[index + 1];
        const more = next.match(QUOTE);
        if (more) quoted.push(more[1]);
        // A line with no mark carries on the quote's paragraph, as it does on GitHub.
        else if (
          next.trim() !== "" &&
          quoted.at(-1).trim() !== "" &&
          !startsBlock(next) &&
          !itemOf(next)
        )
          quoted.push(next);
        else break;
        index += 1;
      }
      const alert = quoted[0].match(ALERT);
      const block = {
        type: "quote",
        blocks: blocksOf(alert ? quoted.slice(1) : quoted, depth + 1),
      };
      if (alert) block.alert = alert[1].toLowerCase();
      blocks.push(block);
      continue;
    }
    const heading = line.match(HEADING);
    if (heading) {
      flush();
      blocks.push({ type: "heading", level: heading[1].length, inline: inline(heading[2]) });
      continue;
    }
    const item = itemOf(line);
    // Inside a paragraph only a list that starts at 1 begins: "in\n1986. It was" is prose.
    if (item && (paragraph.length === 0 || !item.ordered || item.number === 1)) {
      flush();
      const parsed = listBlock(lines, index, item, depth);
      blocks.push(parsed.block);
      index = parsed.next - 1;
      continue;
    }
    if (line.trim() === "") {
      flush();
    } else if (paragraph.length === 0 && indentOf(line) >= 4) {
      // Lines indented by four with no paragraph above them: code, with its own indentation
      // kept, to the first line that is not. Blank lines inside it are part of it.
      const code = [];
      let end = index;
      for (let at = index; at < lines.length; at += 1) {
        if (lines[at].trim() === "") code.push("");
        else if (indentOf(lines[at]) >= 4) {
          code.push(outdent(lines[at], 4));
          end = at;
        } else break;
      }
      blocks.push({ type: "code", lang: "", text: code.slice(0, end - index + 1).join("\n") });
      index = end;
    } else {
      paragraph.push(line.trim());
    }
  }
  flush();
  return blocks;
}

// The list that starts at `lines[start]`, whose first item is `first`, and the index of the
// first line after it. An item takes the lines indented past its marker (its other
// paragraphs, its code, the lists inside it), and an unindented line that carries on its
// paragraph. Agents indent by two as often as by the marker's width, so any indent past the
// marker counts.
function listBlock(lines, start, first, depth) {
  const items = [];
  let loose = false;
  let index = start;
  while (index < lines.length) {
    const item = itemOf(lines[index]);
    if (!item || item.ordered !== first.ordered) break;
    const own = [item.text];
    let fence = fenceOpen(item.text);
    // Whether the item's last line is a paragraph's, which an unindented line may carry on.
    let prose = item.text !== "" && !fence && !startsBlock(item.text);
    index += 1;
    while (index < lines.length) {
      const line = lines[index];
      if (fence) {
        own.push(outdent(line, item.content));
        if (fence.close.test(line)) fence = null;
        prose = false;
        index += 1;
        continue;
      }
      if (line.trim() === "") {
        let ahead = index + 1;
        while (ahead < lines.length && lines[ahead].trim() === "") ahead += 1;
        if (ahead >= lines.length || indentOf(lines[ahead]) <= item.indent) break;
        for (; index < ahead; index += 1) own.push("");
        continue;
      }
      if (indentOf(line) > item.indent) {
        const inner = outdent(line, item.content);
        own.push(inner);
        fence = fenceOpen(inner);
        prose = !fence && !startsBlock(inner);
      } else if (!prose || itemOf(line) || startsBlock(line)) {
        break;
      } else {
        own.push(line.trim());
      }
      index += 1;
    }
    const task = own[0].match(TASK);
    if (task) own[0] = task[2];
    const blocks = blocksOf(own, depth + 1);
    if (blocks.filter((block) => block.type === "paragraph").length > 1) loose = true;
    items.push({ task: task ? task[1] !== " " : null, blocks });
    // Blank lines, then another item of this list: the list goes on, with room between.
    let ahead = index;
    while (ahead < lines.length && lines[ahead].trim() === "") ahead += 1;
    if (ahead === index) continue;
    const next = ahead < lines.length ? itemOf(lines[ahead]) : null;
    if (!next || next.ordered !== first.ordered) break;
    loose = true;
    index = ahead;
  }
  const block = { type: "list", ordered: first.ordered, loose, items };
  if (first.ordered) block.start = first.number;
  return { block, next: index };
}

// Splits a GFM pipe table row into trimmed cell strings, respecting `\|` escapes and
// backtick-quoted inline code spans so pipes inside code do not split cells.
function splitTableRow(line) {
  let raw = line.trim();
  if (raw.startsWith("|")) raw = raw.slice(1);
  if (raw.endsWith("|") && !raw.endsWith("\\|")) raw = raw.slice(0, -1);
  const cells = [];
  let current = "";
  let ticks = 0;
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i];
    if (ch === "\\" && raw[i + 1] === "|" && ticks === 0) {
      current += "|";
      i += 1;
      continue;
    }
    if (ch === "`") {
      let run = 1;
      while (raw[i + run] === "`") run += 1;
      current += raw.slice(i, i + run);
      if (ticks === 0) ticks = run;
      else if (ticks === run) ticks = 0;
      i += run - 1;
      continue;
    }
    if (ch === "|" && ticks === 0) {
      cells.push(current.trim());
      current = "";
      continue;
    }
    current += ch;
  }
  cells.push(current.trim());
  return cells;
}

function isTableSeparator(line) {
  if (!line.includes("|")) return false;
  const cells = splitTableRow(line);
  return cells.length > 0 && cells.every((cell) => /^:?-{1,}:?$/.test(cell));
}

function tableCellAlign(cell) {
  const left = cell.startsWith(":");
  const right = cell.endsWith(":");
  if (left && right) return "center";
  if (right) return "right";
  if (left) return "left";
  return null;
}

function detailsBlock(lines, startIndex, open, depth) {
  let nested = 1;
  let endIndex = -1;
  let fence = null;
  for (let i = startIndex + 1; i < lines.length; i += 1) {
    const line = lines[i];
    if (fence) {
      if (fence.close.test(line)) fence = null;
      continue;
    }
    fence = fenceOpen(line);
    if (fence) continue;
    if (DETAILS_OPEN.test(line)) nested += 1;
    else if (DETAILS_CLOSE.test(line)) {
      nested -= 1;
      if (nested === 0) {
        endIndex = i;
        break;
      }
    }
  }
  if (endIndex === -1) return null;
  const innerLines = lines.slice(startIndex + 1, endIndex);
  let summaryText = "Details";
  let bodyStart = 0;
  while (bodyStart < innerLines.length && innerLines[bodyStart].trim() === "") bodyStart += 1;
  if (bodyStart < innerLines.length) {
    const singleSummary = innerLines[bodyStart].match(/^\s*<summary>([\s\S]*?)<\/summary>\s*$/i);
    if (singleSummary) {
      summaryText = singleSummary[1].trim() || "Details";
      bodyStart += 1;
    } else if (/^\s*<summary>\s*$/i.test(innerLines[bodyStart])) {
      const closeIdx = innerLines.findIndex(
        (l, idx) => idx > bodyStart && /^\s*<\/summary>\s*$/i.test(l),
      );
      if (closeIdx !== -1) {
        summaryText =
          innerLines
            .slice(bodyStart + 1, closeIdx)
            .join(" ")
            .trim() || "Details";
        bodyStart = closeIdx + 1;
      }
    }
  }
  return {
    endIndex,
    block: {
      type: "details",
      open,
      summary: inline(summaryText),
      blocks: blocksOf(innerLines.slice(bodyStart), depth + 1),
    },
  };
}

// Where a reply still streaming has settled: the end of the last blank line outside fenced
// code, `<details>` and comments whose next line starts a block of its own. What is before it
// reads the same whatever comes after, so `fillMarkdown` parses an append-only reply from
// there on and not from its first character.
export function stableMarkdownBoundary(text) {
  const lines = text.split("\n");
  let fence = null;
  let detailsDepth = 0;
  let comment = false;
  let offset = 0;
  let boundary = 0;
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    if (fence) {
      if (fence.close.test(line)) fence = null;
    } else if (comment) {
      if (line.includes("-->")) comment = false;
    } else {
      fence = fenceOpen(line);
      if (fence) {
        // Open: nothing below settles until it closes.
      } else if (COMMENT_OPEN.test(line)) {
        comment = !line.includes("-->", line.indexOf("<!--") + 4);
      } else if (DETAILS_OPEN.test(line)) {
        detailsDepth += 1;
      } else if (DETAILS_CLOSE.test(line) && detailsDepth > 0) {
        detailsDepth -= 1;
      }
    }
    const nextOffset = offset + line.length + 1;
    // Only after a blank line whose next line is whole (`i + 2 < lines.length`) and starts
    // an independent block: a list's next item (`"2"` then `". item"`), what is indented
    // under an item, a quote, a table or `</details>` stay with what is above them.
    const settled = !fence && !comment && detailsDepth === 0;
    if (settled && line.trim() === "" && i + 2 < lines.length) {
      const next = lines[i + 1];
      const nextTrimmed = next.trim();
      if (
        nextTrimmed &&
        !/^\s/.test(next) &&
        !/^([-*+]|\d+[.)])\s/.test(nextTrimmed) &&
        !nextTrimmed.startsWith(">") &&
        !nextTrimmed.includes("|") &&
        !/^<\/details>/i.test(nextTrimmed)
      ) {
        boundary = nextOffset;
      }
    }
    offset = nextOffset;
  }
  return boundary;
}

// ---- Inline ----------------------------------------------------------------------------------

const ESCAPABLE = /[!-/:-@[-`{-~]/;
const WORD = /\w/;
const SPACE = /\s/;
const PUNCTUATION = /[\p{P}\p{S}]/u;
const BREAK = /<br\s*\/?>/iy;
const AUTOLINK = /<(https:\/\/[^\s<>]+)>/iy;
const BARE_URL = /https:\/\/[^\s<>`]+/iy;
// One character or one parenthesized group at a time: a run of characters under the outer
// repeat backtracks without end on a link not yet closed, which every streamed reply holds
// for a moment, and froze the page for a URL of 40 characters.
const DESTINATION =
  /\(\s*(<[^<>\n]*>|(?:[^\s()]|\([^\s()]*\))*)(?:\s+(?:"[^"\n]*"|'[^'\n]*'))?\s*\)/y;
const ENTITY = /&(#\d{1,7}|#x[0-9a-f]{1,6}|[a-z]{2,6});/iy;
const ENTITIES = {
  amp: "&",
  lt: "<",
  gt: ">",
  quot: '"',
  apos: "'",
  nbsp: " ",
  mdash: "—",
  ndash: "–",
  hellip: "…",
  rarr: "→",
  larr: "←",
  copy: "©",
  times: "×",
};

function at(pattern, text, index) {
  pattern.lastIndex = index;
  return pattern.exec(text);
}

function runOf(text, index) {
  let end = index + 1;
  while (text[end] === text[index]) end += 1;
  return end - index;
}

const isSpace = (ch) => ch === undefined || SPACE.test(ch);
const isPunct = (ch) => ch !== undefined && PUNCTUATION.test(ch);

// Whether the run of `size` marks at `index` can open, and can close, emphasis: CommonMark's
// flanking rules. A mark inside a word is text for `_` (`snake_case`), and for a single `*`
// too (`2*3*4`, `a*.rs`), which agents write far more often than emphasis within a word.
function flanking(text, index, size) {
  const before = text[index - 1];
  const after = text[index + size];
  const left = !isSpace(after) && (!isPunct(after) || isSpace(before) || isPunct(before));
  const right = !isSpace(before) && (!isPunct(before) || isSpace(after) || isPunct(after));
  const inWord = text[index] === "_" || size === 1;
  return {
    opens: left && !(inWord && before !== undefined && WORD.test(before)),
    closes: right && !(inWord && after !== undefined && WORD.test(after)),
  };
}

// The index just past the code span whose opening run of `size` backticks ends at `from`,
// and where its text ends, or null when no run of that size closes it.
function codeSpan(text, from, size) {
  for (let index = text.indexOf("`", from); index !== -1; index = text.indexOf("`", index)) {
    const run = runOf(text, index);
    if (run === size) return { end: index, next: index + run };
    index += run;
  }
  return null;
}

// Where the run of `size` marks `mark` that closes emphasis opened before `from` starts, or
// -1. Code spans and escaped characters are stepped over, and so is a run that can only
// belong to emphasis inside this one (`*a **b** c*`).
function closer(text, from, mark, size) {
  let index = from;
  while (index < text.length) {
    const ch = text[index];
    if (ch === "\\") {
      index += 2;
    } else if (ch === "`") {
      const run = runOf(text, index);
      index = codeSpan(text, index + run, run)?.next ?? index + run;
    } else if (ch === mark) {
      const run = runOf(text, index);
      const fits = size === 1 ? run % 2 === 1 : run >= size;
      if (fits && index > from && flanking(text, index, run).closes) return index + run - size;
      index += run;
    } else {
      index += 1;
    }
  }
  return -1;
}

// The link that starts with the `[` at `index`: its label, its address and the index after
// it; null when it is no link, and false when the rest of its line holds no `]` at all, so
// no later `[` of the line starts one either. The label stays on one line.
function linkAt(text, index) {
  let nested = 0;
  let end = -1;
  let closes = false;
  const last = Math.min(text.length, index + 1 + LABEL_LONGEST);
  for (let i = index + 1; i < last && text[i] !== "\n"; i += 1) {
    const ch = text[i];
    if (ch === "\\") i += 1;
    else if (ch === "`") {
      const run = runOf(text, i);
      i = (codeSpan(text, i + run, run)?.next ?? i + run) - 1;
    } else if (ch === "[") nested += 1;
    else if (ch === "]") {
      closes = true;
      if (nested === 0) {
        end = i;
        break;
      }
      nested -= 1;
    }
  }
  if (end === -1) return closes || last < text.length ? null : false;
  if (text[end + 1] !== "(") return null;
  const match = at(DESTINATION, text, end + 1);
  if (!match) return null;
  const href = match[1].startsWith("<") ? match[1].slice(1, -1) : match[1];
  return { label: text.slice(index + 1, end), href, next: end + 1 + match[0].length };
}

// The longest label a link has, in characters. Arbitrary, and far past any a person or an
// agent writes: it bounds the search for a label's end on a long line of brackets that
// nest and close without ever making a link (a log, a line of JSON).
const LABEL_LONGEST = 400;

const isWeb = (href) => /^https:\/\//i.test(href);

// A bare address without the punctuation that ends the sentence it stands in.
function trimUrl(url) {
  // How many more `)` than `(` it holds: those at its end close something around it.
  let unopened = 0;
  for (const ch of url) {
    if (ch === "(") unopened -= 1;
    else if (ch === ")") unopened += 1;
  }
  let end = url.length;
  for (;;) {
    const last = url[end - 1];
    if (/[.,;:!?'"*_~]/.test(last)) end -= 1;
    else if (last === ")" && unopened > 0) {
      unopened -= 1;
      end -= 1;
    } else break;
  }
  return url.slice(0, end);
}

// Inline Markdown: `code`, [links](https://...), bare `https://` addresses, images (as links
// to them), **bold**, *italic* (or _italic_), ~~strike~~, `\` escapes, entities and `<br>`,
// one inside another (**a `name` in bold**). Code is taken first, so marks inside it stay
// text; an unclosed mark stays text too. Only `https://` addresses become links, which is what
// the window opens in the browser (src/shell.rs): any other is a `ref`, shown as its label.
export function inline(text) {
  const parts = [];
  // Marks no later run closes, so a line of unclosed ones is not searched again for each.
  const unclosed = new Set();
  // Before this index the line holds no `]`: a line of unclosed `[` is scanned once.
  let noLabelBefore = 0;
  let plain = "";
  const push = (part) => {
    if (plain) parts.push({ type: "text", text: plain });
    plain = "";
    if (part) parts.push(part);
  };
  let index = 0;
  while (index < text.length) {
    const ch = text[index];
    if (ch === "\\" && text[index + 1] !== undefined && ESCAPABLE.test(text[index + 1])) {
      plain += text[index + 1];
      index += 2;
    } else if (ch === "\\" && text[index + 1] === "\n") {
      // A hard break: the line break itself is kept (the views draw them), the mark is not.
      index += 1;
    } else if (ch === "`") {
      const run = runOf(text, index);
      const span = unclosed.has(`\`${run}`) ? null : codeSpan(text, index + run, run);
      if (span) {
        let code = text.slice(index + run, span.end).replaceAll("\n", " ");
        if (code.startsWith(" ") && code.endsWith(" ") && code.trim() !== "")
          code = code.slice(1, -1);
        push({ type: "code", text: code });
        index = span.next;
      } else {
        unclosed.add(`\`${run}`);
        plain += text.slice(index, index + run);
        index += run;
      }
    } else if (ch === "<") {
      const link = at(AUTOLINK, text, index);
      if (link) {
        push({ type: "link", href: link[1], parts: [{ type: "text", text: link[1] }] });
        index += link[0].length;
      } else if (at(BREAK, text, index)) {
        push({ type: "br" });
        index = BREAK.lastIndex;
      } else if (text.startsWith("<!--", index)) {
        const end = text.indexOf("-->", index + 4);
        index = end === -1 ? text.length : end + 3;
      } else {
        plain += ch;
        index += 1;
      }
    } else if (ch === "[" || (ch === "!" && text[index + 1] === "[")) {
      const image = ch === "!";
      const open = image ? index + 1 : index;
      const link = open < noLabelBefore ? null : linkAt(text, open);
      if (link === false) {
        const lineEnd = text.indexOf("\n", open);
        noLabelBefore = lineEnd === -1 ? text.length : lineEnd;
      }
      if (link) {
        const label = image
          ? [{ type: "text", text: link.label || "image" }]
          : inline(link.label || link.href);
        push({ type: isWeb(link.href) ? "link" : "ref", href: link.href, parts: label });
        index = link.next;
      } else {
        plain += ch;
        index += 1;
      }
    } else if ((ch === "h" || ch === "H") && !WORD.test(text[index - 1] ?? "")) {
      const url = trimUrl(at(BARE_URL, text, index)?.[0] ?? "");
      if (url.length > "https://".length) {
        push({ type: "link", href: url, parts: [{ type: "text", text: url }] });
        index += url.length;
      } else {
        plain += ch;
        index += 1;
      }
    } else if (ch === "*" || ch === "_") {
      const run = runOf(text, index);
      // `__init__` is a name far more often than bold, which agents write with stars.
      const most = ch === "*" ? Math.min(run, 3) : run === 1 ? 1 : 0;
      let made = null;
      for (let size = most; size >= 1 && !made; size -= 1) {
        const open = index + run - size;
        if (unclosed.has(ch + size) || !flanking(text, open, size).opens) continue;
        const close = closer(text, open + size, ch, size);
        if (close === -1) {
          unclosed.add(ch + size);
          continue;
        }
        const inner = inline(text.slice(open + size, close));
        const part =
          size === 1
            ? { type: "em", parts: inner }
            : { type: "strong", parts: size === 3 ? [{ type: "em", parts: inner }] : inner };
        made = { part, lead: run - size, next: close + size };
      }
      if (made) {
        plain += ch.repeat(made.lead);
        push(made.part);
        index = made.next;
      } else {
        plain += text.slice(index, index + run);
        index += run;
      }
    } else if (ch === "~" && text[index + 1] === "~" && !isSpace(text[index + 2])) {
      const close = unclosed.has("~") ? -1 : text.indexOf("~~", index + 3);
      if (close !== -1 && !isSpace(text[close - 1])) {
        push({ type: "del", parts: inline(text.slice(index + 2, close)) });
        index = close + 2;
      } else {
        if (close === -1) unclosed.add("~");
        plain += "~~";
        index += 2;
      }
    } else if (ch === "&") {
      const entity = at(ENTITY, text, index);
      const name = entity?.[1].toLowerCase();
      let decoded;
      if (name?.startsWith("#")) {
        const code = name[1] === "x" ? parseInt(name.slice(2), 16) : Number(name.slice(1));
        if (code > 0 && code <= 0x10ffff) decoded = String.fromCodePoint(code);
      } else if (name && Object.hasOwn(ENTITIES, name)) {
        decoded = ENTITIES[name];
      }
      plain += decoded ?? ch;
      index += decoded === undefined ? 1 : entity[0].length;
    } else {
      plain += ch;
      index += 1;
    }
  }
  push(null);
  return parts;
}

// A place in a file as agents write it: `src/a.rs`, `src/a.rs:12`, `src/a.rs:12-20`,
// `src/a.rs:12:5` or `src/a.rs#L12-L20`, as `{ path, line }` with `line` null when it names
// none. Null for what is no path: an address with a scheme, a page's `#anchor`, text with
// spaces.
export function fileTarget(written) {
  const match = written.match(/^([^\s:#?*<>|"'`]+?)(?::(\d+)(?:[-:]\d+)?|#L(\d+)(?:-L?\d+)?)?$/);
  if (!match) return null;
  const line = match[2] ?? match[3];
  return { path: match[1], line: line === undefined ? null : Number(line) };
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
