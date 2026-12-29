// The page's keyboard. Cmd-Q, Cmd-W, Cmd-O, Cmd-Shift-O, Cmd-P, Cmd-B, Cmd-Shift-M, Cmd-Shift-U,
// Cmd-, and Cmd-\ belong to the menu bar (src/menu.rs), which calls `window.postil.menu`. The page
// leaves them alone, so each shortcut is defined once.

import { isComposing } from "./dom.js";
import { escapeAction } from "./run.js";

// What Space presses or chooses where it has the focus: a list and its rows are no controls.
const PRESSED_BY_SPACE = 'button, a, summary, [role]:not([role="list"], [role="listitem"])';

// Listens to the keys. `views` are the page's own views and `go` what moves between them, both
// from app.js.
export function pageKeys({ state, codeEl, views, go }) {
  const { code, changes, files, tray, runs, runsMain, map, hub, plan, welcome } = views;
  const { finder, mru, pathNote } = views;
  const { goToTimeline, goToCode, goToMap, hideHub, showFiles, showCode, leaveProjects } = go;
  const { inWorkspace, inFocus, isMapAlone, isTrayOpen, leaveFocus, setTrayOpen } = go;

  window.addEventListener("keydown", (event) => {
    // A key that picks or cancels an input method's candidate (Japanese, Chinese) is the input
    // method's: as a command, Escape would throw away the draft it was typed in.
    if (isComposing(event)) return;
    // A dialog and the welcome screen cover the panes: their keys must not act on what cannot be
    // seen. Each dialog handles its own keys (Escape closes it).
    if (document.querySelector("dialog[open]")) return;

    const goThere = commandAnywhere(event);
    if (goThere) {
      event.preventDefault();
      goThere();
    } else if (welcome.isShown()) {
      if (event.key === "Escape") leaveProjects();
      else welcome.key(event);
    } else if (event.metaKey && event.altKey && event.code === "KeyB") {
      event.preventDefault();
      if (!inWorkspace() || !state.projectOpen) return;

      leaveFocus();
      setTrayOpen(!isTrayOpen());
    } else if (hub.isShown()) {
      hubKey(event);
    } else {
      workspaceKey(event);
    }
  });

  // What a key does in every view, or null. A `keydown` a script made, not a key, has no `key`: it
  // is no command, and must not throw.
  function commandAnywhere(event) {
    if (!event.metaKey) return null;

    const key = event.key?.toLowerCase();
    if (key === "1") return goToTimeline;
    if (key === "2") return goToCode;
    if (key === "3") return goToMap;
    if (key === "k" && !event.shiftKey) return () => finder.open();
    if (!state.projectOpen) return null;
    if (key === "e" && !event.shiftKey) return () => mru.open();
    if (key === "f" && event.shiftKey) return searchFiles;

    return null;
  }

  function searchFiles() {
    hideHub();
    welcome.hide();
    showFiles();
    files.openSearch();
  }

  function hubKey(event) {
    if (isTyping(event)) {
      // Out of the box first; what is typed in it stays.
      if (event.key === "Escape") event.target.blur();

      return;
    }

    if (runsMain.isEmbedded() && runs.keydown(event)) return;

    if (event.key === "Escape" && (plan.closeDrawer() || runsMain.closeDrawer() || hub.back())) {
      event.preventDefault();
    } else if (
      event.key === " " &&
      (!event.target.closest(PRESSED_BY_SPACE) || hub.leavesSpace(event.target))
    ) {
      event.preventDefault();
      hub.openNext();
    } else if (event.target === document.body && !hasModifier(event) && hub.enterLine(event.key)) {
      event.preventDefault();
    }
  }

  // The keys of the Code workspace: the code, what covers it, the tray and the map.
  function workspaceKey(event) {
    const prompting = Boolean(state.send?.preview);

    // Cmd-F finds in the open file (or open diff, or the map alone), and Cmd-G goes to a line.
    const find = { f: "", g: ":" }[event.key?.toLowerCase()];
    if (event.metaKey && !event.shiftKey && find !== undefined && openFind(find, prompting)) {
      event.preventDefault();

      return;
    }

    if (event.key === "Enter" && event.metaKey && event.shiftKey) {
      event.preventDefault();
      if (state.send) tray.sendNotes();
      else if (state.projectOpen) {
        setTrayOpen(true, { animate: false });
        tray.openSend();
      }

      return;
    }

    const typing = isTyping(event);

    // Cmd-[ and Cmd-] go back and forward through the places jumped from and to (code-view.js).
    // Claimed even when they do nothing, so WebKit never takes them for page history.
    if (event.metaKey && (event.key === "[" || event.key === "]")) {
      event.preventDefault();
      if (!typing && !prompting && !changes.isOpen() && !isMapAlone())
        code.stepHistory(event.key === "[" ? -1 : 1);

      return;
    }

    // `a`, Shift-`a` and `r` answer a permission request only while the Run tab is visible.
    const runShown = state.tab === "run" && !inFocus() && isTrayOpen() && !isMapAlone();
    if (runShown && !typing && !state.composer && runs.keydown(event)) return;

    if (event.key === "Escape") {
      escapeKey(event, typing, runShown);

      return;
    }

    // The prompt, or the map, covers the code: no key acts on what is behind it.
    if (typing || prompting || isMapAlone()) return;

    if (event.key === "c" && event.metaKey) {
      // With the changes view over the code, Cmd-C copies what is selected in the view, as
      // the page would.
      const copies = state.file && state.selection && !changes.isOpen();
      if (copies && code.copyLines()) event.preventDefault();
    } else if ((event.key === "c" || event.key === "q") && !event.metaKey && !event.ctrlKey) {
      writeKey(event, event.key === "q" ? "ask" : "note");
    }
  }

  // Opens the find box of what is on screen with `find` in it. Returns whether the key is claimed:
  // it is over the map alone, which has no lines to go to.
  function openFind(find, prompting) {
    if (isMapAlone()) {
      if (find === "") map.openFind();

      return true;
    }

    if (prompting) return false;

    if (changes.isOpen()) {
      if (find !== "") return false;

      changes.openFind();

      return true;
    }

    if (!state.file) return false;

    code.openFind(find);

    return true;
  }

  // Escape closes what is on top, one thing at a time (run.js, `escapeAction`).
  function escapeKey(event, typing, runShown) {
    if (code.closeFind() || changes.closeFind()) {
      event.preventDefault();

      return;
    }

    // A jump still waiting for the index is not wanted any more.
    code.cancelJump();

    // Behind the map alone, a note being written or a diff is not closed unseen: it comes back.
    if (isMapAlone() && !typing && !map.showsChangeMap() && (state.composer || changes.isOpen())) {
      event.preventDefault();
      showCode();
      if (state.composer) state.composer.node.querySelector("textarea").focus();
      else codeEl.focus();

      return;
    }

    // In another text box (the map's search) Escape is that box's: a note being written is
    // not thrown away by it. An empty composer may close from anywhere.
    const composerHeld =
      Boolean(state.composer) &&
      (!typing || state.composer.node.contains(event.target) || !state.composer.text.trim());
    const action = escapeAction({
      focusMode: inFocus(),
      composer: composerHeld,
      send: Boolean(state.send),
      changes: changes.isOpen(),
      changeMap: map.showsChangeMap(),
      selection: Boolean(state.selection),
      // Only a run on screen: one that goes on behind the notes is not stopped unseen.
      live: runShown && runs.live(),
      // A box of the changes view's own (its inline composer) is the view's: Escape there
      // closes it, as anywhere in it.
      typing: typing && !event.target.closest("#changes-view"),
    });
    if (action === "leave-focus") leaveFocus();
    else if (action === "close-composer") code.closeComposer({ save: false });
    else if (action === "close-send") tray.closeSend();
    else if (action === "close-changes") changes.close();
    else if (action === "leave-change-map") map.leaveChangeMap();
    else if (action === "clear-selection") code.clearSelection();
    // Stop asks once more: Escape held down presses it once, never twice (issue #364).
    else if (action === "stop" && !event.repeat) runs.stop();
  }

  // On a row of the file list, which the changes view leaves in sight, a note on (or a question
  // about) that whole file or folder; else on the selected lines, unless the changes view covers
  // them.
  function writeKey(event, intent) {
    const options = intent === "ask" ? { intent } : undefined;
    const row = files.focusedRow();
    if (row) {
      event.preventDefault();
      pathNote.open(row.path, row.target, options);
    } else if (!changes.isOpen()) {
      event.preventDefault();
      const onFile = (path) => pathNote.open(path, "file", options);
      if (code.isRendered() && state.file) onFile(state.file.path);
      else code.noteHere(intent === "ask" ? "ask" : "change", onFile, { keys: true });
    }
  }
}

const hasModifier = (event) => event.metaKey || event.ctrlKey || event.altKey || event.shiftKey;

// Whether the key goes into a text box, or a dropdown: its letters jump to an option.
function isTyping(event) {
  return event.target.matches("input, textarea, select, [contenteditable]");
}
