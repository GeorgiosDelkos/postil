// Projects and the welcome screen.
//
// One window shows one project. Without one, the welcome screen offers Open Folder, the
// recent projects, and dropping a folder on the window. Opening another project replaces the
// current one in the Rust process; the page then reloads, which resets everything it drew.

import { $, el, showToast } from "./dom.js";
import {
  dailyFallbackQuote,
  formatToday,
  greetingForHour,
  nextFallbackQuote,
} from "./welcome-quotes.js";

// How long an open waits for what must be saved first (`beforeSwitch`).
const SAVE_WAIT_MS = 2000;

// `state` is the page's state: the screen reads `projectOpen` and `repo`, and sets
// `switching` while a project opens. `guardDraft(action)` returns true when a draft must be
// saved first (app.js); `leaveFocus()` ends focus mode; `beforeSwitch()` runs as a project
// starts to open, and the open waits for what it returns; `codeEl` takes the focus when the
// screen hides; `onQuestionDropped(path)` runs when the run question about opening `path` is
// left unanswered.

export function welcomeScreen({
  state,
  welcomeEl,
  codeEl,
  guardDraft,
  leaveFocus,
  beforeSwitch,
  onBeforeShow = () => {},
  onQuestionDropped = () => {},
  onChooseReader = null,
  onChooseHub = null,
  loadQuote = null,
  hubSummary = null,
}) {
  let cachedUserName = null;
  let currentQuote = dailyFallbackQuote();
  let currentQuoteLive = false;
  let quoteLoadedOnce = false;
  let quoteBusy = false;
  let recentProjects = [];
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
    if (state.switching) showToast("Another project is opening.");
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

  function renderGreetingAndQuote() {
    const now = new Date();
    const eyebrow = $("welcome-eyebrow");
    if (eyebrow) {
      eyebrow.textContent = `${greetingForHour(now.getHours(), cachedUserName)} · ${formatToday(now)}`;
    }
    const quoteEl = $("welcome-quote-text");
    if (quoteEl) quoteEl.textContent = `“${currentQuote.quote}”`;
    const authorEl = $("welcome-quote-author");
    if (authorEl) authorEl.textContent = `— ${currentQuote.author}`;
    const badgeEl = $("welcome-quote-badge");
    if (badgeEl) badgeEl.textContent = currentQuoteLive ? "Live daily quote" : "Quote of the day";

    const readerChip = $("welcome-reader-chip");
    if (readerChip) {
      if (state.projectOpen && state.repo?.name) {
        readerChip.textContent = state.repo.branch
          ? `${state.repo.name} · ${state.repo.branch}`
          : state.repo.name;
      } else {
        readerChip.textContent = "Open a repository";
      }
    }
    const hubChip = $("welcome-hub-chip");
    if (hubChip) {
      const summary = hubSummary?.();
      hubChip.textContent = summary || "Issues, Plans & Work";
    }
  }

  async function refreshQuote({ fresh = false } = {}) {
    if (!loadQuote || quoteBusy) {
      if (fresh) {
        currentQuote = nextFallbackQuote(currentQuote.quote);
        currentQuoteLive = false;
        renderGreetingAndQuote();
      }
      return;
    }
    quoteBusy = true;
    const refreshBtn = $("welcome-quote-refresh");
    if (refreshBtn) refreshBtn.disabled = true;
    try {
      const data = await loadQuote({ fresh });
      if (data?.userName) cachedUserName = data.userName;
      if (data?.quote && data?.author) {
        currentQuote = { quote: data.quote, author: data.author };
        currentQuoteLive = Boolean(data.live);
      } else if (fresh) {
        currentQuote = nextFallbackQuote(currentQuote.quote);
        currentQuoteLive = false;
      }
      quoteLoadedOnce = true;
    } catch {
      if (fresh) {
        currentQuote = nextFallbackQuote(currentQuote.quote);
        currentQuoteLive = false;
      }
    } finally {
      quoteBusy = false;
      if (refreshBtn) refreshBtn.disabled = false;
      renderGreetingAndQuote();
    }
  }

  function showWelcome() {
    leaveFocus();
    document.body.classList.add("welcome-mode");
    welcomeEl.hidden = false;
    // A question hidden with the screen (a draft to save first) still stands.
    if (asking !== null) $("welcome-error").hidden = false;
    const back = $("welcome-back");
    back.hidden = !state.projectOpen;
    if (state.projectOpen) back.textContent = `Back to ${state.repo.name}`;
    renderGreetingAndQuote();
    if (loadQuote && !quoteLoadedOnce) {
      void refreshQuote({ fresh: false });
    }
    void loadRecentOnce();
    const primaryFocus = $("welcome-go-hub") ?? $("open-folder");
    primaryFocus?.focus();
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
    if (wasShown) codeEl.focus();
  }

  let recentPromise = null;
  function loadRecentOnce() {
    recentPromise = loadRecent();
    return recentPromise;
  }
  function homeShort(path) {
    return path.replace(/^\/Users\/[^/]+(?=\/|$)/, "~");
  }

  async function loadRecent() {
    const response = await fetch("api/recent");
    const projects = response.ok ? await response.json() : [];
    recentProjects = projects;
    const recentEl = $("recent");
    if (projects.length === 0) {
      recentEl.replaceChildren(el("div", "recent-empty", "Projects you open appear here."));
      return;
    }
    recentEl.replaceChildren(
      ...projects.map((project) => {
        const row = el("button", "recent-item");
        row.type = "button";
        row.disabled = !project.exists;
        // A letter mark, as the rail's inbox marks its rows (the Dusk board).
        const mark = el("span", "recent-mark", project.name.slice(0, 1).toUpperCase());
        mark.setAttribute("aria-hidden", "true");
        row.append(mark, el("span", "recent-name", project.name));
        const path = homeShort(project.path);
        const where = project.exists ? path : `${path} (moved or deleted)`;
        row.append(el("span", "recent-path", where));
        row.addEventListener("click", () => requestProject("api/open", project.path));
        return row;
      }),
    );
  }

  $("open-folder").addEventListener("click", chooseFolder);
  $("welcome-back").addEventListener("click", () => hideWelcome());
  $("welcome-quote-refresh")?.addEventListener("click", () => void refreshQuote({ fresh: true }));
  $("welcome-go-reader")?.addEventListener("click", async () => {
    if (onChooseReader) {
      if (!state.projectOpen && recentPromise) {
        await recentPromise.catch(() => {});
      }
      onChooseReader({
        firstRecent: recentProjects.find((project) => project.exists)?.path ?? null,
      });
    } else {
      hideWelcome();
    }
  });
  $("welcome-go-hub")?.addEventListener("click", async () => {
    if (onChooseHub) {
      if (!state.projectOpen && recentPromise) {
        await recentPromise.catch(() => {});
      }
      onChooseHub({
        firstRecent: recentProjects.find((project) => project.exists)?.path ?? null,
      });
    } else {
      hideWelcome();
    }
  });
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
    refreshHubSummary: () => {
      if (!welcomeEl.hidden) renderGreetingAndQuote();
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
