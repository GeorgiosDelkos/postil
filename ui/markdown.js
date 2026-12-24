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

import {
  file,
  footnotes,
  frontMatter,
  proseLine,
  readingFile,
  unwrapped,
} from "./markdown-file.js";
import {
  detailsBlock,
  detailsPairs,
  htmlContainerBlock,
  htmlHeadingBlock,
  htmlPreBlock,
} from "./markdown-html.js";
import { MAX_DEPTH, inline } from "./markdown-inline.js";
import {
  COMMENT_OPEN,
  HEADING,
  HTML_BLOCK_OPEN,
  HTML_HEADING_OPEN,
  HTML_HR,
  HTML_PRE_OPEN,
  NOTE_GAP,
  QUOTE,
  RULE,
  detailsOpening,
  fenceOpen,
  indentOf,
  itemOf,
  outdent,
  startsBlock,
} from "./markdown-lines.js";
import { parseHtmlAttrs } from "./markdown-text.js";

// The line under a file's paragraph that makes it a heading: of `=` a first level, of `-` a
// second.
const SETEXT = /^ {0,3}(=+|-+)[ \t]*$/;
// GitHub's five standard alerts (NOTE, TIP, IMPORTANT, WARNING, CAUTION) plus Postil's INFO
// extension.
const ALERT = /^\[!(NOTE|INFO|TIP|IMPORTANT|WARNING|CAUTION)\]\s*$/i;
const TASK = /^\[([ xX])\]\s+(.*)$/;
// The agent's text as blocks of Markdown: fenced code, GFM tables, headings, nested lists
// (with task boxes), blockquotes (with GitHub alerts), collapsible `<details>`, horizontal
// rules and paragraphs. HTML comments are left out, as GitHub leaves them out. `document` is
// for the text of a Markdown file (the code pane), and not for what an agent replied.
export function markdownBlocks(text, { document = false } = {}) {
  const lines = text.replace(/\r\n?/g, "\n").split("\n");
  if (!document) return blocksOf(lines, 0);

  const front = frontMatter(lines);
  const { rest, notes } = footnotes(front ? lines.slice(front.next) : lines);

  return readingFile(notes, () => {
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
  });
}

function blocksOf(inputLines, depth) {
  if (depth > MAX_DEPTH) {
    const rest = inputLines.join("\n").trim();

    return rest ? [{ type: "paragraph", inline: inline(rest) }] : [];
  }

  const within = (inner) => blocksOf(inner, depth + 1);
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
        blocks.push(detailsBlock(lines, index, close, opening, within));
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
        within,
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
