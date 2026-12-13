// Recent-files MRU tracker and `⌘E` quick switcher dialog for the Reader workspace.

import { el, isComposing, showToast } from "./dom.js";

const MAX_RECENT_FILES = 30;

export function createMruSwitcher({ state, openFile, beforeOpen }) {
  // Key MRU history per repository root so switching projects never leaks file paths across repos.
  const byRepo = new Map();
  let mruDialog = null;

  function repoKey() {
    return state.repo?.root ?? "";
  }

  function record(path) {
    const key = repoKey();
    if (!path || !key) return;
    const prev = byRepo.get(key) ?? [];
    byRepo.set(key, [path, ...prev.filter((item) => item !== path)].slice(0, MAX_RECENT_FILES));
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
      mruDialog.setAttribute("aria-label", "Recent files");
      document.body.append(mruDialog);
      mruDialog.addEventListener("mousedown", (event) => {
        if (event.target === mruDialog) mruDialog.close();
      });
    }
    mruDialog.replaceChildren();
    const title = el("div", "dialog-title", "Recent files");
    const filter = el("input", "field");
    filter.type = "text";
    filter.placeholder = "Filter recent files…";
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
      shown.forEach((path, idx) => {
        const btn = el("button", "definition-item");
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

    mruDialog.append(title, filter, list);
    render();
    mruDialog.showModal();
    filter.focus();
  }

  return { record, open };
}
