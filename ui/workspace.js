// The Code workspace's panes: the file list, the code, the map beside it or in its place, and the
// tray; which of them show, and focus mode, which leaves the code alone. Their widths are the
// dividers' (dividers.js).

import { dividers } from "./dividers.js";
import { $ } from "./dom.js";
import { readChoice, saveChoice } from "./storage.js";

const MAP_BESIDE_KEY = "postil.mapBeside";
const TRAY_OPEN_KEY = "postil.readerTrayOpen";

// `views()` gives the tray and the map; the map is built later. `inWorkspace()` is whether the
// workspace is in view rather than the Hub, `isProjectInView()` whether it is on screen with a
// project, and `backToWorkspace(openMap)` brings it back for the rail's buttons (app.js).
// `onDraw(shown)` runs as the panes are drawn, with whether the map shows.
export function workspacePanes({
  state,
  codeEl,
  views,
  inWorkspace,
  isProjectInView,
  backToWorkspace,
  onDraw,
}) {
  // Whether the map shows (View > Map, Cmd-Shift-M), for this window's session, whether beside
  // the code or alone, and which of the two shows while they do not share the window.
  const mapMode = { open: false, shows: "map", beside: readChoice(MAP_BESIDE_KEY) === "true" };
  // Whether the file list drawer shows beside the activity bar (View > Files, Cmd-B).
  let filesOpen = true;
  let trayOpen = readChoice(TRAY_OPEN_KEY) !== "false";

  // Whether the window last had the room for the open map beside the code.
  let together = false;

  // Whether the code shows only because something was being written when the window narrowed.
  let codeKept = false;

  const layout = dividers({ onNarrow: drawNarrow, mapBeside: mapMode.beside });
  const { isNarrow } = layout;

  // Focus mode (docs/design.md, "Look and feel"): Cmd-\ hides the file list and the tray, and
  // the code column centers at a readable width. A pill in the corner keeps the open notes'
  // count and Send, which leaves focus mode for the send step. Nothing to focus on the welcome
  // screen.
  // The pill shows only in focus mode, by CSS: no code path can leave it behind. Every way out
  // goes through `leaveFocus`.
  function toggleFocus() {
    if (!isProjectInView()) return;

    if (inFocus()) {
      leaveFocus();

      return;
    }

    // The send step's ticks live in the tray, which focus mode hides: it closes first.
    views().tray.closeSend();
    movePanes(() => document.body.classList.add("focus-mode"));
    drawMapMode();

    // A control in a hidden pane would keep the keys.
    codeEl.focus();
  }

  function leaveFocus() {
    if (!inFocus()) return;
    movePanes(() => document.body.classList.remove("focus-mode"));
    drawMapMode();
  }

  // Eases the side panes while `change` opens or closes them, and only then (app.css,
  // `panes-moving`): a divider dragged by hand follows the pointer at once. The class goes 20 ms
  // after the 160 ms easing, which starts at the next style update: a busier main thread only
  // makes the panes snap to where they were going. The code pane redraws through its
  // ResizeObserver as its width changes.
  let panesSettle = null;
  function movePanes(change) {
    document.body.classList.add("panes-moving");
    change();
    clearTimeout(panesSettle);
    panesSettle = setTimeout(() => document.body.classList.remove("panes-moving"), 180);
  }

  function inFocus() {
    return document.body.classList.contains("focus-mode");
  }

  function setTrayOpen(open, { animate = true, persist = true } = {}) {
    const prev = trayOpen;
    trayOpen = open;
    if (!open) views().tray.closeSend();
    const apply = () => {
      document.body.classList.toggle("tray-collapsed", !open);
      const button = $("toggle-tray");
      button.setAttribute("aria-pressed", String(open));
      button.setAttribute("aria-label", open ? "Hide review sidebar" : "Show review sidebar");
      layout.setTrayOpen(open);
      views().tray.render();
    };
    if (animate && prev !== open) movePanes(apply);
    else apply();

    if (persist) saveChoice(TRAY_OPEN_KEY, String(open));
    if (!open && $("tray").contains(document.activeElement)) codeEl.focus();
  }

  $("toggle-tray").addEventListener("click", () => {
    if (!state.projectOpen || !inWorkspace()) return;
    leaveFocus();
    setTrayOpen(!trayOpen);
  });

  function setFilesOpen(open, { animate = true } = {}) {
    if (filesOpen === open) return;

    filesOpen = open;

    // The rail keeps its width: it shows the inbox in place of the file list.
    const apply = () => document.body.classList.toggle("files-collapsed", !open);
    if (animate) movePanes(apply);
    else apply();

    if (!open && $("sidebar").contains(document.activeElement)) codeEl.focus();
  }

  function showFiles() {
    leaveFocus();
    // The files are beside the code, not beside the map alone.
    if (isMapAlone()) showCode();
    setFilesOpen(true, { animate: false });
  }

  function toggleFiles() {
    if (backToWorkspace(false)) return;

    const hidden = inFocus();
    leaveFocus();

    // From the map alone, Code is where the code is.
    if (isMapAlone()) {
      showCode();
      codeEl.focus();

      return;
    }

    if (hidden) setFilesOpen(true);
    else setFilesOpen(!filesOpen);
  }

  $("toggle-files").addEventListener("click", toggleFiles);

  // Cmd-Shift-M: opens the map, or closes it; in a window too narrow for the map beside the code,
  // switches between the two, and the sidebar's Map button closes it. Focus mode hides the map,
  // so it gives way, and an open map shows again rather than closing unseen.
  function toggleMap() {
    if (backToWorkspace(true)) return;

    const hidden = inFocus();
    // Out of focus mode onto the map, which is what was asked for, in a narrow window too.
    if (hidden) mapMode.shows = "map";
    leaveFocus();
    if (!mapMode.open) setMapOpen(true);
    else if (hidden) views().map.focus();
    else if (isNarrow()) {
      mapMode.shows = mapMode.shows === "map" ? "code" : "map";
      drawMapMode();
      if (mapMode.shows === "map") views().map.focus();
      else codeEl.focus();
    } else setMapOpen(false);
  }

  function setMapOpen(open) {
    mapMode.open = open;
    mapMode.shows = "map";

    // The panes are fitted again for the map, and draw the mode through `drawMapMode`.
    layout.setMapOpen(open);
    if (open) views().map.focus();
  }

  $("toggle-map").addEventListener("click", () => {
    if (backToWorkspace(true)) return;
    leaveFocus();
    if (mapMode.open && isNarrow() && mapMode.shows !== "map") showMap();
    else setMapOpen(!mapMode.open);
  });

  // Beside the code, with its own divider, or in a view of its own.
  function setMapBeside(beside) {
    mapMode.beside = beside;
    mapMode.shows = "map";
    saveChoice(MAP_BESIDE_KEY, String(beside));
    // The map alone is what was asked for, not a window grown too narrow for both.
    together = false;
    layout.setMapBeside(beside);
  }

  // The window has, or no longer has, the room for the map beside the code. Side by side until
  // now, the code stays where something is being written on it or its notes are being sent: the
  // map would cover the note, and close the send step.
  function drawNarrow(narrow) {
    const writing = state.composer || state.send || views().changes.hasDraft();
    if (narrow && together && writing) {
      mapMode.shows = "code";
      codeKept = true;
    } else if (!narrow && codeKept) {
      // Wide again, both show: the next time it narrows with nothing written, the map does.
      mapMode.shows = "map";
      codeKept = false;
    }

    drawMapMode(narrow);
  }

  // Shows the map beside the code, or, in a narrow window, the one of them `mapMode.shows`.
  // Focus mode shows the code alone, whatever the window: the map waits, open, for its end.
  function drawMapMode(narrow = isNarrow()) {
    // The notes to send go out of sight with the code.
    if (state.send && isMapAlone()) views().tray.closeSend();
    const open = mapMode.open && !inFocus();
    const shown = open && (!narrow || mapMode.shows === "map");
    // In focus mode too, which hides the map only until it ends.
    together = mapMode.open && !narrow;
    $("map").hidden = !shown;
    $("code-pane").classList.toggle("map-full", open && narrow && mapMode.shows === "map");
    document.body.classList.toggle("map-alone", isMapAlone());
    onDraw(shown);
  }

  // Shows the map: out of focus mode, opened, and in a narrow window in place of the code.
  function showMap() {
    leaveFocus();
    if (!mapMode.open) setMapOpen(true);
    else if (isNarrow() && mapMode.shows !== "map") {
      mapMode.shows = "map";
      drawMapMode();
    }
  }

  // A narrow window showing the map alone gives the pane to the code, where a node's code shows.
  function showCode() {
    if (!mapMode.open || !isNarrow() || mapMode.shows === "code") return;
    mapMode.shows = "code";
    drawMapMode();
  }

  // Whether the map has the window to itself.
  function isMapAlone() {
    return mapMode.open && !inFocus() && isNarrow() && mapMode.shows === "map";
  }

  return {
    mapMode,
    isNarrow,
    loadLayout: layout.load,
    isTrayOpen: () => trayOpen,
    isMapAlone,
    inFocus,
    leaveFocus,
    toggleFocus,
    setTrayOpen,
    setFilesOpen,
    toggleFiles,
    showFiles,
    toggleMap,
    setMapOpen,
    setMapBeside,
    showMap,
    showCode,
  };
}
