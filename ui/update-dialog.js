// The app's own updates (src/update.rs): the sheet Postil › Check for Updates… opens, and the
// check the page makes by itself, which says a few words when a newer release exists. Whether
// a download may be installed is the app's decision, never the page's (docs/updates.md).

import { pill } from "./cockpit-parts.js";
import { el, webUrl } from "./dom.js";
import { showToast } from "./toast.js";
import { markdownView } from "./markdown-view.js";
import { sheet } from "./sheet.js";
import { updateNotice, updateScreen } from "./update.js";

// How often the page asks for a background check, in ms. The app asks GitHub at most once a
// day, and not at all when the setting is off; the rest of these are answered from memory.
const ASK_EVERY = 60 * 60 * 1000;

// The reply of `route`, or a throw with what the app said.
async function ask(route, method = "POST") {
  const response = await fetch(route, { method });
  if (!response.ok) throw new Error(await response.text());
  return response.json();
}

// How often the page asks how an install it did not begin is going, in ms.
const FOLLOW_EVERY = 2000;

// `dialogEl` becomes the sheet. `blocked()` says whether a draft note keeps the app from
// quitting, sending the engineer to it; `quit()` closes the app.
export function updateDialog(dialogEl, { blocked, quit }) {
  const ui = { phase: "idle", view: null, error: "", during: "", told: null, following: false };
  const frame = sheet({ dialogEl, title: "Software Update", small: true });

  function draw() {
    const screen = updateScreen(ui);
    const says = screen.lines.map((line, index) => {
      const failed = screen.failed && index === screen.lines.length - 1;
      const say = el("p", failed ? "update-say is-failed" : "update-say", line);
      if (failed) say.setAttribute("role", "alert");

      return say;
    });
    frame.body.replaceChildren(...says);
    frame.body.setAttribute("aria-busy", String(screen.busy));
    if (screen.notes) {
      frame.body.append(markdownView(screen.notes, "update-notes", { files: false }));
    }

    const foot = [];
    if (webUrl(screen.link)) {
      // An https link opens in the browser (src/shell.rs, the navigation handler).
      const link = el("a", "md-link update-link", "Release page ↗");
      link.href = webUrl(screen.link);
      link.rel = "noopener noreferrer";
      foot.push(link);
    }

    if (screen.action === "retry") foot.push(pill("Try again", () => void check(), { main: true }));
    if (screen.action === "install") {
      foot.push(pill("Install", () => void install(), { main: true, icon: "download" }));
    }

    if (screen.action === "relaunch") {
      foot.push(pill("Relaunch", () => void relaunch(), { main: true, icon: "refresh" }));
    }

    frame.foot.replaceChildren(...foot);
  }

  // One request at a time: `phase` is "idle" between them.
  async function run(phase, route) {
    if (ui.phase !== "idle") return;

    Object.assign(ui, { phase, error: "", during: "" });
    draw();
    try {
      ui.view = await ask(route);
    } catch (error) {
      Object.assign(ui, { error: error.message ?? String(error), during: phase });
    }

    ui.phase = "idle";
    draw();
    follow();
  }

  // An install this page did not begin (one begun before a reload) is asked about until it
  // ends: the app says so in every reply, and the sheet shows it as under way meanwhile.
  function follow() {
    if (ui.following || ui.phase !== "idle" || !ui.view?.installing) return;
    ui.following = true;
    setTimeout(async () => {
      ui.following = false;
      if (ui.phase !== "idle") return;

      try {
        ui.view = await ask("api/update", "GET");
      } catch {
        // The app could not be asked: what was known stands, and it is asked again.
      }

      if (frame.isOpen()) draw();
      follow();
    }, FOLLOW_EVERY);
  }

  // The engineer's own check: asks GitHub now, and says what it found, or why it could not.
  async function check() {
    frame.open();
    await run("checking", "api/update/check");
  }

  async function install() {
    await run("installing", "api/update/install");
    // Closed meanwhile: the outcome still counts.
    if (!frame.isOpen()) {
      if (ui.error) showToast(`The update was not installed: ${ui.error}`, "fail");
      else showToast(`Postil ${ui.view.installed} is installed: relaunch to use it.`, "you");
    }
  }

  async function relaunch() {
    // Asked before the app is set to reopen: it reopens only when the quit follows at once.
    if (blocked()) return;

    try {
      await ask("api/update/relaunch");
    } catch (error) {
      Object.assign(ui, { error: error.message ?? String(error) });
      showToast(ui.error, "fail");

      return;
    }

    frame.close();
    quit();
  }

  // The page's own check: silent unless a newer release exists, and then a few words, once
  // per version. A failure says nothing, and the app answers one of GitHub's with what it
  // knew: the next check is tried in its time.
  async function background() {
    if (ui.phase !== "idle") return;
    try {
      const view = await ask("api/update/check?background=1");
      if (ui.phase !== "idle") return;

      ui.view = view;
      const notice = updateNotice(view, ui.told);
      if (notice) {
        ui.told = view.update.version;
        showToast(notice, "you");
      }

      if (frame.isOpen()) draw();
      follow();
    } catch {
      // The app could not be asked: nothing to tell.
    }
  }

  return {
    check,
    // Starts the background checks: one now, then one each hour.
    watch() {
      void background();
      setInterval(() => void background(), ASK_EVERY);
    },
  };
}
