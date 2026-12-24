// What only a Markdown file has, and a reply has not: footnotes, front matter, and line breaks
// that are spaces.

import {
  COMMENT_OPEN,
  HTML_PRE_OPEN,
  NOTE_GAP,
  fenceOpen,
  indentOf,
  itemOf,
  outdent,
  startsBlock,
} from "./markdown-lines.js";
import { at } from "./markdown-text.js";

// What the parse of a Markdown file holds while it runs, and null while a reply is read. A
// file is read as CommonMark reads one, where a reply is read as agents write them: a line
// break inside a file's paragraph is a space, and one inside a reply's is kept. `notes` are
// the file's footnotes by their labels, each `{ lines, number, refs }`, and `cited` those the
// text has cited so far, in order: `number` is a note's place among them, from 1.
export let file = null;

// Reads a file whose footnotes are `notes` with `read`, which `file` is for meanwhile.
export function readingFile(notes, read) {
  file = { notes, cited: [] };
  try {
    return read();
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
export function footnotes(lines) {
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
export function citedAt(text, index) {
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
export function frontMatter(lines) {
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
export const proseLine = (line) => (file ? line.trimStart() : line.trim());

// The lines of a file's paragraph as one text. A line that ends in two spaces or a backslash
// breaks there, and keeps them and its line break for `inline` to read as one; any other is
// joined to the next with a space.
export function unwrapped(lines) {
  return lines
    .map((line, index) => {
      const bare = line.trimEnd();
      if (index === lines.length - 1) return bare;
      if (/(?:^|[^\\])(?:\\\\)*\\$/.test(bare)) return `${bare}\n`;

      return line.length - bare.length >= 2 ? `${bare}  \n` : `${bare} `;
    })
    .join("");
}
