// The tray's Memory tab, and the run dialog's Memory section (docs/review-assist.md, "Postil
// shows memory"): the memories hippius-mem recalls for the open file, or for a run's prompt and
// changed paths, one card each with the summary, the author and the age. A card opens the
// memory's dialog (memory-dialog.js). Also the memory a review's finding names, on its card.
// memory.js has the rules.

import { el } from "./dom.js";
import {
  isMemoryId,
  memoryAge,
  partitionPointers,
  pollMemory,
  replyProblem,
  shortAuthor,
} from "./memory.js";

// What a recall's reply shows: its cards, the pending line, or why there are none. `nothing`
// is the line for a recall that found nothing strong. `openSettings`, when given, is offered
// when hippius-mem cannot run.
export function recallView(reply, { nothing, openMemory, openSettings = null, now = Date.now() }) {
  if (reply.state === "pending") return [el("div", "empty", "Checking team memory…")];

  if (reply.state !== "ready") {
    const line = el("div", "empty", replyProblem(reply));
    if (reply.state === "unavailable" && openSettings) {
      const button = el("button", "button memory-settings", "Settings");
      button.type = "button";
      button.addEventListener("click", () => openSettings());
      line.append(" ", button);
    }

    return [line];
  }

  const { strong, weak, empty } = partitionPointers(reply.pointers);
  const parts = [];
  if (empty) parts.push(el("div", "empty", nothing));
  parts.push(...strong.map((pointer) => memoryCard(pointer, openMemory, now)));
  if (weak.length) {
    const group = el("div", "memory-weak");
    group.append(
      el("div", "memory-group-label", "Possibly related"),
      ...weak.map((pointer) => memoryCard(pointer, openMemory, now)),
    );
    parts.push(group);
  }

  return parts;
}

function memoryCard(pointer, openMemory, now) {
  const button = el("button", "note memory-card");
  button.type = "button";
  const head = el("div", "note-where");
  const author = el("span", "note-place", shortAuthor(pointer.author));
  author.title = pointer.author;
  head.append(author, el("span", "note-id", memoryAge(pointer.updated, now)));
  button.append(head, el("div", "note-body", pointer.summary));
  button.addEventListener("click", () => openMemory(pointer.id));

  return button;
}

// The tab: `panelEl` holds the cards, `headerEl` the tray header's part with Refresh.
// `currentFile()` gives the open file as `{ path, node }` (`node` the selected node's label,
// or null), or null with none; `openMemory(id)` opens a memory's dialog; `openSettings()` the
// settings. No recall runs while the tab is hidden; one runs when it shows and when a file
// opens while it shows, and its answer is kept per file for the session (`show`, `fileOpened`).
export function memoryTab({ panelEl, headerEl, currentFile, openMemory, openSettings }) {
  // The answers kept, by file and node, bounded so long sessions stay light.
  const MAX_KEPT = 100;
  const kept = new Map();
  function rememberKept(key, reply) {
    kept.delete(key);
    kept.set(key, reply);
    while (kept.size > MAX_KEPT) kept.delete(kept.keys().next().value);
  }

  // The recall being asked: `{ key, stop }`.
  let asking = null;
  let shown = false;
  let refreshing = false;

  const status = el("span", "meta memory-status");
  const refresh = el("button", "button memory-refresh", "Refresh");
  refresh.type = "button";
  refresh.title = "Pull the team's latest notes, then ask again";
  refresh.addEventListener("click", startRefresh);
  headerEl.replaceChildren(status, refresh);

  const keyOf = (query) => `${query.path}\0${query.node ?? ""}`;
  const draw = (reply) =>
    panelEl.replaceChildren(
      ...recallView(reply, {
        nothing: "Nothing recorded for this file.",
        openMemory,
        openSettings,
      }),
    );

  function stopAsking() {
    asking?.stop();
    asking = null;
  }

  function recall() {
    if (!shown) return;

    const query = currentFile();
    if (!query) {
      stopAsking();
      panelEl.replaceChildren(el("div", "empty", "Open a file to see what the team recorded."));

      return;
    }

    const key = keyOf(query);
    const known = kept.get(key);
    if (known) {
      stopAsking();
      draw(known);

      return;
    }

    if (asking?.key === key) return;

    stopAsking();
    let url = `api/memory/recall?path=${encodeURIComponent(query.path)}`;
    if (query.node) url += `&node=${encodeURIComponent(query.node)}`;
    const stop = pollMemory(url, {
      onReply: (reply) => {
        if (reply.state !== "pending") {
          asking = null;
          if (reply.state === "ready") rememberKept(key, reply);
        }
        draw(reply);
      },
    });
    asking = { key, stop };
  }

  // Refresh: pulls the team's latest notes, then drops what was kept and asks again.
  let stopRefresh = null;
  function startRefresh() {
    if (refreshing) return;

    refreshing = true;
    refresh.disabled = true;
    status.textContent = "Refreshing…";
    stopRefresh = pollMemory("api/memory/refresh", {
      method: "POST",
      onReply: (reply) => {
        if (reply.state === "pending") return;

        stopRefresh = null;
        refreshing = false;
        refresh.disabled = false;
        status.textContent = replyProblem(reply) ?? "";
        kept.clear();
        stopAsking();
        recall();
      },
    });
  }

  return {
    show() {
      shown = true;
      recall();
    },
    hide() {
      shown = false;
      stopAsking();
      if (stopRefresh) {
        stopRefresh();
        stopRefresh = null;
        refreshing = false;
        refresh.disabled = false;

        // Nothing follows the pull any more, though the process ends it all the same: the
        // header stops saying it runs, and what was kept, which may be older than it, goes.
        status.textContent = "";
        kept.clear();
      }
    },
    fileOpened: recall,
    // A memory was saved: what was kept may lack it, as the server's recalls did (src/memory.rs,
    // `run_remember`). Asks again when the tab shows.
    remembered() {
      kept.clear();
      stopAsking();
      recall();
    },
  };
}

// The run dialog's Memory section: the recall for the thread that ends with a run, asked once
// while the dialog is open, again every MEMORY_POLL_MS while pending. `onSettled()` is called
// when an answer comes in, for the dialog to draw again; `key(id)` changes then. `stop()` ends
// every ask and forgets the answers: the dialog closed.
export function runMemory({ openMemory, onSettled }) {
  const replies = new Map();
  const asking = new Map();

  function replyOf(id) {
    const known = replies.get(id);
    if (known && known.state !== "pending") return known;

    if (!asking.has(id)) {
      const stop = pollMemory(`api/memory/recall?run=${encodeURIComponent(id)}`, {
        onReply: (reply) => {
          replies.set(id, reply);
          if (reply.state === "pending") return;

          asking.delete(id);
          onSettled();
        },
      });
      asking.set(id, stop);
    }

    return known ?? { state: "pending" };
  }

  return {
    key: (id) => replyOf(id).state,
    // The section's content, or null when hippius-mem cannot run here: the section is left
    // out then.
    view(id) {
      const reply = replyOf(id);
      if (reply.state === "unavailable") return null;
      return recallView(reply, { nothing: "Nothing recorded for this run.", openMemory });
    },
    stop() {
      for (const stop of asking.values()) stop();
      asking.clear();
      replies.clear();
    },
  };
}

// The memories review findings name (src/review.rs, `Finding.memory`), each read once with
// `GET api/memory` while a view shows it, again every MEMORY_POLL_MS while pending. The run
// log keeps only the id: the summary is read here, as the vault holds it now.
// `summary(id)` is the summary once read, else null (pending, or it cannot be read);
// `key(ids)` changes when one of `ids` settles, and `onSettled()` is called then, for the view
// to draw again. `stop()` ends every ask and forgets the answers: the view closed.
export function findingMemories({ onSettled }) {
  const replies = new Map();
  const asking = new Map();

  function replyOf(id) {
    const known = replies.get(id);
    if (known) return known;
    // Only an id as hippius-mem writes them is sent (src/memory.rs, `MemoryId`).
    if (!isMemoryId(id)) return { state: "failed" };

    if (!asking.has(id)) {
      const stop = pollMemory(`api/memory?id=${encodeURIComponent(id)}`, {
        onReply: (reply) => {
          if (reply.state === "pending") return;

          asking.delete(id);
          replies.set(id, reply);
          onSettled();
        },
      });
      asking.set(id, stop);
    }

    return { state: "pending" };
  }

  return {
    summary(id) {
      const reply = replyOf(id);
      return reply.state === "ready" ? reply.summary : null;
    },
    key: (ids) => ids.map((id) => `${id}:${replyOf(id).state}`).join(" "),
    stop() {
      for (const stop of asking.values()) stop();
      asking.clear();
      replies.clear();
    },
  };
}

// The memory a finding names, as a button that opens it (`openMemory(id)`): its id and
// summary, or the id alone while the summary is not known. A sibling of the finding's own card,
// never inside it: a button in a button gets both clicks.
export function findingMemoryLink(id, summary, openMemory) {
  const button = el("button", "finding-memory", summary ? `${id} · ${summary}` : id);
  button.type = "button";
  button.title = "Open the team memory this finding names";
  button.setAttribute("data-memory", id);
  button.addEventListener("click", () => openMemory(id));

  return button;
}
