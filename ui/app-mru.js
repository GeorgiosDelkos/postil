// The files opened last, and the box that goes back to one of them (`⌘E`).

import { plainButton } from "./dom.js";
import { showError, showToast } from "./toast.js";
import { palette } from "./palette.js";

const MAX_RECENT_FILES = 30;
// How many of them the empty code pane offers.
const OFFERED = 4;
const MRU_STORAGE_KEY = "postil.mru.v1";

function loadStoredMru() {
  try {
    const raw = localStorage.getItem(MRU_STORAGE_KEY);
    if (!raw) return new Map();

    const parsed = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object") return new Map();

    return new Map(Object.entries(parsed).filter(([, list]) => Array.isArray(list)));
  } catch {
    return new Map();
  }
}

function saveStoredMru(byRepo) {
  try {
    localStorage.setItem(MRU_STORAGE_KEY, JSON.stringify(Object.fromEntries(byRepo)));
  } catch {
    // Storage quota or restricted mode; keep in-memory history.
  }
}

// `offerEl`, if given, is where the empty code pane offers the files opened last.
export function createMruSwitcher({ dialogEl, offerEl = null, state, openFile, beforeOpen }) {
  // Key MRU history per repository root so switching projects never leaks file paths across repos.
  const byRepo = loadStoredMru();
  let shown = [];
  const list = palette({
    dialogEl,
    label: "Recent files",
    limit: MAX_RECENT_FILES,
    onError: showError,
    entries: () =>
      shown.map((path) => {
        const slash = path.lastIndexOf("/");
        return {
          id: path,
          icon: "file",
          label: path.slice(slash + 1),
          tag: slash === -1 ? "" : path.slice(0, slash),
          // A path is typed folder first.
          words: path,
          run() {
            beforeOpen?.();
            return openFile(path);
          },
        };
      }),
  });

  function repoKey() {
    return state.repo?.root ?? "";
  }

  function record(path) {
    const key = repoKey();
    if (!path || !key) return;

    const prev = byRepo.get(key) ?? [];
    byRepo.set(key, [path, ...prev.filter((item) => item !== path)].slice(0, MAX_RECENT_FILES));
    saveStoredMru(byRepo);
    offer();
  }

  // The files opened last in this repository that it still has.
  function recent() {
    const known = new Set(state.repo?.files ?? []);
    return (byRepo.get(repoKey()) ?? []).filter((path) => known.has(path));
  }

  // Draws what the empty code pane offers: call it when the repository or its files change.
  function offer() {
    if (!offerEl) return;

    const rows = recent()
      .slice(0, OFFERED)
      .map((path) => {
        const slash = path.lastIndexOf("/");
        const row = plainButton("code-empty-file", path.slice(slash + 1));
        row.title = path;
        row.addEventListener("click", () => {
          Promise.resolve(openFile(path)).catch(showError);
        });

        return row;
      });
    offerEl.replaceChildren(...rows);
    offerEl.hidden = rows.length === 0;
  }

  function open() {
    if (!state.projectOpen) return;

    shown = recent();
    if (shown.length === 0) {
      showToast("No file opened yet.");

      return;
    }

    // The first is the file that is open: the one before it is marked.
    list.open({ first: 1 });
  }

  return { record, open, offer };
}
