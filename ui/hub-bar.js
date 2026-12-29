// What stands around the Hub's timeline and its items: the bell, the sheets (Repositories,
// Autopilot and Activity, hub-sheets.js and autopilot-sheet.js), the sync button and the banners.

import { iconButton } from "./cockpit-parts.js";
import { el, keepFocus, plainButton } from "./dom.js";
import { openProjectOffHub, staleText } from "./hub-model.js";
import { fillEvents, fillRepos } from "./hub-sheets.js";
import { fillAutopilot } from "./autopilot-sheet.js";
import { formatAge } from "./hub.js";
import { sheet } from "./sheet.js";

export function hubBar({
  ui,
  reposDialogEl,
  autopilotDialogEl,
  eventsDialogEl,
  activityEl,
  showSelf,
  getSettingsView,
  getActiveRepo,
  getPipelinesFailure,
  openRepo,
  openSettings,
  publishProject,
  chooseFolderForHub,
  mutateRepo,
  mutateAutopilot,
  openItemOf,
  openEvent,
  markEventsRead,
}) {
  // A sheet that closes gives the focus back to the button that opened it, as a dialog should
  // (the engine does so as it closes; where it did not and the focus was lost, it is done here).
  // That button then leaves Space to the Hub, whose key it is for the next lane, until the focus
  // leaves it: else a bell that got the focus back would open Activity again. Enter still presses
  // it. A row that moved the focus on (opening an item) keeps it there.
  let sheetOpener = null;
  let givenBackTo = null;
  const giveFocusBack = () => {
    const opener = sheetOpener;
    sheetOpener = null;
    if (!opener?.isConnected) return;

    const active = document.activeElement;
    if (active !== opener && active && active !== document.body) return;
    if (active !== opener) opener.focus();
    if (document.activeElement !== opener) return;

    givenBackTo = opener;
    opener.addEventListener(
      "blur",
      () => {
        if (givenBackTo === opener) givenBackTo = null;
      },
      { once: true },
    );
  };
  const sheets = {
    repos: sheet({ dialogEl: reposDialogEl, title: "Repositories", onClose: giveFocusBack }),
    autopilot: sheet({ dialogEl: autopilotDialogEl, title: "Autopilot", onClose: giveFocusBack }),
    events: sheet({ dialogEl: eventsDialogEl, title: "Activity", onClose: giveFocusBack }),
  };

  const bell = iconButton("bell", "Activity", () => {
    if (!ui.shown) showSelf();
    openSheet("events");
  });
  bell.classList.add("hub-activity-btn");
  const bellDot = el("span", "top-dot");
  bellDot.hidden = true;
  bell.append(bellDot);
  activityEl.append(bell);

  function drawBell(unread) {
    bellDot.hidden = unread === 0;
    const label = unread > 0 ? `Activity (${unread} new)` : "Activity";
    bell.title = label;
    bell.setAttribute("aria-label", label);
  }

  function openSheet(name) {
    fillSheet(name);
    if (!sheets[name].isOpen()) {
      const active = document.activeElement;
      sheetOpener = active && active !== document.body ? active : null;
    }
    sheets[name].open();
  }

  function fillSheet(name) {
    const panel = sheets[name];
    const scroll = panel.body.scrollTop;
    keepFocus(panel.body.parentElement, () => {
      if (name === "repos") {
        fillRepos(panel, {
          repos: ui.data?.repos ?? [],
          recent: ui.recent,
          items: ui.data?.items ?? [],
          openRepo,
          mutate: mutateRepo,
          chooseFolder: () => chooseFolderForHub(),
        });
      } else if (name === "autopilot") {
        fillAutopilot(panel, {
          ap: ui.autopilot,
          rules: getSettingsView?.()?.settings?.autopilot ?? null,
          busy: ui.autopilotBusy,
          change: (change) => void mutateAutopilot(change),
          openRules() {
            panel.close();
            openSettings?.("autopilot");
          },
          openItem: (entry) => void openItemOf(entry),
        });
      } else {
        fillEvents(panel, {
          events: ui.data?.events ?? [],
          openEvent: (event) => void openEvent(event),
          markAllRead: () => void markEventsRead(null),
        });
      }
    });
    panel.body.scrollTop = scroll;
  }

  // The name of the open project when the Hub does not list it (`openProjectOffHub`), else "".
  function offHubName() {
    const open = getActiveRepo?.() ?? null;
    if (!ui.data || !openProjectOffHub(ui.data.repos, open)) return "";
    return open.name || open.root;
  }

  // What is drawn from an earlier read than the last one asked for, with the reasons. Of a Hub
  // never read nothing is drawn, which the timeline says itself (`lineState`).
  function staleReads() {
    const reads = new Map(ui.failedReads);
    if (!ui.data) reads.delete("hub");
    const pipelines = getPipelinesFailure();
    if (pipelines !== null) reads.set("pipelines", pipelines);

    return reads;
  }

  // The name of the open project when it has no remote, so that there is nothing of it for any
  // Hub to list, else "".
  function localOnlyName() {
    const open = getActiveRepo?.() ?? null;
    return open?.localOnly ? open.name || open.root : "";
  }

  // Draws the one thing the engineer should know of the Hub as a whole, if any.
  function drawBanner(bannerEl) {
    const text = bannerText();
    const local = text ? "" : localOnlyName();
    bannerEl.hidden = !text && !local;
    if (!local) {
      bannerEl.textContent = text;

      return;
    }

    const create = plainButton("button", "Create repository…");
    create.dataset.focusKey = "publish-project";
    create.addEventListener("click", () => publishProject());
    const says = `${local}, the open project, has no repository on GitHub, so the Hub cannot list it.`;
    keepFocus(bannerEl, () => bannerEl.replaceChildren(el("span", "", says), create));
  }

  // What the banner says in words alone, or "".
  function bannerText() {
    const unsaved = ui.data?.pipelinesNotSaved ?? [];
    if (unsaved.length) return unsaved.join(" ");
    if (ui.data?.listNotSaved) {
      return "A newer Postil wrote this list: changes made to it here last only until this window closes.";
    }
    if (ui.data && !ui.data.ghAvailable && !ui.data.ghScanning) {
      return "GitHub CLI (`gh`) was not found. Install it and run `gh auth login` to see issues and pull requests.";
    }

    const offHub = localOnlyName() ? "" : offHubName();

    return offHub
      ? `${offHub}, the open project, is not on the Hub, so its issues and pull requests are not listed. Repositories adds it.`
      : "";
  }

  // Draws again what stands around the timeline and the items: the banner, the sync button, and
  // the sheet that is open, when what it shows changed.
  function renderTopBar(dom) {
    const syncing = Boolean(ui.data?.syncing);
    const open = Object.keys(sheets).find((name) => sheets[name].isOpen()) ?? null;
    const stale = staleText(staleReads());
    const digest = JSON.stringify([
      Math.floor(Date.now() / 60_000),
      stale,
      syncing,
      // Each view of the home has a ruler of its own.
      ui.homeView,
      Boolean(ui.data?.ghAvailable),
      Boolean(ui.data?.ghScanning),
      Boolean(ui.data?.listNotSaved),
      ui.data?.pipelinesNotSaved,
      offHubName(),
      localOnlyName(),
      open,
      open === "repos" ? [ui.data?.repos, ui.recent, ui.data?.items?.length] : null,
      open === "autopilot" ? [ui.autopilot, ui.autopilotBusy] : null,
      open === "events" ? ui.data?.events : null,
      (ui.data?.repos ?? []).map((repo) => [repo.name, repo.selected, repo.error]),
    ]);
    if (digest === ui.topBarDigest) return;

    ui.topBarDigest = digest;

    dom.syncBtn.closest(".line-ruler")?.classList.toggle("is-reading", syncing);
    const last = ui.lastAutoSyncMs ? formatAge(Math.floor(ui.lastAutoSyncMs / 1000)) : "";
    dom.syncBtn.disabled = syncing || (ui.data?.repos?.length ?? 0) === 0;
    dom.syncBtn.title = syncing ? "Syncing" : last ? `Sync · last ${last}` : "Sync";
    dom.syncBtn.firstElementChild.classList.toggle("spinning", syncing);

    const failed = (ui.data?.repos ?? []).filter((repo) => repo.selected && repo.error);
    const named = failed.map((repo) => repo.name).join(", ");
    dom.reposDot.hidden = failed.length === 0;
    dom.reposBtn.title = named ? `Repositories · could not read ${named}` : "Repositories";
    dom.reposBtn.setAttribute("aria-label", dom.reposBtn.title);

    dom.staleBanner.hidden = !stale;
    dom.staleBanner.textContent = stale;

    drawBanner(dom.ghBanner);
    if (open) fillSheet(open);
  }

  // True for a button a closed sheet gave the focus back to, while it keeps it: Space there is
  // the Hub's next-lane key, not a press of the button.
  const leavesSpace = (target) => target !== null && target === givenBackTo;

  return { drawBell, openSheet, renderTopBar, leavesSpace };
}
