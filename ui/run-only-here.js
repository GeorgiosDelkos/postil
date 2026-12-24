// What only the worktree of a thread holds, for the run store (run-store.js): read for the thread
// shown, and sent back when the thread is ended or deleted.

import { errorText } from "./dom.js";

// `render()` draws the page again once an answer is in.
export function onlyHereStore({ render }) {
  // What was last read of each thread, by id, and the threads asked for since they changed.
  const found = new Map();
  const asked = new Map();

  // What the engineer was told is only in the worktree of each thread, by the note drawn on its
  // page or by a refusal: sent with an ending or a delete (`endingBody`), which the server
  // refuses for anything else it finds, so an old answer deletes nothing that was not named.
  const told = new Map();

  // What the worktree of thread `id` holds that is nowhere else (src/thread/only_here.rs), which
  // ending or deleting the thread deletes: `{ found }`, its paths, or `{ failed }`, why it could
  // not be read, as nothing found and nothing known are not the same. Undefined until read, and
  // read again once the thread changes, the last answer standing meanwhile. Apart from the
  // record, as it asks git about the whole worktree: only for the thread shown.
  function read(id) {
    if (asked.has(id)) return found.get(id);

    const mine = {};
    asked.set(id, mine);
    void fetchPaths(id).then((answer) => {
      if (asked.get(id) === mine) found.set(id, answer);
      render();
    });

    return found.get(id);
  }

  async function fetchPaths(id) {
    try {
      const response = await fetch(`api/thread/only-here?id=${encodeURIComponent(id)}`);
      if (!response.ok) throw new Error(await response.text());

      return { found: (await response.json()) ?? [] };
    } catch (error) {
      return { failed: errorText(error) };
    }
  }

  // Notes that the page drew what `read` last read of thread `id`.
  function said(id) {
    told.set(id, found.get(id)?.found ?? []);
  }

  // `body`, of a request that ends or deletes thread `id`, with what the engineer was told is only
  // in its worktree. Not told, the server refuses, naming it.
  function endingBody(id, body) {
    return told.has(id) ? { ...body, seen: told.get(id) } : body;
  }

  // Once `response` refused to end or delete thread `id` for what is only in its worktree
  // (src/site/http.rs, `x-postil-refused`), which its words name: reads all of it, for the next
  // ask to send, and for the note on its page, which would otherwise go on naming what was there
  // before. None when it cannot be read, which the refusal says.
  async function noteRefused(id, response) {
    if (response.headers.get("x-postil-refused") !== "only-here") return;

    found.set(id, await fetchPaths(id));
    said(id);
    render();
  }

  return {
    read,
    said,
    endingBody,
    noteRefused,
    // Thread `id` changed, or any may have: read again when next asked for.
    forget: (id) => void asked.delete(id),
    forgetAll: () => asked.clear(),
  };
}
