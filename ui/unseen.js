// The characters a page does not draw, or that change how others are drawn (direction marks,
// zero-width spaces, tag characters, terminal escapes): text that holds one does not read as what
// it is, so the page writes them out.

// Unicode's format characters and those it has renderers leave out, and the control characters
// but for a tab and the ends of lines.
const UNSEEN = /(?![\t\r\n])[\p{Cf}\p{Cc}\p{Default_Ignorable_Code_Point}]/gu;
const EMOJI_BEFORE = /[\p{Extended_Pictographic}\p{Emoji_Modifier}\ufe0f]$/u;

// Whether the character of `text` at `at` joins or colors an emoji, which is drawn.
function isOfEmoji(text, at) {
  const char = text[at];
  if (char !== "\u200d" && char !== "\ufe0f") return false;

  // A keycap is a digit, this and U+20E3.
  if (char === "\ufe0f" && text[at + 1] === "\u20e3") return true;

  return EMOJI_BEFORE.test(text.slice(Math.max(0, at - 2), at));
}

// `text` in parts, in its order: a string, or `{ char, code }` for a character that is not drawn,
// `code` its name ("U+202E").
export function seenParts(text) {
  const parts = [];
  let from = 0;
  for (const { 0: char, index } of text.matchAll(UNSEEN)) {
    if (isOfEmoji(text, index)) continue;

    if (index > from) parts.push(text.slice(from, index));
    const code = `U+${char.codePointAt(0).toString(16).toUpperCase().padStart(4, "0")}`;
    parts.push({ char, code });
    from = index + char.length;
  }
  if (from < text.length) parts.push(text.slice(from));

  return parts;
}

// `text` with each character that is not drawn written out, "[U+202E]".
export const written = (text) =>
  seenParts(text)
    .map((part) => (part.code === undefined ? part : `[${part.code}]`))
    .join("");

export const hasUnseen = (text) => seenParts(text).some(({ code }) => code !== undefined);
