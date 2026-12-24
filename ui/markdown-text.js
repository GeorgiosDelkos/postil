// The small readers of a Markdown text that its blocks and its inline parts share: code spans,
// entities, and the tags of the safe HTML subset. No text is ever parsed as HTML.

export const ENTITIES = {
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

export function at(pattern, text, index) {
  pattern.lastIndex = index;
  return pattern.exec(text);
}

export function runOf(text, index) {
  let end = index + 1;
  while (text[end] === text[index]) end += 1;
  return end - index;
}

// The index just past the code span whose opening run of `size` backticks ends at `from`,
// and where its text ends, or null when no run of that size closes it.
export function codeSpan(text, from, size) {
  for (let index = text.indexOf("`", from); index !== -1; index = text.indexOf("`", index)) {
    const run = runOf(text, index);
    if (run === size) return { end: index, next: index + run };
    index += run;
  }
  return null;
}

export function decodeEntities(raw) {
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
export function parseHtmlAttrs(raw) {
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

// Where the first tag `pattern` matches starts and ends in `text` from `from` on, as
// `{ index, end }`, or null. A tag inside a code span is the code it is, and an escaped `<`
// starts none.
export function tagOutsideCode(text, pattern, from) {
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
