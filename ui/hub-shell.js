// The frame the Hub draws in: the banners, the timeline with its dock, and the page of one item.

import { iconButton } from "./cockpit-parts.js";
import { el } from "./dom.js";
import { lineView } from "./line-view.js";
import { spineView } from "./spine-view.js";

// Puts the frame in `hubEl` and returns its parts. `onOpen(lane)`, `onClear`, `onStop(lane)` and
// `onRange(rangeId)` are the timeline's (line-view.js), `onStage(stageId)` picks a stage of the
// item, and `onSync()` and `onRepos()` run from the timeline's tools.
export function hubShell(hubEl, { onOpen, onClear, onStop, onRange, onSync, onRepos, onStage }) {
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
  const syncBtn = iconButton("refresh", "Sync", onSync);
  syncBtn.classList.add("hub-sync-btn");
  const reposBtn = iconButton("layers", "Repositories", onRepos);
  reposBtn.classList.add("hub-repos-btn");
  const reposDot = el("span", "top-dot is-critical");
  reposDot.hidden = true;
  reposBtn.append(reposDot);
  line.toolsEl.append(syncBtn, reposBtn);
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
    line,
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
