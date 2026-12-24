// The projects screen.
//
// One window shows one project. Without one, or to switch, this screen opens like a book: on
// the left page the greeting and the day's quote, on the right the projects as a table of
// contents, the open one lit by how it stands, and Open a folder; a folder dropped on the
// window opens too. Opening another project replaces the current one in the Rust process; the
// page then reloads, which resets everything it drew.

import { $, el } from "./dom.js";
import { showToast } from "./toast.js";
import { uiIcon } from "./ui-icons.js";
import { dailyFallbackQuote, dayLine, nextFallbackQuote, partOfDay } from "./welcome-quotes.js";

// How long an open waits for what must be saved first (`beforeSwitch`).
const SAVE_WAIT_MS = 2000;
// How long the screen's parts take to come in as it shows (cockpit.css, `.is-arriving`).
const ARRIVE_MS = 900;
// The projects a digit opens.
const NUMBERED = 9;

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
  onRecentRemoved = () => {},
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
  let arriving = null;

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
          if (outcome === false && shown === drawn) {
            for (const each of buttons) each.disabled = false;
            // Disabled, it lost the focus it answered with.
            if (!document.activeElement || document.activeElement === document.body) {
              button.focus();
            }
          }
        }

        return outcome;
      };
      // Return held down from what asked (a project's line) must not answer as well.
      button.addEventListener("keydown", (event) => {
        if (event.repeat && (event.key === "Enter" || event.key === " ")) event.preventDefault();
      });

      return button;
    });
    $("welcome-error-actions").replaceChildren(...buttons);

    // The answer most asked for is one Return away.
    buttons[0]?.focus();
  }

  function drawGreeting() {
    // Nowhere yet, before the first project.
    const said = recentProjects.length === 0 && recentKnown ? "Welcome" : "Where were we";
    const mark = said === "Welcome" ? "." : "?";
    $("welcome-title").textContent = userName ? `${said}, ${userName}${mark}` : `${said}${mark}`;
    drawQuote();
  }

  // The quote as an epigraph: its words, who said them, and that another can be asked for.
  // Drawn only when it changed, so that what comes in with it comes in once.
  let quoteDrawn = null;
  function drawQuote() {
    const words = `${currentQuote.quote}\n${currentQuote.author}`;
    if (quoteDrawn === words) return;

    quoteDrawn = words;
    const by = el("span", "welcome-quote-by");
    by.append(
      el("span", "welcome-quote-author", `— ${currentQuote.author}`),
      el("span", "welcome-quote-more", "Another"),
    );
    $("welcome-quote").replaceChildren(
      el("span", "welcome-quote-text", `“${currentQuote.quote}”`),
      by,
    );
  }

  // The hour colours the page, and the day stands over the greeting.
  function drawDay(now = new Date()) {
    const part = partOfDay(now);
    for (const each of ["morning", "afternoon", "evening", "night"]) {
      welcomeEl.classList.remove(`at-${each}`);
    }

    welcomeEl.classList.add(`at-${part}`);
    $("welcome-day").textContent = dayLine(now);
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
    if (state.projectOpen) document.body.classList.remove("no-project");
    else document.body.classList.add("no-project");
    const wasHidden = welcomeEl.hidden;
    welcomeEl.hidden = false;

    // A question hidden with the screen (a draft to save first) still stands.
    if (asking !== null) $("welcome-error").hidden = false;
    // The parts come in one after another, once: what is drawn again later stands still, as
    // does a screen shown again while it shows (an open that failed).
    if (wasHidden) {
      welcomeEl.classList.add("is-arriving");
      clearTimeout(arriving);
      arriving = setTimeout(() => welcomeEl.classList.remove("is-arriving"), ARRIVE_MS);
      arriving.unref?.();
    }

    drawDay();
    drawGreeting();
    if (loadQuote && !quoteLoadedOnce) void refreshQuote();
    // With no project open, the list waits to be read: Open a folder alone would look like a
    // first run for a moment.
    if (recentKnown || state.projectOpen) drawProjects();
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
    clearTimeout(arriving);
    welcomeEl.classList.remove("is-arriving");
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

  // The folder `path` is in: the name stands before it on the line already.
  function folderOf(path) {
    return path.replace(/\/[^/]*\/?$/, "") || "/";
  }

  // A line of the contents: `number` (the digit that opens it, or none), a light with `icon`
  // in it, `name`, and after the dots `where` it is or how it stands; `title` is its hover
  // text.
  function tile({ icon, tone = "rest", number = "", name, where = "", title, run }) {
    const node = el("button", `project-tile tone-${tone}`);
    node.type = "button";
    node.title = title;
    const light = el("span", "orb");
    light.append(uiIcon(icon));
    const dots = el("span", "project-dots");
    dots.setAttribute("aria-hidden", "true");
    node.append(
      el("span", "project-number", number),
      light,
      el("span", "tile-name", name),
      dots,
      el("span", "project-where", where),
    );
    node.addEventListener("click", run);

    return node;
  }

  // The button of a line of the contents: the line itself, or the one in its slot.
  function tileOf(entry) {
    return entry?.classList?.contains?.("project-slot") ? entry.firstElementChild : entry;
  }

  // The keys of the screen: a digit opens the project it numbers, and the arrows move down and
  // up the contents. Returns whether the key was one of them.
  function key(event) {
    if (event.metaKey || event.ctrlKey || event.altKey) return false;

    // A key typed into a field is the field's.
    const target = event.target;
    if (target?.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(target?.tagName ?? "")) {
      return false;
    }

    const entries = [...$("recent").children];
    if (/^[1-9]$/.test(event.key)) {
      // A key held down opens once, and nothing opens over a project that is opening.
      if (event.repeat || state.switching) return false;

      const node = tileOf(entries[Number(event.key) - 1]);
      // The last line is Open a folder, which has no number.
      if (!node || node === entries.at(-1) || node.disabled) return false;

      event.preventDefault?.();
      node.click();

      return true;
    }

    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (!step || entries.length === 0) return false;

    event.preventDefault?.();
    const at = entries.findIndex(
      (entry) => entry === document.activeElement || entry.contains?.(document.activeElement),
    );
    const next = at < 0 ? (step > 0 ? 0 : entries.length - 1) : at + step;
    focusTile(entries[Math.max(0, Math.min(entries.length - 1, next))]);

    return true;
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
      onRecentRemoved(path);
      if (gen !== recentGen && removing.size === 0) void loadRecent();
    } catch (error) {
      removing.delete(path);
      showToast(`Could not remove project: ${error}`, "fail");
      drawProjects(focusAt);
    }
  }

  // The contents: the open project first, the others as they were opened last, and Open a
  // folder. With none of them yet, opening one is all the page asks for (`is-first`).
  function drawProjects(restoreFocusAt = -1) {
    const recentEl = $("recent");
    const here = state.projectOpen ? state.repo : null;
    const isHere = ({ path }) => path === here?.root;
    const others = recentProjects.filter((project) => !isHere(project));

    // The open project takes the first number.
    const numberAt = (index) => (index < NUMBERED ? String(index + 1) : "");
    const tiles = others.map((project, index) => {
      const path = homeShort(project.path);
      const slot = el("div", `project-slot${project.exists ? "" : " is-missing"}`);
      const node = tile({
        icon: "folder",
        number: numberAt(index + (here ? 1 : 0)),
        name: project.name,
        where: project.exists ? folderOf(path) : "Moved or deleted",
        title: project.exists ? path : `${path}\nMoved or deleted`,
        run: () => requestProject("api/open", project.path),
      });
      node.disabled = !project.exists;
      const remove = el("button", "project-remove");
      remove.type = "button";
      remove.disabled = removing.has(project.path);
      const label = `Remove ${project.name} from Projects and the Hub`;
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

      // "Open now" says the tile is the project open, not what opening it does (#364).
      const where = text ? `Open now · ${text}` : "Open now";
      const node = tile({ icon: "folder", tone, number: "1", name: here.name, where, title, run });
      node.setAttribute("aria-current", "true");
      tiles.unshift(node);
    }

    const open = tile({
      icon: "plus",
      name: "Open a folder…",
      where: "⌘O",
      title: "Open a folder, or drop one on the window (⌘O)",
      run: chooseFolder,
    });
    open.id = "open-folder";
    tiles.push(open);
    const at = [...recentEl.children].findIndex(
      (child) => child === document.activeElement || child.contains?.(document.activeElement),
    );
    recentEl.replaceChildren(...tiles);
    const first = recentKnown && tiles.length === 1;
    if (first) welcomeEl.classList.add("is-first");
    else welcomeEl.classList.remove("is-first");

    $("welcome-label").textContent = first ? "Begin" : "Projects";
    $("welcome-keys").replaceChildren(...keyHints(first, Boolean(here)));
    if (at >= 0) {
      focusTile(tiles[Math.min(at, tiles.length - 1)]);
    } else if (
      restoreFocusAt >= 0 &&
      (!document.activeElement || document.activeElement === document.body)
    ) {
      focusTile(tiles[Math.min(restoreFocusAt, tiles.length - 1)]);
    }
  }

  // What the keys do here, under the contents.
  function keyHints(first, open) {
    const hint = (keys, text) => {
      const node = el("span", "welcome-key");
      node.append(...keys.map((each) => el("kbd", "", each)), text);
      return node;
    };
    if (first) return [hint(["⌘O"], "or drop a folder anywhere on the window")];

    const hints = [hint(["1–9"], "open"), hint(["↑", "↓"], "move")];
    if (open) hints.push(hint(["esc"], "back"));

    return hints;
  }

  async function loadRecent() {
    const gen = ++recentGen;
    const response = await fetch("api/recent");
    if (gen !== recentGen || removing.size > 0) return;

    recentProjects = response.ok ? await response.json() : [];
    const waited = !recentKnown && !state.projectOpen;
    recentKnown = response.ok;
    drawGreeting();
    drawProjects();

    // Nothing was drawn to take the focus as the screen showed.
    if (waited && !welcomeEl.hidden) focusTile($("recent").firstElementChild);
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
    key,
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
