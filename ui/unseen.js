// The characters a page does not draw, or that change how others are drawn (direction marks,
// zero-width spaces, tag characters, terminal escapes): text that holds one does not read as what
// it is, so the page writes them out.

// Unicode's format characters and those it has renderers leave out, and the control characters
// and line separators but for a tab and the ends of lines: a carriage return alone, and U+2028,
// end a line for a compiler and not for git.
const UNSEEN = /(?![\t\n])[\p{Cf}\p{Cc}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]/gu;
// One of them, but for what ends a line and what picks the form of a sign.
const HIDDEN = new RegExp(UNSEEN.source.replace("\\t", "\\t\\r\\ufe0e\\ufe0f"), "u");
const JOINERS = "\u200c\u200d";
const EMOJI = /[\p{Extended_Pictographic}\p{Emoji_Modifier}\ufe0f]/u;
// The scripts that write with joiners, which shape the letters around them, and those of their
// signs that are format characters and drawn all the same.
const JOINED = new RegExp(
  "[" +
    "\\p{Script=Arabic}\\p{Script=Syriac}\\p{Script=Mongolian}\\p{Script=Devanagari}" +
    "\\p{Script=Bengali}\\p{Script=Gurmukhi}\\p{Script=Gujarati}\\p{Script=Oriya}" +
    "\\p{Script=Tamil}\\p{Script=Telugu}\\p{Script=Kannada}\\p{Script=Malayalam}" +
    "\\p{Script=Sinhala}\\p{Script=Khmer}\\p{Script=Myanmar}]",
  "u",
);
const DRAWN_SIGN = /[\u0600-\u0605\u06dd\u070f\u0890\u0891\u08e2]/u;
// What picks a form of the character before it.
const SELECTOR = /[\ufe00-\ufe0f\u{e0100}-\u{e01ef}]/u;
const HAN = /\p{Script=Han}/u;
// What prose holds now and then: a place where a word may break or may not, and a mark that sets
// the direction of what is next to it. Bots put one after an "@" so that nobody is notified.
const OF_PROSE = /[\u00ad\u200b-\u200f\u2060\ufeff]/u;
// Letters written from right to left. Away from them U+200F only turns what follows around:
// "10 - 20" after one reads "20 - 10".
const FROM_RIGHT =
  /[\p{Script=Hebrew}\p{Script=Arabic}\p{Script=Syriac}\p{Script=Thaana}\p{Script=Nko}]/u;

// Whether `char`, the character of `text` at `at` that `UNSEEN` found, does no more than writing
// needs. `goesOn` when more follows `text` on its line.
function isOfWriting(text, at, char, goesOn) {
  const next = at + char.length;
  if (char === "\r") return text[next] === "\n" || (next === text.length && !goesOn);

  if (DRAWN_SIGN.test(char)) return true;

  // Whole characters, each matched alone: an engine may miss one of two halves before a `$`.
  const before = Array.from(text.slice(Math.max(0, at - 2), at)).at(-1) ?? "";
  const after = Array.from(text.slice(next, next + 2))[0] ?? "";
  if (SELECTOR.test(char)) {
    // A keycap is a digit, U+FE0F and U+20E3.
    return (
      HAN.test(before) ||
      (/[\ufe0e\ufe0f]/u.test(char) && (EMOJI.test(before) || after === "\u20e3"))
    );
  }

  if (!JOINERS.includes(char)) return false;

  return (char === "\u200d" && EMOJI.test(before)) || (JOINED.test(before) && JOINED.test(after));
}

// Whether `char`, at `at` in the prose `text`, is one of `OF_PROSE` standing alone: it hides
// nothing there, where a row of them can spell out a message.
function isAloneInProse(text, at, char) {
  if (!OF_PROSE.test(char)) return false;

  const before = Array.from(text.slice(Math.max(0, at - 2), at)).at(-1) ?? "";
  const after = Array.from(text.slice(at + 1, at + 3))[0] ?? "";
  if (HIDDEN.test(before) || HIDDEN.test(after)) return false;
  if (char !== "\u200f") return true;

  // It follows such a letter, or the signs after one, or leads one.
  const last =
    text
      .slice(Math.max(0, at - 32), at)
      .match(/\p{L}/gu)
      ?.at(-1) ?? "";

  return FROM_RIGHT.test(last) || FROM_RIGHT.test(after);
}

// `text` in parts, in its order: a string, or `{ char, code }` for a character that is not drawn,
// `code` its name ("U+202E"). `goesOn` when more follows `text` on its line; `isProse` when it is
// words and not code, where one of `OF_PROSE` alone is left as it is.
export function seenParts(text, goesOn = false, isProse = false) {
  const parts = [];
  let from = 0;
  for (const { 0: char, index } of text.matchAll(UNSEEN)) {
    if (isOfWriting(text, index, char, goesOn)) continue;
    if (isProse && isAloneInProse(text, index, char)) continue;

    if (index > from) parts.push(text.slice(from, index));
    const code = `U+${char.codePointAt(0).toString(16).toUpperCase().padStart(4, "0")}`;
    parts.push({ char, code });
    from = index + char.length;
  }
  if (from < text.length) parts.push(text.slice(from));

  return parts;
}

// `text` with each character that is not drawn written out, "[U+202E]".
export const written = (text, isProse = false) =>
  seenParts(text, false, isProse)
    .map((part) => (part.code === undefined ? part : `[${part.code}]`))
    .join("");

export const hasUnseen = (text) => seenParts(text).some(({ code }) => code !== undefined);
