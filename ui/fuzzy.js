// Fuzzy file finding: which paths match what was typed, best first.
//
// A path matches when the query's characters appear in it in order, ignoring case. The file
// name counts for more than the directories: a reviewer types the name of the file they want.

// Points for each matched character, by where it sits. Arbitrary weights, tuned on the cases
// in fuzzy.test.js: a run of adjacent characters beats the same characters scattered, and the
// start of a word beats its middle.
const MATCHED = 1;
const ADJACENT = 5;
const WORD_START = 3;
// Added once when the whole query fits inside the file name.
const IN_FILE_NAME = 10;
// Taken off per character of path, so the shorter of two equal matches wins.
const PER_CHARACTER = 0.01;

// Precomputes the lowercase form and file-name offset once per file list so keystrokes do
// not re-allocate `path.toLowerCase()` for every path on every character typed.
export function preparePaths(paths) {
  return paths.map((path) => ({
    path,
    lower: lowerAligned(path),
    nameStart: path.lastIndexOf("/") + 1,
  }));
}

// `path` in lowercase, one UTF-16 unit for each of the path's, so an index into one is an index
// into the other: matches are found in the lowercase form and marked in the path. A character
// whose lowercase is longer ("İ" is "i̇", two units) is kept as it is.
export function lowerAligned(path) {
  const lower = path.toLowerCase();
  if (lower.length === path.length) return lower;

  let aligned = "";
  for (const char of path) {
    const one = char.toLowerCase();
    aligned += one.length === char.length ? one : char;
  }

  return aligned;
}

// A query of the form `path:line` ("fees.py:22") split into the text to find and the 1-based
// line; any other query is the text whole, with no line.
export function splitLine(query) {
  const trimmed = query.trim();
  const match = trimmed.match(/^(.*):(\d+)$/);
  if (match && match[1]) return { text: match[1], line: Number(match[2]) };

  return { text: trimmed, line: null };
}

function beats(a, b) {
  return a.score !== b.score ? a.score > b.score : a.path < b.path;
}

// The paths matching `query`, best first, at most `limit` of them. `paths` may be plain
// strings or entries from `preparePaths`. Each result carries the indexes of the matched
// characters, for the page to mark. An empty query matches nothing.
export function rank(query, paths, limit) {
  const needle = query.replaceAll(" ", "").toLowerCase();
  if (needle === "" || limit <= 0) return [];

  const top = [];
  for (const item of paths) {
    const isStr = typeof item === "string";
    const path = isStr ? item : item.path;
    const lower = isStr ? lowerAligned(path) : item.lower;
    const nameStart = isStr ? path.lastIndexOf("/") + 1 : item.nameStart;
    // Score without allocating a `positions` array; only compute positions for the final top list.
    const scored = scorePath(needle, path, lower, nameStart);
    if (scored === null) continue;

    const { score, from } = scored;
    if (top.length < limit) {
      const entry = { path, lower, from, score };
      let at = top.length;
      while (at > 0 && beats(entry, top[at - 1])) at -= 1;
      top.splice(at, 0, entry);
    } else {
      const worst = top[limit - 1];
      if (score > worst.score || (score === worst.score && path < worst.path)) {
        const entry = { path, lower, from, score };
        let at = limit - 1;
        while (at > 0 && beats(entry, top[at - 1])) at -= 1;
        top.splice(at, 0, entry);
        top.length = limit;
      }
    }
  }

  return top.map(({ path, lower, from }) => ({
    path,
    positions: positionsFrom(needle, lower, from),
  }));
}

// Tries the file name alone first, then the whole path. Returns `{ score, from }` without
// allocating a `positions` array.
function scorePath(needle, path, lower, nameStart) {
  const inName = scoreFrom(needle, path, lower, nameStart);
  if (inName !== null) return { score: inName + IN_FILE_NAME, from: nameStart };

  if (nameStart > 0) {
    const inPath = scoreFrom(needle, path, lower, 0);
    if (inPath !== null) return { score: inPath, from: 0 };
  }

  return null;
}

// Scores `needle` against `path` from index `from`, taking each character at its first
// occurrence after the previous one. Returns null when a character is missing.
function scoreFrom(needle, path, lower, from) {
  let score = -path.length * PER_CHARACTER;
  let at = from;
  let prev = -2;
  const nLen = needle.length;

  for (let i = 0; i < nLen; i += 1) {
    const found = lower.indexOf(needle[i], at);
    if (found === -1) return null;

    score += MATCHED;
    if (found === prev + 1) score += ADJACENT;
    if (isWordStart(path, found)) score += WORD_START;
    prev = found;
    at = found + 1;
  }

  return score;
}

function positionsFrom(needle, lower, from) {
  const nLen = needle.length;
  const positions = [];
  let at = from;
  for (let i = 0; i < nLen; i += 1) {
    const found = lower.indexOf(needle[i], at);
    positions.push(found);
    at = found + 1;
  }

  return positions;
}

// True at the start of the path, after a separator, and at a capital after a lowercase
// letter (the `B` of `fooBar`). Uses ASCII char codes on the hot path to avoid string allocations.
function isWordStart(path, index) {
  if (index === 0) return true;

  const prev = path.charCodeAt(index - 1);
  // '/', '_', '-', '.', ' '
  if (prev === 47 || prev === 95 || prev === 45 || prev === 46 || prev === 32) return true;

  const curr = path.charCodeAt(index);
  if (curr < 128 && prev < 128) {
    return curr >= 65 && curr <= 90 && (prev < 65 || prev > 90);
  }

  const previous = path[index - 1];
  const current = path[index];

  return current !== current.toLowerCase() && previous === previous.toLowerCase();
}
