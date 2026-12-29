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
import { detailsBlock, detailsCloser, htmlBlock } from "./markdown-html.js";
import { MAX_DEPTH, inline } from "./markdown-inline.js";
import {
  COMMENT_OPEN,
  HEADING,
  HTML_HR,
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

  const details = detailsCloser(lines);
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
      let end = index + 1;
      while (end < lines.length && !fence.close.test(lines[end])) end += 1;
      const code = lines.slice(index + 1, end).map((each) => outdent(each, fence.indent));
      blocks.push({ type: "code", lang: fence.lang, text: code.join("\n") });
      index = end;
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
    const close = opening && (opening.close ? index : details.closing(index));
    if (opening && close !== undefined) {
      flush();
      blocks.push(detailsBlock(lines, index, close, opening, within));
      index = close;
      continue;
    }

    const html = htmlBlock(lines, index, within, unclosedHtml);
    if (html) {
      flush();
      blocks.push(...html.blocks());
      index = html.end;
      if (html.trailing.trim()) {
        // What follows the closing tag on its line is a line of its own, read next in that one's
        // place: put in after it, it would move every line to come, for each such tag.
        lines[index] = html.trailing;
        details.cut(index);
        index -= 1;
      }

      continue;
    }

    const align = tableAlign(line, lines[index + 1]);
    if (align) {
      flush();
      const table = tableBlock(lines, index, align);
      blocks.push(table.block);
      index = table.end;
      continue;
    }

    if (QUOTE.test(line)) {
      flush();
      const quote = quoteBlock(lines, index, within);
      blocks.push(quote.block);
      index = quote.end;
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
      const list = listBlock(lines, index, item, within);
      blocks.push(list.block);
      index = list.end;
      continue;
    }

    if (line.trim() === "") {
      flush();
    } else if (paragraph.length === 0 && indentOf(line) >= 4) {
      const code = indentedCode(lines, index);
      blocks.push(code.block);
      index = code.end;
    } else {
      paragraph.push(proseLine(line));
    }
  }

  flush();

  return blocks;
}

// The code whose lines from `lines[start]` on are indented by four, with its own indentation
// kept, to the first line that is not, and the index of its last line. Blank lines inside it are
// part of it.
function indentedCode(lines, start) {
  let end = start;
  for (let at = start; at < lines.length; at += 1) {
    if (indentOf(lines[at]) >= 4 && lines[at].trim() !== "") end = at;
    else if (lines[at].trim() !== "") break;
  }

  const code = lines
    .slice(start, end + 1)
    .map((line) => (line.trim() === "" ? "" : outdent(line, 4)));

  return { block: { type: "code", lang: "", text: code.join("\n") }, end };
}

// The quote that starts at `lines[start]`, and the index of its last line.
function quoteBlock(lines, start, within) {
  const quoted = [];
  let end = start;
  for (; end < lines.length; end += 1) {
    const line = lines[end];
    const marked = line.match(QUOTE);

    // A line with no mark carries on the quote's paragraph, as it does on GitHub.
    const carriesOn = () =>
      line.trim() !== "" && quoted.at(-1).trim() !== "" && !startsBlock(line) && !itemOf(line);
    if (!marked && !carriesOn()) break;

    quoted.push(marked ? marked[1] : line);
  }

  const alert = quoted[0].match(ALERT);
  const block = { type: "quote", blocks: within(alert ? quoted.slice(1) : quoted) };
  if (alert) block.alert = alert[1].toLowerCase();

  return { block, end: end - 1 };
}

// The list that starts at `lines[start]`, whose first item is `first`, and the index of its last
// line. An item takes the lines indented past its marker (its other paragraphs, its code, the
// lists inside it), and an unindented line that carries on its paragraph. Agents indent by two
// as often as by the marker's width, so any indent past the marker counts.
function listBlock(lines, start, first, within) {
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
    const blocks = within(own);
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

  return { block, end: index - 1 };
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

// The columns' alignment of the table `line` is the header of, when `under` separates it from
// the rows with as many cells, else null.
function tableAlign(line, under) {
  if (!line.includes("|") || !under?.includes("|")) return null;

  const cells = splitTableRow(under);
  if (!cells.every((cell) => /^:?-+:?$/.test(cell))) return null;

  return cells.length === splitTableRow(line).length ? cells.map(tableCellAlign) : null;
}

// The table whose header is `lines[start]`, and the index of its last line. Its cells are read
// in the order they are written: a file's footnotes are numbered as they are read.
function tableBlock(lines, start, align) {
  const header = splitTableRow(lines[start]).map((cell) => inline(cell));
  const rows = [];
  let end = start + 1;
  for (; end + 1 < lines.length; end += 1) {
    const line = lines[end + 1];
    if (!line.includes("|") || startsBlock(line)) break;

    const cells = splitTableRow(line);
    rows.push(align.map((_, column) => inline(cells[column] ?? "")));
  }

  return { block: { type: "table", align, header, rows }, end };
}

function tableCellAlign(cell) {
  const left = cell.startsWith(":");
  const right = cell.endsWith(":");
  if (left && right) return "center";
  if (right) return "right";
  if (left) return "left";

  return null;
}
