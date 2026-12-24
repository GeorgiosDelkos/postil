// How far a reply that still streams can be read once and for all.

import { COMMENT_OPEN, fenceOpen } from "./markdown-lines.js";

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
