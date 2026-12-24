// The inline parts of a line of Markdown (markdown.js says which), read from its text.

import { citedAt, file } from "./markdown-file.js";
import { ENTITIES, at, codeSpan, decodeEntities, parseHtmlAttrs, runOf } from "./markdown-text.js";

// The deepest a list or a quote nests before what is inside is read as one paragraph: text
// someone else wrote must not be able to exhaust the stack.
export const MAX_DEPTH = 12;

const ENTITY = /&(#\d{1,7}|#x[0-9a-f]{1,6}|[a-z]{2,6});/iy;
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
