// The file tree's open folders (`state.expanded`), kept with the project (src/folders.rs).

import { latestOnly } from "./dom.js";
import { showError } from "./toast.js";

// How the server begins a refused save of another project's folders (`Error::ProjectChanged`).
const PROJECT_CHANGED = "another project opened";

// How long after the last change they are saved: a key held on a folder, or opening a file deep
// in the tree, changes several at once.
const SAVE_DELAY = 300;

export function openFolders(state) {
  // Runs while a save waits for the last change to be `SAVE_DELAY` ago.
  let timer = null;
  // Settles once every save asked for so far is written.
  let saved = Promise.resolve();

  // Reads those open when the project was last shown, once as it opens. Ones that cannot be
  // read leave the tree closed, as before folders were kept.
  async function load() {
    const response = await fetch("api/folders");
    if (response.ok) state.expanded = new Set((await response.json()).open);
  }

  // Saves go one at a time, the latest last, so a slow save is never written after a newer one.
  // Each names its project: one the server reads once another is open is refused (409, with
  // `PROJECT_CHANGED`'s words), and is dropped without a word, as the folders it would keep
  // are of a project no longer shown. Any other refusal says why.
  const put = latestOnly(async (body) => {
    try {
      const response = await fetch("api/folders", { method: "PUT", body });
      if (response.ok) return;

      const why = await response.text();
      if (response.status !== 409 || !why.startsWith(PROJECT_CHANGED)) showError(why);
    } catch (error) {
      showError(error);
    }
  });

  function send() {
    timer = null;
    saved = put(JSON.stringify({ root: state.repo.root, open: [...state.expanded].sort() }));
  }

  // A change made while another project opens could land in that project: it waits for the
  // open to end (`state.whenSettled`). A refused open lets it go; one that opens reloads the
  // page, which drops what waited.
  function sendWhenSettled() {
    timer = null;
    if (!state.switching) send();
    else if (!state.whenSettled.includes(send)) state.whenSettled.push(send);
  }

  function save() {
    clearTimeout(timer);
    timer = setTimeout(sendWhenSettled, SAVE_DELAY);
  }

  // Sends a save still waiting now, and settles once every save is written: called before
  // another project opens, so the folders land in this project rather than the next, and are
  // kept when the open is refused. Four workers answer the page, so the open must wait.
  function flush() {
    if (timer !== null) {
      clearTimeout(timer);
      send();
    }

    return saved;
  }

  return { load, save, flush };
}
