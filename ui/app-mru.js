// Recent-files MRU tracker and `⌘E` quick switcher dialog for the Reader workspace.

import { dialogHeader } from "./dialog-parts.js";
import { el, isComposing, showToast } from "./dom.js";

const MAX_RECENT_FILES = 30;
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

export function createMruSwitcher({ state, openFile, beforeOpen }) {
  // Key MRU history per repository root so switching projects never leaks file paths across repos.
  const byRepo = loadStoredMru();
  let mruDialog = null;

  function repoKey() {
    return state.repo?.root ?? "";
  }

  function record(path) {
    const key = repoKey();
    if (!path || !key) return;
    const prev = byRepo.get(key) ?? [];
    byRepo.set(key, [path, ...prev.filter((item) => item !== path)].slice(0, MAX_RECENT_FILES));
    saveStoredMru(byRepo);
  }

  function open() {
    if (!state.projectOpen) return;
    const key = repoKey();
    const known = new Set(state.repo?.files ?? []);
    const recentFiles = byRepo.get(key) ?? [];
    const items = recentFiles.filter((p) => known.has(p));
    if (items.length === 0) {
      showToast("No recently opened files yet.");
      return;
    }
    if (!mruDialog) {
      mruDialog = el("dialog", "note-dialog definitions-dialog");
      mruDialog.id = "mru-dialog";
      mruDialog.setAttribute("aria-labelledby", "mru-dialog-title");
      document.body.append(mruDialog);
      mruDialog.addEventListener("mousedown", (event) => {
        if (event.target === mruDialog) mruDialog.close();
      });
    }
    mruDialog.replaceChildren();
    const head = dialogHeader({
      title: "Recent files",
      titleId: "mru-dialog-title",
      onClose: () => mruDialog.close(),
    });
    const filterWrap = el("div", "mru-filter");
    const filter = el("input", "field");
    filter.type = "text";
    filter.placeholder = "Filter recent files…";
    filterWrap.append(filter);
    const list = el("div", "definitions-list");
    let shown = items;
    let active = items.length > 1 ? 1 : 0;

    function pick(path) {
      mruDialog.close();
      beforeOpen?.();
      void openFile(path);
    }

    function render() {
      list.replaceChildren();
      if (shown.length === 0) {
        list.append(el("div", "empty", "No matching recent files."));
        return;
      }
      shown.forEach((path, idx) => {
        const btn = el("button", "definition-card");
        btn.type = "button";
        btn.classList.toggle("active", idx === active);
        const slash = path.lastIndexOf("/");
        const base = slash === -1 ? path : path.slice(slash + 1);
        const dir = slash === -1 ? "" : path.slice(0, slash);
        btn.append(el("span", "definition-place", base), el("span", "definition-kind", dir));
        btn.addEventListener("click", () => pick(path));
        list.append(btn);
      });
      list.children[active]?.scrollIntoView({ block: "nearest" });
    }

    filter.addEventListener("input", () => {
      const q = filter.value.trim().toLowerCase();
      shown = q ? items.filter((p) => p.toLowerCase().includes(q)) : items;
      active = 0;
      render();
    });
    filter.addEventListener("keydown", (event) => {
      if (isComposing(event)) return;
      if (event.key === "ArrowDown") {
        event.preventDefault();
        if (shown.length) active = (active + 1) % shown.length;
        render();
      } else if (event.key === "ArrowUp") {
        event.preventDefault();
        if (shown.length) active = (active - 1 + shown.length) % shown.length;
        render();
      } else if (event.key === "Enter") {
        event.preventDefault();
        if (shown[active]) pick(shown[active]);
      } else if (event.key === "Escape") {
        event.preventDefault();
        mruDialog.close();
      }
    });

    mruDialog.append(head, filterWrap, list);
    render();
    mruDialog.showModal();
    filter.focus();
  }

  return { record, open };
}
