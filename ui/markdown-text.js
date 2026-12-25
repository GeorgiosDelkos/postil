// The small readers of a Markdown text that its blocks and its inline parts share: code spans,
// entities, and the tags of the safe HTML subset. No text is ever parsed as HTML.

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
  const pattern = /([a-z][a-z0-9_-]*)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/gi;
  for (const [, name, double, single, bare] of raw.matchAll(pattern)) {
    attrs[name.toLowerCase()] = decodeEntities(double ?? single ?? bare ?? "");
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

// The closing `</tag>` that balances an opening one that ends at `from` in `text`, as
// `{ index, end }`, or null when none does.
export function closingTag(text, tag, from) {
  const openRe = new RegExp(`<${tag}(?:\\s+[^>]*)?>`, "gi");
  const closeRe = new RegExp(`</${tag}\\s*>`, "gi");
  let open = at(openRe, text, from);
  let close = at(closeRe, text, from);
  let depth = 1;
  while (close) {
    const opens = open !== null && open.index < close.index;
    const scan = opens ? openRe.lastIndex : closeRe.lastIndex;
    depth += opens ? 1 : -1;
    if (depth === 0) return { index: close.index, end: scan };

    // Only a tag passed is looked for again: many openings before the first closing one would
    // each have it searched for anew, which grows as the square of the text.
    if (open !== null && open.index < scan) open = at(openRe, text, scan);
    if (close.index < scan) close = at(closeRe, text, scan);
  }

  return null;
}
