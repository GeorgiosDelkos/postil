// The Markdown an agent, a teammate or GitHub wrote, read into blocks the page builds elements
// from (markdown-view.js, `fillMarkdown`): the text is never parsed as HTML. No DOM here.
//
// Blocks: `paragraph` and `heading` (`inline`), `code` (`lang`, `text`), `hr`, `table`
// (`align`, `header`, `rows`), `quote` (`alert`, `blocks`), `details` (`open`, `summary`,
// `blocks`) and `list` (`ordered`, `start`, `loose`, `items` of `{ task, blocks }`). A list
// item and a quote hold blocks of their own, so a numbered step keeps its code and its
// bullets, and the numbers after it carry on. A Markdown file (`document`) has two more:
// `frontmatter` (`entries` of `[key, value]`, or `text` when it is more than such lines) and,
// last, `footnotes` (`notes` of `{ refs, blocks }`, in the order the text first cites them).
//
// Inline parts: `text`, `code`, `br`, `strong`, `em` and `del` (`parts`), `link` (`href`,
// `parts`) and `ref` (`href`, `parts`): a link whose address is not an `https://` one, which
// the page does not follow (docs/design.md, "Architecture"). It shows as its label, and one
// that names a file of the repository opens it in the code pane (`fileTarget`). An image is
// a link or a ref to it under its label; in a Markdown file, one whose address is not an
// `https://` one is an `image` (`href`, `alt`, and the `width` and `height` an `<img>` gave),
// which the page draws when it is a file of the repository. A file's `footnote` (`number`,
// `ref`) cites note `number` of its `footnotes`, as the note's `ref`th citation.

// The deepest a list or a quote nests before what is inside is read as one paragraph: text
// someone else wrote must not be able to exhaust the stack.
const MAX_DEPTH = 12;

const FENCE = /^\s*(`{3,}|~{3,})\s*([^\s`]*)([^\n]*)$/;
const RULE = /^\s*([-*_])(?:[ \t]*\1){2,}[ \t]*$/;
const HEADING = /^ {0,3}(#{1,6})[ \t]+(.*?)(?:[ \t]+#+)?[ \t]*$/;
const QUOTE = /^\s*>[ \t]?(.*)$/;
// The line under a file's paragraph that makes it a heading: of `=` a first level, of `-` a
// second.
const SETEXT = /^ {0,3}(=+|-+)[ \t]*$/;
// An item's marker, then its text. The text may be yet to come (`- `, `2.`), as it is for a
// moment in every list that streams; a number alone on its line is an item only when it is
// short, so a sentence that ends `in\n2024.` stays one.
const ITEM = /^(\s*)([-*+]|(\d{1,9})[.)])(?:(\s+)(\S.*))?\s*$/;
// A `<details>` opens as GitHub's own forms write it: its tag at the start of a line, with
// nothing after it or its `<summary>`. A sentence that starts with the word (`<details>
// blocks are folded`) opens none.
const DETAILS_OPEN = /^(\s*<details(?:\s+([^>]*))?>)\s*(?:$|<summary[\s>])/i;
const DETAILS_CLOSE = /^\s*<\/details>\s*$/i;
const DETAILS_CLOSE_TAG = /<\/details\s*>/iy;
const SUMMARY_OPEN = /^\s*<summary(?:\s+[^>]*)?>/i;
const SUMMARY_CLOSE_TAG = /<\/summary\s*>/iy;
const HTML_HR = /^\s*<hr(?:\s+[^>]*)?\s*\/?>\s*$/i;
const HTML_HEADING_OPEN = /^\s*<h([1-6])(?:\s+[^>]*)?>/i;
const HTML_PRE_OPEN = /^\s*<pre(?:\s+[^>]*)?>/i;
const HTML_BLOCK_OPEN =
  /^\s*<(blockquote|ul|ol|table|p|div|section|article|header|footer|center|figure|figcaption)(?:\s+([^>]*))?>/i;
// GitHub's five standard alerts (NOTE, TIP, IMPORTANT, WARNING, CAUTION) plus Postil's INFO
// extension.
const ALERT = /^\[!(NOTE|INFO|TIP|IMPORTANT|WARNING|CAUTION)\]\s*$/i;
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

// The line a file's footnote definition leaves in its text: it ends the block above it, as
// the definition did, and is nothing of its own.
const NOTE_GAP = "\u0000";

// Whether `line` starts a block of its own, and so cannot carry on the paragraph above it.
function startsBlock(line) {
  return (
    line === NOTE_GAP ||
    fenceOpen(line) !== null ||
    RULE.test(line) ||
    HEADING.test(line) ||
    QUOTE.test(line) ||
    detailsOpening(line) !== null ||
    DETAILS_CLOSE.test(line) ||
    HTML_HR.test(line) ||
    HTML_HEADING_OPEN.test(line) ||
    HTML_PRE_OPEN.test(line) ||
    HTML_BLOCK_OPEN.test(line) ||
    COMMENT_OPEN.test(line)
  );
}

// What the parse of a Markdown file holds while it runs, and null while a reply is read. A
// file is read as CommonMark reads one, where a reply is read as agents write them: a line
// break inside a file's paragraph is a space, and one inside a reply's is kept. `notes` are
// the file's footnotes by their labels, each `{ lines, number, refs }`, and `cited` those the
// text has cited so far, in order: `number` is a note's place among them, from 1.
let file = null;

// The agent's text as blocks of Markdown: fenced code, GFM tables, headings, nested lists
// (with task boxes), blockquotes (with GitHub alerts), collapsible `<details>`, horizontal
// rules and paragraphs. HTML comments are left out, as GitHub leaves them out. `document` is
// for the text of a Markdown file (the code pane), and not for what an agent replied.
export function markdownBlocks(text, { document = false } = {}) {
  const lines = text.replace(/\r\n?/g, "\n").split("\n");
  if (!document) return blocksOf(lines, 0);

  const front = frontMatter(lines);
  const { rest, notes } = footnotes(front ? lines.slice(front.next) : lines);
  file = { notes, cited: [] };
  try {
    const blocks = blocksOf(rest, 0);
    if (front?.block) blocks.unshift(front.block);
    // A note may cite another, which then joins the list while it is read.
    const read = [];
    for (let index = 0; index < file.cited.length; index += 1) {
      read.push(blocksOf(file.cited[index].lines, 1));
    }

    if (read.length > 0) {
      const cited = file.cited.map((note, index) => ({ refs: note.refs, blocks: read[index] }));
      blocks.push({ type: "footnotes", notes: cited });
    }

    return blocks;
  } finally {
    file = null;
  }
}

// A footnote's definition, `[^label]: text`, and a citation of one, `[^label]`.
const FOOTNOTE = /^ {0,3}\[\^([^\]\s]{1,80})\]:[ \t]*(.*)$/;
const FOOTNOTE_REF = /\[\^([^\]\s]{1,80})\]/y;

// The footnotes `lines` define, by their labels in lower case, and the `rest` of the lines.
// A definition is its line, the lines that carry on its paragraph, and whatever follows a
// blank line indented by four, as GitHub reads one; the first of a label is the one kept. A
// line inside fenced code, a comment or `<pre>` defines nothing. A definition leaves a
// `NOTE_GAP` in its place, so the blocks around it stay apart.
function footnotes(lines) {
  const notes = new Map();
  const rest = [];
  let fence = null;

  // The tag that ends the comment or `<pre>` a line is inside, or null.
  let ends = null;
  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index];
    const inside = fence !== null || ends !== null;
    if (fence) {
      if (fence.close.test(line)) fence = null;
    } else if (ends) {
      if (ends.test(line)) ends = null;
    } else {
      fence = fenceOpen(line);
      ends = fence ? null : textEnds(line);
    }

    const defined = inside || fence || ends ? null : line.match(FOOTNOTE);
    if (!defined) {
      rest.push(line);
      continue;
    }

    rest.push(NOTE_GAP);
    const own = [defined[2]];
    let next = index + 1;

    // Only its first paragraph goes on unindented: after a blank line, what is not indented
    // is the text's again, also right under an indented block.
    let lazy = true;
    for (;;) {
      while (next < lines.length && carriesOn(lines[next], lazy)) {
        own.push(outdent(lines[next], 4));
        next += 1;
      }

      lazy = false;
      let ahead = next;
      while (ahead < lines.length && lines[ahead].trim() === "") ahead += 1;
      if (ahead === next || ahead >= lines.length || indentOf(lines[ahead]) < 4) break;

      for (; next < ahead; next += 1) own.push("");
    }

    index = next - 1;
    const label = defined[1].toLowerCase();
    if (!notes.has(label)) notes.set(label, { lines: own, number: 0, refs: 0 });
  }

  return { rest, notes };
}

// The closing tag of the comment or `<pre>` that `line` opens and does not close, or null.
function textEnds(line) {
  if (COMMENT_OPEN.test(line)) {
    return line.includes("-->", line.indexOf("<!--") + 4) ? null : /-->/;
  }
  if (HTML_PRE_OPEN.test(line)) return /<\/pre\s*>/i.test(line) ? null : /<\/pre\s*>/i;
  return null;
}

// Whether `line` is more of the footnote above it: indented under it, or, when `lazy`, the
// next line of its paragraph, which a line that closes a comment or a tag is not.
function carriesOn(line, lazy) {
  if (line.trim() === "" || FOOTNOTE.test(line)) return false;
  if (indentOf(line) >= 4) return true;
  return lazy && !(startsBlock(line) || itemOf(line) || /-->|^\s*<\//.test(line));
}

// The citation of a footnote the file defines that starts at `index`, as `{ part, next }`,
// or null: a label no definition has stays the text it is.
function citedAt(text, index) {
  const cited = at(FOOTNOTE_REF, text, index);
  const note = cited ? file.notes.get(cited[1].toLowerCase()) : undefined;
  if (!note) return null;

  if (note.number === 0) {
    file.cited.push(note);
    note.number = file.cited.length;
  }

  note.refs += 1;

  return {
    part: { type: "footnote", number: note.number, ref: note.refs },
    next: index + cited[0].length,
  };
}

const FRONT_MATTER_KEY = /^[A-Za-z_][\w.-]*:(?:\s|$)/;
const FRONT_MATTER_ENTRY = /^([A-Za-z_][\w.-]*):[ \t]+(\S.*)$/;

// The YAML front matter a file starts with: the lines between a first line of `---` and the
// next of `---` or `...`, as `{ block, next }`, `next` the index of the first line after it,
// or null when the file starts with none. Lines of `key: value` are its `entries`; anything
// more (a list, a nested map, a block of text) is shown as it is written, as `text`. A file
// that starts with a rule has none: a blank line under the first `---`, or no line that
// names a key, and the lines are the document's; nor does a `---` inside fenced code close it.
function frontMatter(lines) {
  if (!/^---[ \t]*$/.test(lines[0]) || (lines[1] ?? "").trim() === "") return null;

  let end = -1;
  let fence = null;
  for (let index = 1; index < lines.length && end === -1; index += 1) {
    if (fence) {
      if (fence.close.test(lines[index])) fence = null;
    } else if (/^(?:---|\.\.\.)[ \t]*$/.test(lines[index])) end = index;
    else fence = fenceOpen(lines[index]);
  }

  if (end === -1) return null;

  const written = lines.slice(1, end);
  if (!written.some((line) => FRONT_MATTER_KEY.test(line))) return null;

  const entries = [];
  let plain = true;
  for (const line of written) {
    if (line.trim() === "" || /^\s*#/.test(line)) continue;

    const entry = line.match(FRONT_MATTER_ENTRY);
    // `key: |` and `key: >` start a block of text on the lines below.
    if (!entry || /^[|>][+-]?$/.test(entry[2].trim())) {
      plain = false;
      break;
    }

    const value = entry[2].trim();
    const quoted = value.match(/^(["'])(.*)\1$/);
    entries.push([entry[1], quoted ? quoted[2] : value]);
  }

  const block = plain
    ? { type: "frontmatter", entries }
    : { type: "frontmatter", text: written.join("\n").trim() };

  return { block, next: end + 1 };
}

// A paragraph's line as it is kept until the paragraph ends: a file's with the spaces at its
// end, which say whether the line breaks there.
const proseLine = (line) => (file ? line.trimStart() : line.trim());

// The lines of a file's paragraph as one text. A line that ends in two spaces or a backslash
// breaks there, and keeps them and its line break for `inline` to read as one; any other is
// joined to the next with a space.
function unwrapped(lines) {
  return lines
    .map((line, index) => {
      const bare = line.trimEnd();
      if (index === lines.length - 1) return bare;
      if (/(?:^|[^\\])(?:\\\\)*\\$/.test(bare)) return `${bare}\n`;

      return line.length - bare.length >= 2 ? `${bare}  \n` : `${bare} `;
    })
    .join("");
}

function blocksOf(inputLines, depth) {
  if (depth > MAX_DEPTH) {
    const rest = inputLines.join("\n").trim();

    return rest ? [{ type: "paragraph", inline: inline(rest) }] : [];
  }

  const lines = [...inputLines];
  const unclosedHtml = new Set();

  // Which line closes the `<details>` each line opens, found once for all of them and only
  // when one opens, and the closing lines none of them took (`free`, the next at `freeAt`);
  // `added` counts the lines put in since the start, and `addedAt` those before the pairs
  // were found, as every line still to come has moved down by that many.
  let pairs = null;
  let free = [];
  let freeAt = 0;
  let added = 0;
  let addedAt = 0;
  let addedLine = -1;
  // Puts what followed a block's closing tag on its line back as the line after `at`.
  const putBack = (at, text) => {
    if (!text?.trim()) return;

    lines.splice(at + 1, 0, text);
    added += 1;
    addedLine = at + 1;
  };
  const blocks = [];
  let paragraph = [];
  const flush = () => {
    if (paragraph.length > 0) {
      const text = file ? unwrapped(paragraph) : paragraph.join("\n");
      blocks.push({ type: "paragraph", inline: inline(text) });
    }
    paragraph = [];
  };
  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index];
    if (line === NOTE_GAP) {
      flush();
      continue;
    }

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

    const under = file && paragraph.length > 0 ? line.match(SETEXT) : null;
    if (under) {
      // Before a rule is looked for: `---` under a file's text is its heading's line.
      const level = under[1][0] === "=" ? 1 : 2;
      blocks.push({ type: "heading", level, inline: inline(unwrapped(paragraph)) });
      paragraph = [];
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

    if (RULE.test(line) || HTML_HR.test(line)) {
      flush();
      blocks.push({ type: "hr" });
      continue;
    }

    const opening = detailsOpening(line);
    if (opening) {
      let close = index;
      if (!opening.close) {
        if (!pairs) {
          ({ pairs, free } = detailsPairs(lines));
          addedAt = added;
          addedLine = -1;
        }

        const moved = added - addedAt;
        let found;
        if (index === addedLine) {
          // A line put back was no line when the pairs were found. Opened after the line it
          // came from (`from`, as the pairs count), it is closed by the first closing line
          // after that which no other took, as the others opened after it nest inside it.
          const from = index - moved;
          while (freeAt < free.length && free[freeAt] <= from) freeAt += 1;
          found = free[freeAt];
          if (found !== undefined) freeAt += 1;
        } else found = pairs.get(index - moved);
        close = found === undefined ? -1 : found + moved;
      }
      if (close !== -1) {
        flush();
        blocks.push(detailsBlock(lines, index, close, opening, depth));
        index = close;
        continue;
      }
    }

    if (HTML_HEADING_OPEN.test(line)) {
      const parsed = htmlHeadingBlock(lines, index, unclosedHtml);
      if (parsed) {
        flush();
        blocks.push(parsed.block);
        putBack(parsed.endIndex, parsed.trailing);
        index = parsed.endIndex;
        continue;
      }
    }

    if (HTML_PRE_OPEN.test(line)) {
      const parsed = htmlPreBlock(lines, index, unclosedHtml);
      if (parsed) {
        flush();
        blocks.push(parsed.block);
        putBack(parsed.endIndex, parsed.trailing);
        index = parsed.endIndex;
        continue;
      }
    }

    const htmlBlockOpen = line.match(HTML_BLOCK_OPEN);
    if (htmlBlockOpen) {
      const parsed = htmlContainerBlock(
        lines,
        index,
        htmlBlockOpen[1].toLowerCase(),
        parseHtmlAttrs(htmlBlockOpen[2] ?? ""),
        depth,
        unclosedHtml,
      );
      if (parsed) {
        flush();
        blocks.push(...parsed.blocks);
        putBack(parsed.endIndex, parsed.trailing);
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

        // Read before the rows, as it is written before them: a file's footnotes are
        // numbered in the order they are read.
        const header = headerCells.map(inline);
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

        blocks.push({ type: "table", align, header, rows });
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
      paragraph.push(proseLine(line));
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
        own.push(proseLine(line));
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

// ---- Safe HTML Block Helpers ----------------------------------------------------------------

function decodeEntities(raw) {
  return raw.replace(/&(#\d{1,7}|#x[0-9a-f]{1,6}|[a-z]{2,6});/gi, (whole, name) => {
    const lower = name.toLowerCase();
    if (lower.startsWith("#")) {
      const code = lower[1] === "x" ? parseInt(lower.slice(2), 16) : Number(lower.slice(1));
      return code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : whole;
    }
    return Object.hasOwn(ENTITIES, lower) ? ENTITIES[lower] : whole;
  });
}

// Parses HTML tag attributes into a lowercase-keyed map. Only safe semantic attributes are read
// by callers; raw attributes are never attached to DOM elements.
function parseHtmlAttrs(raw) {
  const attrs = {};
  const re = /([a-z][a-z0-9_-]*)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/gi;
  let m;
  while ((m = re.exec(raw)) !== null) {
    const key = m[1].toLowerCase();
    const val = m[2] ?? m[3] ?? m[4] ?? "";
    attrs[key] = decodeEntities(val);
  }

  return attrs;
}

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

function htmlHeadingBlock(lines, startIndex, unclosedHtml) {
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

function htmlPreBlock(lines, startIndex, unclosedHtml) {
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

function htmlListBlock(tag, attrs, inner, depth) {
  const ordered = tag === "ol";
  const startNum = Number(attrs.start);
  const items = extractDirectTags(inner, "li").map((li) => {
    const rawLines = li.inner.trim().split("\n");
    return { task: null, blocks: blocksOf(rawLines, depth + 1) };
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

function htmlContainerBlock(lines, startIndex, tag, attrs, depth, unclosedHtml) {
  const collected = collectHtmlTag(lines, startIndex, tag, unclosedHtml);
  if (!collected) return null;

  if (tag === "blockquote") {
    return {
      endIndex: collected.endIndex,
      trailing: collected.trailing,
      blocks: [{ type: "quote", blocks: blocksOf(collected.inner.trim().split("\n"), depth + 1) }],
    };
  }

  if (tag === "ul" || tag === "ol") {
    const list = htmlListBlock(tag, attrs, collected.inner, depth);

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
    blocks: blocksOf(innerLines, depth + 1),
  };
}

// Where the first tag `pattern` matches starts and ends in `text` from `from` on, as
// `{ index, end }`, or null. A tag inside a code span is the code it is, and an escaped `<`
// starts none.
function tagOutsideCode(text, pattern, from) {
  let index = from;
  while (index < text.length) {
    const ch = text[index];
    if (ch === "\\") {
      index += 2;
    } else if (ch === "`") {
      const run = runOf(text, index);
      index = codeSpan(text, index + run, run)?.next ?? index + run;
    } else {
      const match = ch === "<" ? at(pattern, text, index) : null;
      if (match) return { index, end: index + match[0].length };
      index += 1;
    }
  }
  return null;
}

// How `line` opens a `<details>`, as `{ open, from, close }`, or null when it opens none:
// `from` is where what it holds starts, and `close` where its closing tag is when that ends
// this same line (`<details><summary>One</summary>text</details>`), else null. A line that
// goes on after a closing tag is a sentence about the tags.
function detailsOpening(line) {
  const match = line.match(DETAILS_OPEN);
  if (!match) return null;

  const from = match[1].length;
  const close = tagOutsideCode(line, DETAILS_CLOSE_TAG, from);
  if (close && line.slice(close.end).trim() !== "") return null;

  return { open: Object.hasOwn(parseHtmlAttrs(match[2] ?? ""), "open"), from, close };
}

// The line that closes the `<details>` each line of `lines` opens, by the opening line's
// index (`pairs`): a closing tag alone on its line closes the last one still open; and the
// closing lines with none open (`free`), in order. Read in one pass, so a text of many that
// never close is not searched again for each. Fenced code holds no tags.
function detailsPairs(lines) {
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
function detailsBlock(lines, start, close, opening, depth) {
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
    blocks: blocksOf(body.split("\n"), depth + 1),
  };
}

// Where a reply still streaming has settled: the end of the last blank line outside fenced
// code, `<details>` and comments whose next line starts a block of its own. What is before it
const STREAM_HTML_OPEN =
  /<(details|pre|blockquote|ul|ol|table|div|section|article|header|footer|aside|main|nav|center|figure|figcaption|p|h[1-6])(?:\s+[^>]*)?>/gi;
const STREAM_HTML_CLOSE =
  /<\/(details|pre|blockquote|ul|ol|table|div|section|article|header|footer|aside|main|nav|center|figure|figcaption|p|h[1-6])\s*>/gi;

// An index into `text` where a block has ended and the next is independent of it: every block
// before it reads the same whatever comes after, so `fillMarkdown` parses an append-only reply
// from there on and not from its first character.
export function stableMarkdownBoundary(text) {
  const lines = text.split("\n");
  let fence = null;
  let htmlDepth = 0;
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
      } else {
        const opens = line.match(STREAM_HTML_OPEN)?.length ?? 0;
        const closes = line.match(STREAM_HTML_CLOSE)?.length ?? 0;
        htmlDepth = Math.max(0, htmlDepth + opens - closes);
      }
    }

    const nextOffset = offset + line.length + 1;

    // Only after a blank line whose next line is whole (`i + 2 < lines.length`) and starts
    // an independent block: a list's next item (`"2"` then `". item"`), what is indented
    // under an item, a quote, a table or `</details>` stay with what is above them.
    const settled = !fence && !comment && htmlDepth === 0;
    if (settled && line.trim() === "" && i + 2 < lines.length) {
      const next = lines[i + 1];
      const nextTrimmed = next.trim();
      if (
        nextTrimmed &&
        !/^\s/.test(next) &&
        !/^([-*+]|\d+[.)])\s/.test(nextTrimmed) &&
        !nextTrimmed.startsWith(">") &&
        !nextTrimmed.includes("|") &&
        !nextTrimmed.startsWith("</")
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
const SAFE_INLINE_MAP = {
  b: "strong",
  strong: "strong",
  i: "em",
  em: "em",
  s: "del",
  del: "del",
  strike: "del",
  u: "u",
  ins: "ins",
  mark: "mark",
  sub: "sub",
  sup: "sup",
  kbd: "kbd",
  span: "span",
  small: "span",
};
const INLINE_HTML_OPEN =
  /<(a|img|code|b|strong|i|em|s|del|strike|u|ins|mark|sub|sup|kbd|span|small)(?:\s+([^>]*?))?(\/?)>/iy;

// Matches a safe inline HTML tag starting at `index` in `text`. Returns `{ part, next }` or
// null when unclosed or unsupported (leaving generics like `Vec<T>` or `<script>` as literal
// escaped text).
function inlineHtmlAt(text, index, { depth, inLink, unclosed }) {
  const open = at(INLINE_HTML_OPEN, text, index);
  if (!open) return null;

  const tag = open[1].toLowerCase();
  const attrs = parseHtmlAttrs(open[2] ?? "");
  const selfClosing = open[3] === "/";
  const afterOpen = index + open[0].length;

  if (tag === "img") {
    const src = attrs.src?.trim() ?? "";
    if (file && src && !isWeb(src)) {
      const part = { type: "image", href: src, alt: attrs.alt?.trim() ?? "" };
      for (const side of ["width", "height"]) {
        if (/^[1-9]\d{0,3}$/.test(attrs[side] ?? "")) part[side] = Number(attrs[side]);
      }

      return { part, next: afterOpen };
    }

    if (inLink) return null;

    const alt = attrs.alt?.trim() || "image";
    if (!isWeb(src)) return null;

    return {
      part: { type: "link", href: src, parts: [{ type: "text", text: alt }] },
      next: afterOpen,
    };
  }

  if (selfClosing) return null;
  if (tag === "a" && inLink) return null;

  const unclosedKey = `<${tag}>`;
  if (unclosed.has(unclosedKey)) return null;

  // Find the matching balanced closing `</tag>`.
  const openRe = new RegExp(`<${tag}(?:\\s+[^>]*)?>`, "gi");
  const closeRe = new RegExp(`</${tag}\\s*>`, "gi");
  let nested = 1;
  let scan = afterOpen;
  let closeStart = -1;
  let closeEnd = -1;
  while (scan < text.length && nested > 0) {
    openRe.lastIndex = scan;
    closeRe.lastIndex = scan;
    const nextOpen = openRe.exec(text);
    const nextClose = closeRe.exec(text);
    if (!nextClose) {
      unclosed.add(unclosedKey);

      return null;
    }

    if (nextOpen && nextOpen.index < nextClose.index) {
      nested += 1;
      scan = nextOpen.index + nextOpen[0].length;
    } else {
      nested -= 1;
      if (nested === 0) {
        closeStart = nextClose.index;
        closeEnd = nextClose.index + nextClose[0].length;
      }
      scan = nextClose.index + nextClose[0].length;
    }
  }

  if (closeStart === -1) {
    unclosed.add(unclosedKey);

    return null;
  }

  const inner = text.slice(afterOpen, closeStart);

  if (tag === "code") {
    return { part: { type: "code", text: decodeEntities(inner) }, next: closeEnd };
  }

  if (tag === "a") {
    const href = attrs.href?.trim() ?? "";
    const parts = inner
      ? inline(inner, { depth: depth + 1, inLink: true })
      : [{ type: "text", text: href }];

    return {
      part: { type: isWeb(href) ? "link" : "ref", href, parts },
      next: closeEnd,
    };
  }

  const mapped = SAFE_INLINE_MAP[tag];
  if (!mapped) return null;

  return {
    part: { type: mapped, parts: inline(inner, { depth: depth + 1, inLink }) },
    next: closeEnd,
  };
}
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
export function inline(text, { depth = 0, inLink = false } = {}) {
  if (depth >= MAX_DEPTH) return text ? [{ type: "text", text }] : [];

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
      // A file's is the only line break left in its paragraph, and is drawn as one.
      if (file) {
        push({ type: "br" });
        index += 2;
      } else index += 1;
    } else if (ch === "`") {
      const run = runOf(text, index);
      const span = unclosed.has(`\`${run}`) ? null : codeSpan(text, index + run, run);
      if (span) {
        // A line that ends inside code ends in a space, whatever a file's line ended with.
        const written = text.slice(index + run, span.end);
        let code = file ? written.replace(/ *\n/g, " ") : written.replaceAll("\n", " ");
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
      const link = !inLink ? at(AUTOLINK, text, index) : null;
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
        const html = inlineHtmlAt(text, index, { depth, inLink, unclosed });
        if (html) {
          push(html.part);
          index = html.next;
        } else {
          plain += ch;
          index += 1;
        }
      }
    } else if (file && inLink && text.startsWith("[^", index)) {
      // A footnote cited in a link's label is cited all the same, and its note listed.
      const cited = citedAt(text, index);
      if (cited) push(cited.part);
      else plain += ch;
      index = cited ? cited.next : index + 1;
    } else if (ch === "!" && text[index + 1] === "[" && inLink) {
      // An image in a link's label, as a badge is written: what it says, and in a file the
      // image itself. The link around it is what a click follows.
      const link = linkAt(text, index + 1);
      if (link) {
        const alt = link.label || "image";
        if (file && !isWeb(link.href)) push({ type: "image", href: link.href, alt });
        else plain += alt;
        index = link.next;
      } else {
        plain += ch;
        index += 1;
      }
    } else if (!inLink && (ch === "[" || (ch === "!" && text[index + 1] === "["))) {
      const image = ch === "!";
      const open = image ? index + 1 : index;
      const cited = file && text[index + 1] === "^" ? citedAt(text, index) : null;
      const link = cited || open < noLabelBefore ? null : linkAt(text, open);
      if (link === false) {
        const lineEnd = text.indexOf("\n", open);
        noLabelBefore = lineEnd === -1 ? text.length : lineEnd;
      }

      if (cited) {
        push(cited.part);
        index = cited.next;
      } else if (link && image && file && !isWeb(link.href)) {
        push({ type: "image", href: link.href, alt: link.label });
        index = link.next;
      } else if (link) {
        const label = image
          ? [{ type: "text", text: link.label || "image" }]
          : link.label
            ? inline(link.label, { depth: depth + 1, inLink: true })
            : [{ type: "text", text: link.href }];
        push({ type: isWeb(link.href) ? "link" : "ref", href: link.href, parts: label });
        index = link.next;
      } else {
        plain += ch;
        index += 1;
      }
    } else if (!inLink && (ch === "h" || ch === "H") && !WORD.test(text[index - 1] ?? "")) {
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

        const inner = inline(text.slice(open + size, close), { depth: depth + 1, inLink });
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
        push({
          type: "del",
          parts: inline(text.slice(index + 2, close), { depth: depth + 1, inLink }),
        });
        index = close + 2;
      } else {
        if (close === -1) unclosed.add("~");
        plain += "~~";
        index += 2;
      }
    } else if (file && ch === "\n" && plain.endsWith("  ")) {
      // A file's line that ended in two spaces: a break, as the backslash above is.
      plain = plain.trimEnd();
      push({ type: "br" });
      index += 1;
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

// The plain text of inline `parts` with formatting marks stripped.
export function inlinePlainText(parts) {
  let out = "";
  for (const part of parts) {
    if (part.type === "br") out += " ";
    else if (part.type === "image") out += part.alt;
    else if (part.text !== undefined) out += part.text;
    else if (part.parts) out += inlinePlainText(part.parts);
  }
  return out;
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
