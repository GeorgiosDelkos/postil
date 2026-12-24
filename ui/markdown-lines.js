// What a line of Markdown is: a fence, a rule, an item, the start of a block.

import { parseHtmlAttrs, tagOutsideCode } from "./markdown-text.js";

const FENCE = /^\s*(`{3,}|~{3,})\s*([^\s`]*)([^\n]*)$/;
export const RULE = /^\s*([-*_])(?:[ \t]*\1){2,}[ \t]*$/;
export const HEADING = /^ {0,3}(#{1,6})[ \t]+(.*?)(?:[ \t]+#+)?[ \t]*$/;
export const QUOTE = /^\s*>[ \t]?(.*)$/;
// An item's marker, then its text. The text may be yet to come (`- `, `2.`), as it is for a
// moment in every list that streams; a number alone on its line is an item only when it is
// short, so a sentence that ends `in\n2024.` stays one.
const ITEM = /^(\s*)([-*+]|(\d{1,9})[.)])(?:(\s+)(\S.*))?\s*$/;
// A `<details>` opens as GitHub's own forms write it: its tag at the start of a line, with
// nothing after it or its `<summary>`. A sentence that starts with the word (`<details>
// blocks are folded`) opens none.
const DETAILS_OPEN = /^(\s*<details(?:\s+([^>]*))?>)\s*(?:$|<summary[\s>])/i;
export const DETAILS_CLOSE = /^\s*<\/details>\s*$/i;
const DETAILS_CLOSE_TAG = /<\/details\s*>/iy;
export const HTML_HR = /^\s*<hr(?:\s+[^>]*)?\s*\/?>\s*$/i;
export const HTML_PRE_OPEN = /^\s*<pre(?:\s+[^>]*)?>/i;
export const HTML_BLOCK_OPEN =
  /^\s*<(h[1-6]|pre|blockquote|ul|ol|table|p|div|section|article|header|footer|center|figure|figcaption)(?:\s+([^>]*))?>/i;
export const COMMENT_OPEN = /^\s*<!--/;

// The opening fence `line` is, as `{ close, lang, indent }`, or null. A backtick fence's
// info string holds no backtick: "```code```" on one line is a code span.
export function fenceOpen(line) {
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

// A reader of lines, given each in turn, that says whether it belongs to fenced code: its
// opening and its closing fence do.
export function fenceReader() {
  let fence = null;

  return (line) => {
    if (fence) {
      if (fence.close.test(line)) fence = null;

      return true;
    }

    fence = fenceOpen(line);

    return fence !== null;
  };
}

// The columns of white space `line` starts with, a tab counting four.
export function indentOf(line) {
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
export function outdent(line, columns) {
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

export function itemOf(line) {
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
export const NOTE_GAP = "\u0000";

// Whether `line` starts a block of its own, and so cannot carry on the paragraph above it.
export function startsBlock(line) {
  return (
    line === NOTE_GAP ||
    fenceOpen(line) !== null ||
    RULE.test(line) ||
    HEADING.test(line) ||
    QUOTE.test(line) ||
    detailsOpening(line) !== null ||
    DETAILS_CLOSE.test(line) ||
    HTML_HR.test(line) ||
    HTML_BLOCK_OPEN.test(line) ||
    COMMENT_OPEN.test(line)
  );
}

// How `line` opens a `<details>`, as `{ open, from, close }`, or null when it opens none:
// `from` is where what it holds starts, and `close` where its closing tag is when that ends
// this same line (`<details><summary>One</summary>text</details>`), else null. A line that
// goes on after a closing tag is a sentence about the tags.
export function detailsOpening(line) {
  const match = line.match(DETAILS_OPEN);
  if (!match) return null;

  const from = match[1].length;
  const close = tagOutsideCode(line, DETAILS_CLOSE_TAG, from);
  if (close && line.slice(close.end).trim() !== "") return null;

  return { open: Object.hasOwn(parseHtmlAttrs(match[2] ?? ""), "open"), from, close };
}
