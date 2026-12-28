// What came to a pull request since the engineer last reviewed it (`GET /api/hub/pull/since`), for
// its page (pr-brief.js) to show in place of all its changes.

import { errorText } from "./dom.js";
import { fetchJson } from "./hub-load.js";
import { parsePatch } from "./patch.js";

// The comparisons kept, the last read first to stay.
const KEPT = 12;

// The place line `entry` of a diff has in all changes of its pull request, where a comment on it
// stands, or null when it is not among them: an entry of `filesSince` names it (`at`), any other
// is itself of all changes.
export const placeAmongAll = (entry) => (entry.at === undefined ? entry : entry.at);

// The files of `since`, `{ files, hasMerge }`, a diff from a commit of the pull request to the one
// it is at, beside `all`, `{ files, cut }`, all it changes: `{ files, leftOut }`. Each file has
// `whole`, the same file of `all`, or null, and each of its lines `at` (`placeAmongAll`): its old
// numbers are of the earlier commit, not of the base that comments go by. A file the pull request
// does not change came with what was merged into its branch, and is only counted in `leftOut`;
// without a merge its change was taken back, which is news.
export function filesSince(since, all) {
  const wholes = new Map(all.files.map((file) => [file.path, file]));
  const isOther = ({ path }) => since.hasMerge && all.cut === 0 && !wholes.has(path);
  const files = since.files
    .filter((file) => !isOther(file))
    .map((file) => {
      const whole = wholes.get(file.path) ?? null;
      const kept = (whole?.hunks ?? []).flatMap(({ lines }) => lines);
      const places = new Map(kept.filter((line) => line.new !== null).map((l) => [l.new, l]));
      const placed = (line) => ({ ...line, at: places.get(line.new) ?? null });
      const hunks = file.hunks.map((hunk) => ({ ...hunk, lines: hunk.lines.map(placed) }));

      return { ...file, hunks, whole };
    });

  return { files, leftOut: since.files.length - files.length };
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
