// What came to a pull request since the engineer last reviewed it (`GET /api/hub/pull/since`), for
// its page (pr-brief.js) to show in place of all its changes.

import { errorText } from "./dom.js";
import { fetchJson } from "./hub-load.js";
import { parsePatch } from "./patch.js";
import { signOf } from "./pr-viewed.js";

// The comparisons kept, the last read first to stay.
const KEPT = 12;

// The place line `entry` of a diff has in all changes of its pull request, where a comment on it
// stands, or null when it is not among them: an entry of `filesSince` names it (`at`), any other
// is itself of all changes.
export const placeAmongAll = (entry) => (entry.at === undefined ? entry : entry.at);

// What of `all`, `{ files, cut }`, all changes of a pull request, came after a review, by `since`
// (`sinceReviews`): `{ files, takenBack }`, the files to show and the names of those it changed at
// the review and does not any more. Null when it cannot be told of one too long to be here whole.
export function filesSince(since, all) {
  return since.hasMerge
    ? filesOfOthers(since, all)
    : { files: linesSince(since, all), takenBack: [] };
}

// Once another branch was merged in, `since` holds all changes as they were at the review: the
// files whose own changes are others now, each with all of them.
function filesOfOthers(since, all) {
  if (since.cut > 0 || all.cut > 0) return null;

  const signs = new Map(since.files.map((file) => [file.path, signOf(file)]));
  const files = all.files.filter((file) => signs.get(file.path) !== signOf(file));
  for (const { path } of all.files) signs.delete(path);

  return { files, takenBack: [...signs.keys()] };
}

// Otherwise it holds the lines that came. Each file has `whole`, the same file of `all`, or null,
// and each of its lines `at` (`placeAmongAll`): its old numbers are of the earlier commit, not of
// the base that comments go by.
function linesSince(since, all) {
  const wholes = new Map(all.files.map((file) => [file.path, file]));

  return since.files.map((file) => {
    const whole = wholes.get(file.path) ?? null;
    const kept = (whole?.hunks ?? []).flatMap(({ lines }) => lines);
    const places = new Map(kept.filter((line) => line.new !== null).map((l) => [l.new, l]));
    const placed = (line) => ({ ...line, at: places.get(line.new) ?? null });
    const hunks = file.hunks.map((hunk) => ({ ...hunk, lines: hunk.lines.map(placed) }));

    return { ...file, hunks, whole };
  });
}

// Reads what changed since a review, `redraw()` running once it is here.
export function sinceReviews({ redraw }) {
  const reads = new Map();

  const keyOf = (item, from, head) => [item.repoPath, item.number, from, head].join("\n");

  // What came to `item` between commits `from` and `head`, read from GitHub once: `{ isReading,
  // error, replaced, hasMerge, cut, files }`, with no `files` when `replaced`: `from` is no part of
  // it any more.
  function between(item, from, head) {
    const key = keyOf(item, from, head);
    const known = reads.get(key);
    if (known) return known;

    const read = { isReading: true, error: null, replaced: false, files: null };
    reads.set(key, read);
    if (reads.size > KEPT) reads.delete(reads.keys().next().value);

    const query = new URLSearchParams({ repo: item.repoPath, number: item.number, from, head });
    fetchJson(`api/hub/pull/since?${query}`)
      .then(({ replaced, hasMerge, diff, cut }) =>
        Object.assign(read, { replaced, hasMerge, cut, files: replaced ? null : parsePatch(diff) }),
      )
      .catch((error) => {
        read.error = errorText(error);
      })
      .finally(() => {
        read.isReading = false;
        redraw();
      });

    return read;
  }

  const readAgain = (item, from, head) => reads.delete(keyOf(item, from, head));

  return { between, readAgain };
}
