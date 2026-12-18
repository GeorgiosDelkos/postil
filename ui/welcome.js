// The projects screen.
//
// One window shows one project. Without one, or to switch, this screen shows the projects as
// tiles, the open one lit by how it stands, and Open Folder; a folder dropped on the window
// opens too. Opening another project replaces the current one in the Rust process; the page
// then reloads, which resets everything it drew.

import { $, el, showToast, uiIcon } from "./dom.js";
import { dailyFallbackQuote, nextFallbackQuote } from "./welcome-quotes.js";

// How long an open waits for what must be saved first (`beforeSwitch`).
const SAVE_WAIT_MS = 2000;

// `state` is the page's state: the screen reads `projectOpen` and `repo`, and sets
// `switching` while a project opens. `guardDraft(action)` returns true when a draft must be
// saved first (app.js); `leaveFocus()` ends focus mode; `beforeSwitch()` runs as a project
// starts to open, and the open waits for what it returns; `codeEl` takes the focus when the
// screen hides; `onToggle()` runs as it shows or hides; `onQuestionDropped(path)` runs when the
// run question about opening `path` is left unanswered; `projectState()` says how the open
// project stands, `{ tone, text }`.

export function welcomeScreen({
  state,
  welcomeEl,
  codeEl,
  guardDraft,
  leaveFocus,
  beforeSwitch,
  onBeforeShow = () => {},
  onQuestionDropped = () => {},
  onToggle = () => {},
  loadQuote = null,
  projectState = () => ({ tone: "work", text: "" }),
}) {
  let userName = null;
  let currentQuote = dailyFallbackQuote();
  let quoteLoadedOnce = false;
  let quoteBusy = false;
  let recentProjects = [];
  // Whether the list was read: empty before that says nothing.
  let recentKnown = false;
  let recentGen = 0;
  const removing = new Set();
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
    if (!answer) dropQuestion();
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
      showWelcomeError(path, `cannot open ${path}: ${error}`);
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
      // WKWebView in wry shows no `confirm()` dialog, so the question is the welcome error.
      const name = path.split("/").filter(Boolean).pop() ?? path;
      const question = `A run is in progress. Keep it running, or stop it, and open ${name}?`;
      showWelcomeError(path, question, [
        {
          label: "Keep it running and open",
          run: () => requestProject(route, path, { keepBackground: true, answer: true }),
        },
        {
          label: "Stop the run and open",
          run: () => requestProject(route, path, { stop: true, answer: true }),
        },
      ]);
      return "conflict";
    }
    // 422: the folder is not in a repository, which `git init` can fix in place.
    const init = {
      label: "Make it a git repository",
      run: () => requestProject("api/init", path, { answer: true }),
    };
    showWelcomeError(path, why, response.status === 422 ? [init] : []);
    return false;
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

  // Counts the messages drawn, so an answer knows whether its question is still the one shown;
  // `asking` is the project the message drawn last asks about, still to answer, or null.
  let drawn = 0;
  let asking = null;

  // Shows `text` on the welcome screen, with a button for each of `actions` (`{ label, run }`),
  // the first the one most asked for. Pressing one disables them all: they are answers to one
  // question, and the next message draws its own. An answer refused before it was sent (a
  // draft to save first) draws none, so the buttons come back, as they do when it fails.
  // `path` is the project the message is about: a question about another replaces the one
  // standing, which is dropped; one about the same project (a 422 after a 409) goes on from it.
  function showWelcomeError(path, text, actions = []) {
    const shown = ++drawn;
    if (actions.length === 0 || asking !== path) dropQuestion();
    asking = actions.length > 0 ? path : null;
    $("welcome-error").hidden = false;
    $("welcome-error-text").textContent = text;
    const buttons = actions.map(({ label, run }, index) => {
      const button = el("button", index === 0 ? "button primary" : "button", label);
      button.type = "button";
      button.onclick = async () => {
        for (const each of buttons) each.disabled = true;
        let outcome = false;
        try {
          outcome = await run();
        } finally {
          if (outcome === false && shown === drawn)
            for (const each of buttons) each.disabled = false;
        }
        return outcome;
      };
      return button;
    });
    $("welcome-error-actions").replaceChildren(...buttons);
  }

  function drawGreeting() {
    // Nowhere yet, before the first project.
    const said = recentProjects.length === 0 && recentKnown ? "Welcome" : "Where were we";
    const mark = said === "Welcome" ? "." : "?";
    $("welcome-title").textContent = userName ? `${said}, ${userName}${mark}` : `${said}${mark}`;
    $("welcome-quote").textContent = `“${currentQuote.quote}” ${currentQuote.author}`;
  }

  // Reads the day's quote, or with `fresh` another; one of the page's own without an answer.
  async function refreshQuote({ fresh = false } = {}) {
    if (quoteBusy) return;
    quoteBusy = true;
    let data = null;
    try {
      data = await loadQuote?.({ fresh });
      quoteLoadedOnce = true;
    } catch {
      // The page has quotes of its own.
    }
    quoteBusy = false;
    if (data?.userName) userName = data.userName;
    if (data?.quote && data?.author) currentQuote = { quote: data.quote, author: data.author };
    else if (fresh) currentQuote = nextFallbackQuote(currentQuote.quote);
    drawGreeting();
  }

  function showWelcome() {
    leaveFocus();
    document.body.classList.add("welcome-mode");
    welcomeEl.hidden = false;
    // A question hidden with the screen (a draft to save first) still stands.
    if (asking !== null) $("welcome-error").hidden = false;
    drawGreeting();
    if (loadQuote && !quoteLoadedOnce) void refreshQuote();
    drawProjects();
    void loadRecent();
    onToggle();
    focusTile($("recent").firstElementChild);
  }

  // Leaves the question standing, if one is, unanswered: it is not asked again, and what
  // waited on it is dropped.
  // Its buttons go with it: one clicked after would answer a question no longer asked, the
  // Hub's waiting launch already let go (`onQuestionDropped`).
  function dropQuestion() {
    if (asking === null) return;
    const path = asking;
    asking = null;
    $("welcome-error").hidden = true;
    $("welcome-error-actions").replaceChildren();
    onQuestionDropped(path);
  }

  // Leaving the screen (Escape, Back, the Hub) answers the question with neither choice. Not
  // so a hide while the screen is already hidden (a view shown for a draft to save first, which
  // `keepQuestion` hid it for), nor while an answer is on its way: its outcome decides.
  function hideWelcome({ keepQuestion = false } = {}) {
    const wasShown = !welcomeEl.hidden;
    if (!keepQuestion && wasShown && !state.switching) dropQuestion();
    document.body.classList.remove("welcome-mode");
    welcomeEl.hidden = true;
    $("welcome-error").hidden = true;
    if (!wasShown) return;
    onToggle();
    codeEl.focus();
  }

  function homeShort(path) {
    return path.replace(/^\/Users\/[^/]+(?=\/|$)/, "~");
  }

  // A light with `icon` in it over `name`; the rest is `title`, its hover text.
  function tile({ icon, tone = "rest", name, title, run }) {
    const node = el("button", `tile project-tile tone-${tone}`);
    node.type = "button";
    node.title = title;
    const light = el("span", "orb");
    light.append(uiIcon(icon));
    node.append(light, el("span", "tile-name", name));
    node.addEventListener("click", run);
    return node;
  }

  function focusTile(entry) {
    if (!entry) return;
    if (entry.classList?.contains?.("project-slot")) {
      const target = entry.firstElementChild?.disabled
        ? entry.lastElementChild
        : entry.firstElementChild;
      target?.focus?.();
      return;
    }
    entry.focus?.();
  }

  async function removeRecent(path, button) {
    if (removing.has(path)) return;
    const recentEl = $("recent");
    const slot = button.parentElement;
    const active = document.activeElement;
    const hadFocus = active === button || (slot && (active === slot || slot.contains?.(active)));
    const focusAt = hadFocus ? [...recentEl.children].indexOf(slot) : -1;
    removing.add(path);
    const gen = ++recentGen;
    button.disabled = true;
    try {
      const response = await fetch(`api/recent?path=${encodeURIComponent(path)}`, {
        method: "DELETE",
      });
      if (!response.ok) {
        const why = await response.text().catch(() => `HTTP ${response.status}`);
        removing.delete(path);
        showToast(why || "Could not remove project.", "fail");
        drawProjects(focusAt);
        return;
      }
      const next = await response.json();
      removing.delete(path);
      if (gen === recentGen && removing.size === 0) {
        recentProjects = next;
      } else {
        recentProjects = recentProjects.filter((project) => project.path !== path);
      }
      drawGreeting();
      drawProjects(focusAt);
      if (gen !== recentGen && removing.size === 0) void loadRecent();
    } catch (error) {
      removing.delete(path);
      showToast(`Could not remove project: ${error}`, "fail");
      drawProjects(focusAt);
    }
  }

  // The tiles: the open project first, the others as they were opened last, and Open.
  function drawProjects(restoreFocusAt = -1) {
    const recentEl = $("recent");
    const here = state.projectOpen ? state.repo : null;
    const isHere = ({ path }) => path === here?.root;
    const others = recentProjects.filter((project) => !isHere(project)).slice(0, here ? 10 : 11);
    const tiles = others.map((project) => {
      const path = homeShort(project.path);
      const slot = el("div", `project-slot${project.exists ? "" : " is-missing"}`);
      const node = tile({
        icon: "folder",
        name: project.name,
        title: project.exists ? path : `${path}\nMoved or deleted`,
        run: () => requestProject("api/open", project.path),
      });
      node.disabled = !project.exists;
      const remove = el("button", "project-remove");
      remove.type = "button";
      remove.disabled = removing.has(project.path);
      const label = `Remove ${project.name} from recent projects`;
      remove.title = label;
      remove.setAttribute("aria-label", label);
      remove.append(uiIcon("close"));
      remove.addEventListener("click", () => void removeRecent(project.path, remove));
      slot.append(node, remove);
      return slot;
    });
    if (here) {
      const { tone, text } = projectState();
      const title = [homeShort(here.root ?? ""), text].filter(Boolean).join("\n");
      const run = () => hideWelcome();
      const node = tile({ icon: "folder", tone, name: here.name, title, run });
      node.setAttribute("aria-current", "true");
      tiles.unshift(node);
    }
    const open = tile({
      icon: "plus",
      name: "Open",
      title: "Open a folder, or drop one on the window (⌘O)",
      run: chooseFolder,
    });
    open.id = "open-folder";
    tiles.push(open);
    const at = [...recentEl.children].findIndex(
      (child) => child === document.activeElement || child.contains?.(document.activeElement),
    );
    recentEl.replaceChildren(...tiles);
    if (at >= 0) {
      focusTile(tiles[Math.min(at, tiles.length - 1)]);
    } else if (
      restoreFocusAt >= 0 &&
      (!document.activeElement || document.activeElement === document.body)
    ) {
      focusTile(tiles[Math.min(restoreFocusAt, tiles.length - 1)]);
    }
  }

  async function loadRecent() {
    const gen = ++recentGen;
    const response = await fetch("api/recent");
    if (gen !== recentGen || removing.size > 0) return;
    recentProjects = response.ok ? await response.json() : [];
    recentKnown = response.ok;
    drawGreeting();
    drawProjects();
  }

  $("welcome-quote").addEventListener("click", () => void refreshQuote({ fresh: true }));
  const openSwitcher = () => {
    onBeforeShow();
    showWelcome();
  };
  $("repo-name").addEventListener("click", openSwitcher);
  document.querySelector?.(".repo-pill")?.addEventListener("click", (event) => {
    if (event.target.closest("#repo-name")) return;
    openSwitcher();
  });

  return {
    show: showWelcome,
    hide: hideWelcome,
    isShown: () => !welcomeEl.hidden,
    // The open project may stand another way now.
    refresh() {
      if (!welcomeEl.hidden) drawProjects();
    },
    loadRecent,
    chooseFolder,
    requestProject,
    refuseWhileOpening,
    // Drops the question standing, if any: called by a caller that keeps what to do once a
    // project opens (the Hub) before it writes its own, which the drop would clear.
    dropQuestion,
  };
}
