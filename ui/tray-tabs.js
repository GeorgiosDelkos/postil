// The tray's tabs: the notes, the run and the memory.

import { $ } from "./dom.js";

// Each tab's button, panel and part of the tray header, by element id.
const TABS = {
  notes: { tab: "tab-notes", panel: "notes", header: "note-count" },
  run: { tab: "tab-run", panel: "run", header: "run-header" },
  memory: { tab: "tab-memory", panel: "memory", header: "memory-header" },
};

// `onChoose(tab)` is told the tab the engineer chose, which `show(tab)` then draws as such.
export function trayTabs(onChoose) {
  let chosen = "notes";

  function show(tab) {
    chosen = tab;
    for (const [name, ids] of Object.entries(TABS)) {
      const isShown = name === tab;
      const button = $(ids.tab);
      button.setAttribute("aria-selected", String(isShown));
      button.tabIndex = isShown ? 0 : -1;
      $(ids.panel).hidden = !isShown;
      $(ids.header).hidden = !isShown;
    }
  }

  for (const [name, ids] of Object.entries(TABS)) {
    $(ids.tab).addEventListener("click", () => onChoose(name));
  }

  const tabList = $("tab-notes").closest('[role="tablist"]');
  tabList.addEventListener("keydown", (event) => {
    const names = Object.keys(TABS).filter((name) => !$(TABS[name].tab).hidden);
    const at = names.indexOf(chosen);
    const next = {
      ArrowRight: names[(at + 1) % names.length],
      ArrowLeft: names.at(at - 1),
      Home: names[0],
      End: names.at(-1),
    }[event.key];
    if (!next) return;

    event.preventDefault();
    onChoose(next);
    $(TABS[next].tab).focus();
  });

  return { show };
}
