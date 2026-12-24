// The inline parts of a line of Markdown (markdown.js says which), read from its text.

import { citedAt, file } from "./markdown-file.js";
import {
  at,
  closingTag,
  codeSpan,
  decodeEntities,
  parseHtmlAttrs,
  runOf,
} from "./markdown-text.js";

// The deepest a list or a quote nests before what is inside is read as one paragraph, and the
// deepest marks nest before what is inside is plain text: text someone else wrote must not be
// able to exhaust the stack.
export const MAX_DEPTH = 12;

const ENTITY = /&(?:#\d{1,7}|#x[0-9a-f]{1,6}|[a-z]{2,6});/iy;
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
function inlineHtmlAt(scan, index) {
  const { text, depth, inLink, unclosed } = scan;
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

    if (inLink || !isWeb(src)) return null;

    const alt = attrs.alt?.trim() || "image";

    return { part: linkPart(src, [{ type: "text", text: alt }]), next: afterOpen };
  }

  if (selfClosing || (tag === "a" && inLink)) return null;

  const unclosedKey = `<${tag}>`;
  if (unclosed.has(unclosedKey)) return null;

  const close = closingTag(text, tag, afterOpen);
  if (!close) {
    unclosed.add(unclosedKey);

    return null;
  }

  const inner = text.slice(afterOpen, close.index);

  if (tag === "code") {
    return { part: { type: "code", text: decodeEntities(inner) }, next: close.end };
  }

  if (tag === "a") {
    const href = attrs.href?.trim() ?? "";
    const parts = inner
      ? inline(inner, { depth: depth + 1, inLink: true })
      : [{ type: "text", text: href }];

    return { part: linkPart(href, parts), next: close.end };
  }

  return {
    part: { type: SAFE_INLINE_MAP[tag], parts: inline(inner, { depth: depth + 1, inLink }) },
    next: close.end,
  };
}

// One character or one parenthesized group at a time: a run of characters under the outer
// repeat backtracks without end on a link not yet closed, which every streamed reply holds
// for a moment, and froze the page for a URL of 40 characters.
const DESTINATION =
  /\(\s*(<[^<>\n]*>|(?:[^\s()]|\([^\s()]*\))*)(?:\s+(?:"[^"\n]*"|'[^'\n]*'))?\s*\)/y;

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

  // What the readers below share. `unclosed` holds the marks no later run closes, so a line of
  // unclosed ones is not searched again for each, and before `noLabelBefore` the line holds no
  // `]`, so a line of unclosed `[` is scanned once.
  const scan = { text, depth, inLink, unclosed: new Set(), noLabelBefore: 0 };
  const parts = [];
  let plain = "";
  const push = (part) => {
    if (plain) parts.push({ type: "text", text: plain });
    plain = "";
    if (part) parts.push(part);
  };
  let index = 0;
  while (index < text.length) {
    const ch = text[index];
    if (file && ch === "\n" && plain.endsWith("  ")) {
      // A file's line that ended in two spaces: a break, as a backslash before it is.
      plain = plain.trimEnd();
      push({ type: "br" });
      index += 1;
      continue;
    }

    const read = READERS[ch]?.(scan, index);
    plain += read ? (read.text ?? "") : ch;
    if (read?.part) push(read.part);
    index = read ? read.next : index + 1;
  }

  push(null);

  return parts;
}

// What starts at `index` of the text, by its first character: `{ text, part, next }`, the plain
// text it is or has before its `part`, either left out when there is none, and the index after
// it; or null when the character is only itself.
const READERS = {
  "\\": escapeAt,
  "`": codeAt,
  "<": angleAt,
  "[": bracketAt,
  "!": imageAt,
  h: addressAt,
  H: addressAt,
  "*": emphasisAt,
  _: emphasisAt,
  "~": strikeAt,
  "&": entityAt,
};

function escapeAt({ text }, index) {
  const next = text[index + 1];
  if (next === undefined) return null;
  if (ESCAPABLE.test(next)) return { text: next, next: index + 2 };
  if (next !== "\n") return null;

  // A hard break: the line break itself is kept (the views draw them), the mark is not. A
  // file's is the only line break left in its paragraph, and is drawn as one.
  return file ? { part: { type: "br" }, next: index + 2 } : { next: index + 1 };
}

function codeAt({ text, unclosed }, index) {
  const run = runOf(text, index);
  const from = index + run;
  const span = unclosed.has(`\`${run}`) ? null : codeSpan(text, from, run);
  if (!span) {
    unclosed.add(`\`${run}`);

    return { text: text.slice(index, from), next: from };
  }

  // A line that ends inside code ends in a space, whatever a file's line ended with.
  const code = text.slice(from, span.end).replace(file ? / *\n/g : /\n/g, " ");
  const padded = code.startsWith(" ") && code.endsWith(" ") && code.trim() !== "";

  return { part: { type: "code", text: padded ? code.slice(1, -1) : code }, next: span.next };
}

function angleAt(scan, index) {
  const { text, inLink } = scan;
  const link = inLink ? null : at(AUTOLINK, text, index);
  if (link) return { part: webLink(link[1]), next: index + link[0].length };
  if (at(BREAK, text, index)) return { part: { type: "br" }, next: BREAK.lastIndex };
  if (text.startsWith("<!--", index)) {
    const end = text.indexOf("-->", index + 4);

    return { next: end === -1 ? text.length : end + 3 };
  }

  return inlineHtmlAt(scan, index);
}

// A footnote's citation, also one in a link's label, or a link.
function bracketAt(scan, index) {
  const { text, depth, inLink } = scan;
  const cited = file && text[index + 1] === "^" ? citedAt(text, index) : null;
  if (cited || inLink) return cited;

  const link = labelledAt(scan, index);
  if (!link) return null;

  const { label, href, next } = link;
  const parts = label
    ? inline(label, { depth: depth + 1, inLink: true })
    : [{ type: "text", text: href }];

  return { part: linkPart(href, parts), next };
}

function imageAt(scan, index) {
  const { text, inLink } = scan;
  if (text[index + 1] !== "[") return null;

  const link = inLink ? linkAt(text, index + 1) : labelledAt(scan, index + 1);
  if (!link) return null;

  const { label, href, next } = link;
  const said = label || "image";
  if (file && !isWeb(href)) {
    return { part: { type: "image", href, alt: inLink ? said : label }, next };
  }

  // An image in a link's label, as a badge is written, is what it says: the link around it is
  // what a click follows.
  if (inLink) return { text: said, next };

  return { part: linkPart(href, [{ type: "text", text: said }]), next };
}

// The link whose label opens at `open` (`linkAt`), or null.
function labelledAt(scan, open) {
  if (open < scan.noLabelBefore) return null;

  const link = linkAt(scan.text, open);
  if (link === false) {
    const lineEnd = scan.text.indexOf("\n", open);
    scan.noLabelBefore = lineEnd === -1 ? scan.text.length : lineEnd;
  }

  return link || null;
}

const linkPart = (href, parts) => ({ type: isWeb(href) ? "link" : "ref", href, parts });
const webLink = (href) => ({ type: "link", href, parts: [{ type: "text", text: href }] });

// A bare address.
function addressAt({ text, inLink }, index) {
  if (inLink || WORD.test(text[index - 1] ?? "")) return null;

  const url = trimUrl(at(BARE_URL, text, index)?.[0] ?? "");

  return url.length > "https://".length ? { part: webLink(url), next: index + url.length } : null;
}

function emphasisAt({ text, depth, inLink, unclosed }, index) {
  const mark = text[index];
  const run = runOf(text, index);
  const end = index + run;

  // `__init__` is a name far more often than bold, which agents write with stars.
  const most = mark === "*" ? Math.min(run, 3) : run === 1 ? 1 : 0;
  for (let size = most; size >= 1; size -= 1) {
    if (unclosed.has(mark + size) || !flanking(text, end - size, size).opens) continue;

    const close = closer(text, end, mark, size);
    if (close === -1) {
      unclosed.add(mark + size);
      continue;
    }

    const inner = inline(text.slice(end, close), { depth: depth + 1, inLink });
    const em = size === 2 ? inner : [{ type: "em", parts: inner }];
    const part = size === 1 ? em[0] : { type: "strong", parts: em };

    return { text: mark.repeat(run - size), part, next: close + size };
  }

  return { text: text.slice(index, end), next: end };
}

function strikeAt({ text, depth, inLink, unclosed }, index) {
  if (text[index + 1] !== "~" || isSpace(text[index + 2])) return null;

  const close = unclosed.has("~") ? -1 : text.indexOf("~~", index + 3);
  if (close === -1) unclosed.add("~");
  if (close === -1 || isSpace(text[close - 1])) return { text: "~~", next: index + 2 };

  const parts = inline(text.slice(index + 2, close), { depth: depth + 1, inLink });

  return { part: { type: "del", parts }, next: close + 2 };
}

function entityAt({ text }, index) {
  const entity = at(ENTITY, text, index)?.[0];

  return entity ? { text: decodeEntities(entity), next: index + entity.length } : null;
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
