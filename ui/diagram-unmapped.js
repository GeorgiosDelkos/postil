// "Not on the map": the files no node of the diagram covers.

import { MAX_UPDATE_FILES } from "./diagram.js";
import { el, plainButton } from "./dom.js";

// The most changed files not on the map that the change map lists; it counts them all. As
// many as the repository's map lists (src/analysis.rs, `MAX_UNMAPPED_SHOWN`).
const CHANGE_UNMAPPED_SHOWN = 20;

// `view` is the map's state (diagram-view.js), and `unmapped` the element the list is drawn in.
export function diagramUnmapped({ view, unmapped, showAnchor, showChangesAt }) {
  let unmappedShown = null;

  // The files not on `diagram`, a top-level Architecture (src/analysis.rs, `view`):
  // `{ files, total }`, the first 20 and their count, or null when there are none. On a change
  // map, the files the run changed that no Architecture node covers, whichever is drawn, with
  // `change` true.
  function unmappedOf(diagram) {
    if (view.change) {
      const all = view.change.touched.unmapped;
      if (!all.length) return null;
      return { files: all.slice(0, CHANGE_UNMAPPED_SHOWN), total: all.length, change: true };
    }
    return view.analysis.data?.unmapped?.[diagram.id] ?? null;
  }

  // "Not on the map": the files added since the diagram's run that no node covers, each a
  // button to the file, and how many more there are. Built again only when they change, so
  // it stays open or closed as the engineer left it.
  function renderUnmapped(diagram) {
    const off = diagram && unmappedOf(diagram);
    unmapped.hidden = !off;

    // A change map's buttons show its run's changes: another run's, of the same files, are
    // built again.
    const key = off && JSON.stringify([off, view.change?.from, view.change?.to]);
    if (!off || key === unmappedShown) return;

    unmappedShown = key;
    const summary = el("summary", "map-unmapped-title", `Not on the map · ${off.total}`);
    summary.title = off.change
      ? "Files the run changed that no node covers"
      : "Files added since this diagram's analysis that no node covers";
    const list = el("div", "map-unmapped-list");
    for (const path of off.files) {
      const file = plainButton("map-unmapped-file", path);

      // A changed file shows in the run's changes: one the run added may not be in the
      // checkout until the thread is applied.
      const { from, to } = view.change ?? {};
      const show = off.change
        ? () => showChangesAt(from, to, (changed) => changed.path === path)
        : () => showAnchor({ path, target: "file", state: "found" });
      file.addEventListener("click", show);
      list.append(file);
    }

    const parts = [summary, list];
    const more = off.total - off.files.length;
    if (more > 0) parts.push(el("p", "map-unmapped-more", `and ${more} more`));
    if (!off.change && off.total > MAX_UPDATE_FILES) {
      parts.push(el("p", "map-unmapped-note", `Update sends at most ${MAX_UPDATE_FILES} paths.`));
    }

    unmapped.replaceChildren(...parts);
  }

  return { unmappedOf, renderUnmapped };
}
