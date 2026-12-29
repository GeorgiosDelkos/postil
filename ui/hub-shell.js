// The frame the Hub draws in: the banners, the timeline with its dock, and the page of one item.

import { iconButton } from "./cockpit-parts.js";
import { boardView } from "./board-view.js";
import { el, keepFocus, plainButton } from "./dom.js";
import { lineView } from "./line-view.js";
import { spineView } from "./spine-view.js";
import { uiIcon } from "./ui-icons.js";

// The two faces of the home.
const VIEWS = [
  { id: "timeline", label: "Timeline" },
  { id: "board", label: "Board" },
];

// Puts the frame in `hubEl` and returns its parts. `onOpen(lane, stageId)`, `onClear` and
// `onStop(lane)` are the timeline's and the board's (line-view.js, board-view.js),
// `onRange(rangeId)` the timeline's, `onView(view)` picks one of the two, `onStage(stageId)` a
// stage of the item, and `onSync()` and `onRepos()` run from the tools over both.
export function hubShell(
  hubEl,
  { onOpen, onClear, onStop, onRange, onView, onSync, onRepos, onStage },
) {
  const shell = el("div", "hub-shell");
  shell.id = "hub-inspector";
  const ghBanner = el("div", "hub-banner hub-main-banner");
  ghBanner.hidden = true;
  // Its place is always there: a screen reader tells only of what changes within one.
  const stalePlace = el("div");
  stalePlace.setAttribute("role", "status");
  const staleBanner = el("div", "hub-banner hub-main-banner hub-stale");
  staleBanner.hidden = true;
  stalePlace.append(staleBanner);

  const home = el("div", "hub-home");
  const line = lineView({
    host: home,
    onOpen,
    onClear,
    onStop,
    onRange,
  });
  const board = boardView({ host: home, onOpen, onClear, onStop });
  const views = { timeline: line, board };

  const switchEl = el("div", "segmented home-views");
  switchEl.setAttribute("role", "group");
  switchEl.setAttribute("aria-label", "View");
  const viewButtons = VIEWS.map(({ id, label }) => {
    const button = plainButton("segment");
    button.title = label;
    button.setAttribute("aria-label", label);
    button.append(uiIcon(id));
    button.addEventListener("click", () => onView(id));
    switchEl.append(button);

    return button;
  });

  // Shows the home as `view` and returns what draws it. The switch and the tools stand on the
  // ruler of the one shown; the other holds no lanes, so each item is on the page once.
  function showView(view) {
    const shown = views[view];
    if (shown.leadEl.contains(switchEl)) return shown;

    for (const each of Object.values(views)) {
      each.el.hidden = each !== shown;
      if (each !== shown) each.clear();
    }
    viewButtons.forEach((button, at) =>
      button.setAttribute("aria-pressed", String(VIEWS[at].id === view)),
    );
    const left = syncBtn.closest(".line-ruler");
    keepFocus(home, () => {
      shown.leadEl.prepend(switchEl);
      shown.toolsEl.append(syncBtn, reposBtn);
    });
    // The light of a sync under way (hub-bar.js) goes with its button.
    if (left?.classList.contains("is-reading")) {
      left.classList.remove("is-reading");
      syncBtn.closest(".line-ruler").classList.add("is-reading");
    }

    return shown;
  }

  const syncBtn = iconButton("refresh", "Sync", onSync);
  syncBtn.classList.add("hub-sync-btn");
  const reposBtn = iconButton("layers", "Repositories", onRepos);
  reposBtn.classList.add("hub-repos-btn");
  const reposDot = el("span", "top-dot is-critical");
  reposDot.hidden = true;
  reposBtn.append(reposDot);
  const homeDock = el("footer", "dock");
  home.append(homeDock);

  const itemView = el("div", "hub-item");
  itemView.hidden = true;
  const head = el("header", "item-head");
  const spineHost = el("div", "item-stages");
  const spine = spineView({
    host: spineHost,
    onSelect: onStage,
  });
  const workbenchCol = el("section", "hub-stage-workbench");
  workbenchCol.setAttribute("aria-label", "Stage");
  const wbScroll = el("div", "hub-stage-wb-body");
  const wbEmbedded = el("div", "hub-stage-wb-embedded");
  wbEmbedded.hidden = true;
  const wbFooter = el("footer", "dock");
  wbFooter.hidden = true;
  workbenchCol.append(wbScroll, wbEmbedded, wbFooter);

  // Always there, and empty unless a fix waits to be pushed or an issue changed under its work:
  // the item's rows count on it.
  const notice = el("div", "item-notice");
  itemView.append(head, spineHost, notice, workbenchCol);

  shell.append(stalePlace, ghBanner, home, itemView);
  hubEl.replaceChildren(shell);

  return {
    shell,
    ghBanner,
    staleBanner,
    home,
    showView,
    enterLine: line.enter,
    stopViews: () => Object.values(views).forEach((view) => view.stop()),
    homeDock,
    syncBtn,
    reposBtn,
    reposDot,
    itemView,
    notice,
    head,
    spine,
    workbenchCol,
    wbScroll,
    wbEmbedded,
    wbFooter,
  };
}
