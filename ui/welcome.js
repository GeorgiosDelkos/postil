// The projects screen.
//
// One window shows one project. Without one, or to switch, this screen lists the projects, the
// open one first with how it stands, and Open a folder; a folder dropped on the window opens too.
// Opening another project replaces the current one in the Rust process; the page then reloads,
// which resets everything it drew.

import { $ } from "./dom.js";
import { showToast } from "./toast.js";
import { welcomeMessage } from "./welcome-message.js";
import { projectList } from "./welcome-projects.js";

// How long an open waits for what must be saved first (`beforeSwitch`).
const SAVE_WAIT_MS = 2000;

// `state` is the page's state: the screen reads `projectOpen` and `repo`, and sets
// `switching` while a project opens. `guardDraft(action)` returns true when a draft must be
// saved first (app.js); `leaveFocus()` ends focus mode; `beforeSwitch()` runs as a project
// starts to open, and the open waits for what it returns; `codeEl` takes the focus when the
// screen hides; `onToggle()` runs as it shows or hides; `onQuestionDropped(path)` runs when the
// run question about opening `path` is left unanswered; `projectState()` says how the open
// project stands, `{ tone, text }`. `onSwitch()` shows this screen when the project's name is
// clicked, and `goBack()` leaves it for what it was shown over.

export function welcomeScreen({
  state,
  welcomeEl,
  codeEl,
  guardDraft,
  leaveFocus,
  beforeSwitch,
  onSwitch = null,
  goBack = null,
  onQuestionDropped = () => {},
  onRecentRemoved = () => {},
  onToggle = () => {},
  projectState = () => ({ tone: "work", text: "" }),
}) {
  const message = welcomeMessage({ onDropped: onQuestionDropped });
  const projects = projectList({
    state,
    welcomeEl,
    projectState,
    openProject: (path) => requestProject("api/open", path),
    chooseFolder,
    goBack: goBack ?? (() => hideWelcome()),
    onRemoved: onRecentRemoved,
  });

  // Checked before the dialog opens too, so a folder is never chosen only to be refused.
  function chooseFolder() {
    if (!guardDraft("opening another project")) window.ipc.postMessage("choose-folder");
  }

  // An open ended without a reload: what waited for it goes now (`state.whenSettled`).
  function settleSwitch() {
    state.switching = false;
    for (const waiting of (state.whenSettled ?? []).splice(0)) waiting();
  }

  // Asks the Rust process to open `path` (`api/open`), or to make it a git repository first
  // (`api/init`). On success the page reloads into the project. A draft note would be lost by
  // the reload, so the composer keeps the focus instead. Opening another project during a run
  // answers 409 unless the engineer chose what becomes of the run: `{ keepBackground: true }`
  // keeps it going, with its project, in the background; `{ stop: true }` stops it. Resolves
  // to true (reloading), "conflict" (the run question is showing), "busy" (another open is
  // under way, see `refuseWhileOpening`) or false (refused, or it failed). `answer` marks the
  // question's own buttons: any other open leaves the question standing unanswered, dropped.
  async function requestProject(
    route,
    path,
    { stop = false, keepBackground = false, answer = false } = {},
  ) {
    // One open at a time: a second click (Keep, then Stop) must not race the first.
    if (refuseWhileOpening()) return "busy";
    if (guardDraft("opening another project")) return false;
    if (!answer) message.drop();
    state.switching = true;
    let response;
    try {
      await settledOrLate(beforeSwitch());

      // The page answered while the save was waited for: a note begun meanwhile would be lost
      // by the reload, so it is asked about again before the open goes out.
      if (guardDraft("opening another project")) {
        settleSwitch();

        return false;
      }

      const body = JSON.stringify({ path, stop, keepBackground });
      response = await fetch(route, { method: "POST", body });
    } catch (error) {
      settleSwitch();
      showWelcome();
      message.show(path, `cannot open ${path}: ${error}`);

      return false;
    }

    if (response.ok) {
      window.ipc?.postMessage("maximize");
      location.reload();

      return true;
    }

    // Read while this open still holds the switch: another begun meanwhile would have this
    // one's answer drawn over its own.
    const why =
      response.status === 409
        ? ""
        : await response.text().catch((error) => `cannot open ${path}: ${error}`);
    settleSwitch();
    showWelcome();
    if (response.status === 409) {
      askAboutRun(route, path);

      return "conflict";
    }

    // 422: the folder is not in a repository, which `git init` can fix in place.
    const init = {
      label: "Make it a git repository",
      run: () => requestProject("api/init", path, { answer: true }),
    };
    message.show(path, why, response.status === 422 ? [init] : []);

    return false;
  }

  // WKWebView in wry shows no `confirm()` dialog, so the question is the screen's message.
  function askAboutRun(route, path) {
    const name = path.split("/").filter(Boolean).pop() ?? path;
    const question = `A run is in progress. Keep it running, or stop it, and open ${name}?`;
    message.show(path, question, [
      {
        label: "Keep it running and open",
        run: () => requestProject(route, path, { keepBackground: true, answer: true }),
      },
      {
        label: "Stop the run and open",
        run: () => requestProject(route, path, { stop: true, answer: true }),
      },
    ]);
  }

  // Waits for `work`, but at most `SAVE_WAIT_MS`: a save the server is slow to answer (its
  // workers busy) must not hold every open behind it. One that lands once the next project is
  // open is refused there (it names its project), a lost save of the open folders, which is
  // better than a window that can no longer change project.
  async function settledOrLate(work) {
    let timer;
    const late = new Promise((resolve) => (timer = setTimeout(resolve, SAVE_WAIT_MS)));
    try {
      await Promise.race([work, late]);
    } finally {
      clearTimeout(timer);
    }
  }

  // True, with a word to the engineer, while a project is opening: another open then would
  // race it, and a caller that keeps where to land (the Hub) must not overwrite that first.
  // Call it only to refuse something; it is not a quiet check.
  function refuseWhileOpening() {
    if (state.switching) showToast("Another project is opening.", "you");
    return state.switching;
  }

  function showWelcome() {
    leaveFocus();
    document.body.classList.add("welcome-mode");
    document.body.classList.toggle("no-project", !state.projectOpen);
    welcomeEl.hidden = false;

    // A question hidden with the screen (a draft to save first) still stands.
    message.showStanding();
    // With no project open, the list waits to be read: Open a folder alone would look like a
    // first run for a moment.
    if (projects.isKnown() || state.projectOpen) projects.draw();
    void projects.load();
    onToggle();
    projects.focusFirst();
  }

  // Leaving the screen (Escape, Back, the Hub) answers the question with neither choice. Not
  // so a hide while the screen is already hidden (a view shown for a draft to save first, which
  // `keepQuestion` hid it for), nor while an answer is on its way: its outcome decides.
  function hideWelcome({ keepQuestion = false } = {}) {
    const wasShown = !welcomeEl.hidden;
    if (!keepQuestion && wasShown && !state.switching) message.drop();
    document.body.classList.remove("welcome-mode");
    welcomeEl.hidden = true;
    message.hide();
    if (!wasShown) return;

    onToggle();
    codeEl.focus();
  }

  const openSwitcher = onSwitch ?? showWelcome;
  $("repo-name").addEventListener("click", () => openSwitcher());
  document.querySelector?.(".repo-pill")?.addEventListener("click", (event) => {
    if (event.target.closest("#repo-name")) return;
    openSwitcher();
  });

  return {
    show: showWelcome,
    hide: hideWelcome,
    isShown: () => !welcomeEl.hidden,
    key: projects.key,
    // The open project may stand another way now.
    refresh() {
      if (!welcomeEl.hidden) projects.draw();
    },
    loadRecent: projects.load,
    chooseFolder,
    requestProject,
    refuseWhileOpening,
    // Drops the question standing, if any: called by a caller that keeps what to do once a
    // project opens (the Hub) before it writes its own, which the drop would clear.
    dropQuestion: message.drop,
  };
}
