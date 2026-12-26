// The files of a pull request's changes that the engineer ticked Viewed on its page
// (pr-brief.js), kept between launches: one whose own changes are others by now, after a push,
// is no longer viewed, and says so.

import { readChoice, saveChoice } from "./storage.js";

const STORAGE_KEY = "postil.viewed-files";
// The pull requests whose ticks are kept, the last ticked in first to stay.
const PULLS_KEPT = 50;

// By pull request, a list each of `[path, sign]`.
function keptPulls() {
  try {
    return new Map(JSON.parse(readChoice(STORAGE_KEY) ?? "[]"));
  } catch {
    return new Map();
  }
}

// What tells the changes of `file` (patch.js, `parsePatch`) from others of it. The line numbers
// are left out: a change further up, or a merge of the base, moves them alone.
export function signOf(file) {
  let hash = 0x811c9dc5;
  const add = (text) => {
    for (let at = 0; at < text.length; at++) {
      hash = Math.imul(hash ^ text.charCodeAt(at), 0x01000193);
    }
  };
  add(JSON.stringify([file.status, file.from, file.modes, file.contents ?? null]));
  for (const { lines } of file.hunks) for (const { kind, text } of lines) add(`\n${kind} ${text}`);

  return `${file.added}-${file.removed}-${(hash >>> 0).toString(16)}`;
}

export function viewedFiles() {
  let pulls = keptPulls();
  const signs = new WeakMap();

  function signed(file) {
    if (!signs.has(file)) signs.set(file, signOf(file));

    return signs.get(file);
  }

  const marksOf = (pull) => new Map(pulls.get(pull));

  // Whether `file` of `pull` was ticked Viewed: "viewed", "changed" when with other changes than
  // it has now, or null.
  function standingOf(pull, file) {
    const sign = marksOf(pull).get(file.path);
    if (sign === undefined) return null;

    return sign === signed(file) ? "viewed" : "changed";
  }

  function mark(pull, file, isViewed) {
    // Read again: another window may have ticked since.
    pulls = keptPulls();
    const marks = marksOf(pull);
    if (isViewed) marks.set(file.path, signed(file));
    else marks.delete(file.path);

    pulls.delete(pull);
    if (marks.size > 0) pulls.set(pull, [...marks]);
    if (pulls.size > PULLS_KEPT) pulls.delete(pulls.keys().next().value);
    saveChoice(STORAGE_KEY, JSON.stringify([...pulls]));
  }

  return { standingOf, mark };
}
