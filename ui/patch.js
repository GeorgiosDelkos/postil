// Reads the unified diff `git diff` prints (src/repo.rs, `PageDiff`) into files and hunks,
// for the changes view. Plain functions, apart from the document, so `node --test` runs them.

import { onLines } from "./note-place.js";
import { written } from "./unseen.js";

// The files of `patch`, in its order. Each is `{ path, from, modes, status, binary, tooLarge,
// added, removed, hunks }`: `from` is the path of a renamed file before, else null;
// `modes` is `[old, new]` as git spells them when the file's mode changed, else null; `status` is
// "added", "deleted" or "modified"; a hunk is `{ header, oldStart,
// oldCount, newStart, newCount, lines }`, with its header's ranges, and a line is `{ kind, old,
// new, text }` with `kind` "context", "add" or "del" and the line numbers it has on each side
// (null on the side it is not on). A binary file has `contents` too, git's names of what it
// held before and holds after. A side with no lines (a new file's old side, a deleted or
// emptied file's new side) has count 0.
//
// `tooLarge` lists the files the server sent without their hunks, the diff being over what a
// reply carries (src/repo.rs, `PageDiff`): each `{ file, added, removed }`, `file` its place in
// the patch from 0. Such a file has `tooLarge` set, no hunks, and the counts the server took.
export function parsePatch(patch, tooLarge = []) {
  const files = [];
  let file = null;
  let hunk = null;
  let old = 0;
  let next = 0;
  let contents = "";
  for (const line of patch.split("\n")) {
    if (line.startsWith("diff --git ")) {
      file = {
        path: pathOf(line),
        from: null,
        modes: null,
        status: "modified",
        binary: false,
        tooLarge: false,
        added: 0,
        removed: 0,
        hunks: [],
      };
      files.push(file);
      hunk = null;
      continue;
    }

    if (!file) continue;

    if (hunk === null) {
      // The lines between `diff --git` and the first hunk say what kind of change it is.
      if (line.startsWith("index ")) contents = line.slice("index ".length);
      else if (line.startsWith("new file mode")) file.status = "added";
      else if (line.startsWith("deleted file mode")) file.status = "deleted";
      else if (line.startsWith("Binary files ")) Object.assign(file, { binary: true, contents });
      else if (line.startsWith("old mode ")) file.modes = [line.slice("old mode ".length), ""];
      else if (line.startsWith("new mode ") && file.modes)
        file.modes[1] = line.slice("new mode ".length);
      else if (line.startsWith("rename from "))
        file.from = unquote(line.slice("rename from ".length));
      else if (line.startsWith("rename to ")) file.path = unquote(line.slice("rename to ".length));
      else if (line.startsWith("copy to ")) file.path = unquote(line.slice("copy to ".length));
      else if (line.startsWith("+++ ") && line !== "+++ /dev/null")
        file.path = sidePath(line.slice(4), "b/");
      else if (line.startsWith("--- ") && file.status === "deleted")
        file.path = sidePath(line.slice(4), "a/");
    }

    const header = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(line);
    if (header) {
      old = Number(header[1]);
      next = Number(header[3]);
      // git leaves out a count of 1 (`@@ -0,0 +1 @@`).
      hunk = {
        header: line,
        oldStart: old,
        oldCount: Number(header[2] ?? 1),
        newStart: next,
        newCount: Number(header[4] ?? 1),
        lines: [],
      };
      file.hunks.push(hunk);
      continue;
    }

    if (!hunk) continue;

    if (line.startsWith("+")) {
      hunk.lines.push({ kind: "add", old: null, new: next++, text: line.slice(1) });
      file.added += 1;
    } else if (line.startsWith("-")) {
      hunk.lines.push({ kind: "del", old: old++, new: null, text: line.slice(1) });
      file.removed += 1;
    } else if (line.startsWith(" ")) {
      hunk.lines.push({ kind: "context", old: old++, new: next++, text: line.slice(1) });
    }
    // "\ No newline at end of file", and the empty string after the last newline, are not
    // lines of either side.
  }

  for (const { file: index, added, removed } of tooLarge) {
    if (files[index]) Object.assign(files[index], { tooLarge: true, added, removed });
  }

  return files;
}

// What changed of `file` (`parsePatch`) besides its lines, or null when that is nothing:
// where it was before, and its mode, which says whether it can be run.
export function movedSays({ from, modes }) {
  const says = [];
  if (from) says.push(`Was ${written(from)}`);
  if (modes) says.push(`Mode ${modes.join(" → ")}`);

  return says.join(" · ") || null;
}

// What is said of `file`, which has no hunks, in place of its lines.
export function noLinesSays({ binary, status, tooLarge }) {
  if (tooLarge) return "Not shown: these changes are too large to show whole";

  if (status === "modified") return binary ? "Not a text file" : "No line changed";

  const what = binary ? "Not a text file" : "An empty file";

  return `${status === "deleted" ? "Deleted" : "New"} · ${what}`;
}

// The path a `diff --git a/<old> b/<new>` line names: its second half. Handles equal-length
// paths with spaces, unequal-length rename paths (as GitHub PR diffs emit), and quoted halves.
function pathOf(line) {
  const rest = line.slice("diff --git ".length);
  if (rest.startsWith('"')) {
    const second = rest.slice(quotedEnd(rest) + 1).trimStart();

    return sidePath(second, "b/");
  }

  const quotedB = rest.indexOf(' "b/');
  if (quotedB >= 0) return sidePath(rest.slice(quotedB + 1), "b/");

  const half = (rest.length - 1) / 2;
  if (
    Number.isInteger(half) &&
    rest[half] === " " &&
    rest.startsWith("a/") &&
    rest.slice(half + 1, half + 3) === "b/" &&
    rest.slice(2, half) === rest.slice(half + 3)
  ) {
    return rest.slice(half + 3);
  }

  const split = rest.lastIndexOf(" b/");
  if (split >= 0) return rest.slice(split + 3);

  return rest;
}

// A side's path from `a/x`, `b/x` or a quoted `"b/x"`, without its prefix.
function sidePath(text, prefix) {
  // git ends a path with a space in it, unquoted, with a tab.
  const path = unquote(text.replace(/\t$/, ""));
  return path.startsWith(prefix) ? path.slice(prefix.length) : path;
}

// The index just past the closing quote of the quoted string `text` starts with.
function quotedEnd(text) {
  let index = 1;
  while (index < text.length && text[index] !== '"') index += text[index] === "\\" ? 2 : 1;
  return index;
}

// A path as git quotes it: in double quotes, with C escapes and octal bytes of UTF-8. Text
// that does not start with a quote is returned as it is.
export function unquote(text) {
  if (!text.startsWith('"')) return text;

  const escapes = { a: 7, b: 8, t: 9, n: 10, v: 11, f: 12, r: 13 };
  const bytes = [];
  const encoder = new TextEncoder();
  const end = quotedEnd(text);
  for (let index = 1; index < end; index += 1) {
    if (text[index] !== "\\") {
      // A whole code point: a character outside the BMP is two code units, and encoding each
      // half alone gives two U+FFFD.
      const char = String.fromCodePoint(text.codePointAt(index));
      bytes.push(...encoder.encode(char));
      index += char.length - 1;
      continue;
    }

    index += 1;
    const next = text[index];
    if (/[0-7]/.test(next)) {
      bytes.push(Number.parseInt(text.slice(index, index + 3), 8));
      index += 2;
    } else bytes.push(escapes[next] ?? next.charCodeAt(0));
  }

  return new TextDecoder().decode(new Uint8Array(bytes));
}

// Adds `value` to the list `map` has at `key`.
function addTo(map, key, value) {
  const list = map.get(key);
  if (list) list.push(value);
  else map.set(key, [value]);
}

// Where each of `notes` shows in `file`'s hunks: a map from the new-side line a note's lines
// end on to the notes there. A note's lines are the working tree's, which is the diff's old
// side for a run's changes not yet applied and its new side for an applied thread's or for
// the working tree's own diff: `side`, "old" or "new", says which to try first. The side
// whose line has the text the note's snippet ends with wins; with neither, `side`. With a `side`
// of null, for an old commit, whose numbers are not the working tree's, only the text counts: the
// one new-side line that has it, or of several the one of the note's own number. An old-side
// line shows at its new-side line, a removed one at the first line after it on the new side
// (its replacement), or with none at the last before it. A note whose line is not in any hunk
// is left out: the changes view shows only the changed lines and their context. A file or
// folder note has no line to show beside, and is left out too.
export function notesByLine(file, notes, side = "old") {
  const placed = new Map();
  for (const note of notes) {
    if (!onLines(note) || note.path !== file.path) continue;

    const line = noteLine(file, note, side);
    if (line === null) continue;

    addTo(placed, line, note);
  }
  return placed;
}

// The new-side line `note` shows at in `file` (`notesByLine`), or null.
function noteLine(file, note, side) {
  const end = note.lines.end;
  const last = typeof note.snippet === "string" ? lineOnly(note.snippet.split("\n").at(-1)) : null;
  if (side === null) return textLine(file, last, end);

  const sides = side === "new" ? ["new", "old"] : ["old", "new"];
  const found = new Map(sides.map((name) => [name, sideLine(file, name, end)]));
  const matching = sides.find((name) => {
    const at = found.get(name);
    return at && last !== null && lineOnly(at.hunk.lines[at.index].text) === last;
  });
  const at = found.get(matching ?? side);
  if (!at) return null;

  const { lines } = at.hunk;
  if (lines[at.index].new !== null) return lines[at.index].new;

  const after = lines.slice(at.index).find((line) => line.new !== null);
  const before = lines.slice(0, at.index).findLast((line) => line.new !== null);

  return (after ?? before)?.new ?? null;
}

// The new-side line of `file` whose text is `text`: the only one, or of several line `number`
// when it is among them. Else null.
function textLine(file, text, number) {
  const having = file.hunks
    .flatMap(({ lines }) => lines)
    .filter((line) => line.new !== null && lineOnly(line.text) === text)
    .map((line) => line.new);
  if (having.length === 1) return having[0];

  return having.includes(number) ? number : null;
}

// Where line `number` of `side` is in `file`'s hunks: `{ hunk, index }`, or null.
function sideLine(file, side, number) {
  for (const hunk of file.hunks) {
    const index = hunk.lines.findIndex((line) => line[side] === number);
    if (index >= 0) return { hunk, index };
  }
  return null;
}

// A line's text without the `\r` of a CRLF ending.
export function lineOnly(text) {
  return text.endsWith("\r") ? text.slice(0, -1) : text;
}

// The author's report's steps (src/report.rs) laid over `files`, for the walkthrough
// (docs/review-assist.md, "Guided walkthrough and risk"): `{ groups, rest }`. Each group is
// `{ step, number, entries, shownIn }`, one per step in the report's order, `number` from 1.
// `entries` are the `{ file, hunk }` the step's lines overlap, in the patch's order; a file
// with no hunks (a binary one) is one entry with `hunk` null. `rest` holds the entries no step
// overlaps. Every entry is in exactly one place: an entry two steps overlap is the first's,
// and the later step lists the first's number in `shownIn`. A step whose `entries` and
// `shownIn` are both empty names no changed lines.
export function walkthrough(files, steps) {
  const groups = steps.map((step, index) => ({
    step,
    number: index + 1,
    entries: [],
    shownIn: [],
  }));
  const byPath = new Map();
  for (const group of groups) addTo(byPath, group.step.path, group);

  const rest = [];
  for (const file of files) {
    const candidates = byPath.get(file.path) ?? [];
    for (const hunk of file.hunks.length > 0 ? file.hunks : [null]) {
      const matched = candidates.filter((group) => covers(group.step, hunk));
      if (matched.length === 0) {
        rest.push({ file, hunk });
        continue;
      }

      const [first, ...later] = matched;
      first.entries.push({ file, hunk });
      for (const group of later)
        if (!group.shownIn.includes(first.number)) group.shownIn.push(first.number);
    }
  }

  for (const group of groups) group.shownIn.sort((a, b) => a - b);

  return { groups, rest };
}

// Whether `step` covers `hunk`, both of one file. By the file alone when either side has no lines
// to compare: a step with no `lines` (its file is gone, src/report.rs), a hunk with no new side
// (a deleted or emptied file), or a file with no hunks.
function covers(step, hunk) {
  if (!step.lines || !hunk || hunk.newCount === 0) return true;

  const last = hunk.newStart + hunk.newCount - 1;

  return step.lines.start <= last && hunk.newStart <= step.lines.end;
}

// The rating `hunk` shows: `eyes` when a finding is on one of its new-side lines (`placed`,
// from `findingsByLine`), whatever the report said, since a reviewer disputed it or found
// something there; else `risk`, the step's. A finding carries no field for a dispute (owner,
// 2026-11-25).
export function hunkRisk(risk, hunk, placed) {
  const found = hunk?.lines.some((line) => line.new !== null && placed.has(line.new));
  return found ? "eyes" : risk;
}

// Where each of a review's `findings` on `file` shows: `placed`, a map from the new-side line
// it names to the findings there, as `notesByLine` places notes; and `unplaced`, those with
// no line or one outside the hunks, which show with the file. Findings on other files, or on
// none, are left out.
export function findingsByLine(file, findings) {
  const shown = shownLines(file);
  const placed = new Map();
  const unplaced = [];
  for (const finding of findings) {
    if (finding.path !== file.path) continue;

    if (finding.line === null || finding.line === undefined || !shown.has(finding.line)) {
      unplaced.push(finding);
      continue;
    }

    addTo(placed, finding.line, finding);
  }

  return { placed, unplaced };
}

// The new-side line numbers `file`'s hunks show.
function shownLines(file) {
  const lines = new Set();
  for (const hunk of file.hunks) {
    for (const line of hunk.lines) {
      if (line.new !== null) lines.add(line.new);
    }
  }
  return lines;
}

// The changed UTF-16 ranges of one removed/added line pair: `{ old, new }`, each `{ start, end }`
// or `null` when that side has no unique characters. Never splits a surrogate pair.
export function intralinePair(oldText, newText) {
  let pre = 0;
  const minLen = Math.min(oldText.length, newText.length);
  while (pre < minLen && oldText[pre] === newText[pre]) pre += 1;
  // Never cut a surrogate pair: "😀" and "😁" share their first code unit.
  if (pre > 0 && isHighSurrogate(oldText.charCodeAt(pre - 1))) pre -= 1;
  let suf = 0;
  while (
    suf < minLen - pre &&
    oldText[oldText.length - 1 - suf] === newText[newText.length - 1 - suf]
  ) {
    suf += 1;
  }

  if (suf > 0 && isLowSurrogate(oldText.charCodeAt(oldText.length - suf))) suf -= 1;
  const oldEnd = oldText.length - suf;
  const newEnd = newText.length - suf;

  return {
    old: pre < oldEnd ? { start: pre, end: oldEnd } : null,
    new: pre < newEnd ? { start: pre, end: newEnd } : null,
  };
}

// The changed part of each line that a run of removed lines and the run of added lines after it
// pair up: index in `lines` to `{ start, end }`, in UTF-16 code units of the line's text, after
// the common start and before the common end. Lines past `maxLines` are left out. A cut never
// falls inside a surrogate pair, so an emoji is never shown as two broken halves.
export function intralinePairs(lines, maxLines = lines.length) {
  const map = new Map();
  const end = Math.min(lines.length, maxLines);
  let i = 0;
  while (i < end) {
    if (lines[i].kind !== "del") {
      i += 1;
      continue;
    }

    const delStart = i;
    while (i < lines.length && lines[i].kind === "del") i += 1;
    const addStart = i;
    while (i < lines.length && lines[i].kind === "add") i += 1;
    const pairCount = Math.min(addStart - delStart, i - addStart);
    for (let k = 0; k < pairCount; k += 1) {
      // The removed line comes first, so past it every pair is out of sight too.
      if (delStart + k >= end) break;

      const diff = intralinePair(lines[delStart + k].text, lines[addStart + k].text);
      if (diff.old) map.set(delStart + k, diff.old);
      if (diff.new && addStart + k < end) map.set(addStart + k, diff.new);
    }
  }

  return map;
}

function isHighSurrogate(unit) {
  return unit >= 0xd800 && unit <= 0xdbff;
}

function isLowSurrogate(unit) {
  return unit >= 0xdc00 && unit <= 0xdfff;
}
