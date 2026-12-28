// The tray's Memory tab, and the run dialog's Memory section (docs/review-assist.md, "Postil
// shows memory"): the memories hippius-mem recalls for the open file, or for a run's prompt and
// changed paths, one card each with the summary, the author and the age. A card opens the
// memory's dialog (memory-dialog.js). Also the memory a review's finding names, on its card.
// memory.js has the rules.

import { cardLight } from "./card-light.js";
import { el, plainButton } from "./dom.js";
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
      const button = plainButton("button memory-settings", "Settings");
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
  // A gotcha's card lights in a gotcha's colour (`.warning` in app.css), as its mark has it.
  const button = plainButton(
    pointer.noteType === "gotcha" ? "note memory-card warning" : "note memory-card",
  );
  button.setAttribute("data-memory-id", pointer.id);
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
// `onRefreshed()` is told a Refresh ended, for what else shows memories to ask again.
//
// The card the pointer or the keyboard is on lights up together with its line of the code
// (card-light.js): `codeEl` scrolls the code, and `lineOf(id)` is the 0-based line of the open
// file that memory `id` is on, or null for one on no line.
export function memoryTab({
  panelEl,
  headerEl,
  codeEl,
  lineOf,
  currentFile,
  openMemory,
  openSettings,
  onRefreshed = () => {},
}) {
  // The answers kept, by file and node, bounded so long sessions stay light.
  const MAX_KEPT = 100;
  const kept = new Map();
  function keep(key, reply) {
    kept.set(key, reply);
    if (kept.size > MAX_KEPT) kept.delete(kept.keys().next().value);
  }

  // The recall being asked: `{ key, stop }`.
  let asking = null;
  // Whether a Refresh is under way. It is followed to its end even while the tab is hidden: the
  // marks in the code show what it pulled too.
  let refreshing = false;
  let shown = false;

  const status = el("span", "meta memory-status");
  const refresh = plainButton("button memory-refresh", "Refresh");
  refresh.title = "Pull the team's latest notes, then ask again";
  refresh.addEventListener("click", startRefresh);
  headerEl.replaceChildren(status, refresh);

  const light = cardLight({ codeEl, name: "memory-lit" });
  function point(event) {
    const card = event.target.closest(".memory-card");
    if (card) light.show(card, lineOf(card.getAttribute("data-memory-id")));
    else light.hide();
  }

  panelEl.addEventListener("pointerover", point);
  panelEl.addEventListener("pointerleave", () => light.hide());
  panelEl.addEventListener("focusin", point);
  panelEl.addEventListener("focusout", () => light.hide());

  const keyOf = (query) => `${query.path}\0${query.node ?? ""}`;
  function draw(reply) {
    light.hide();
    panelEl.replaceChildren(
      ...recallView(reply, {
        nothing: "Nothing recorded for this file.",
        openMemory,
        openSettings,
      }),
    );
  }

  function stopAsking() {
    asking?.stop();
    asking = null;
  }

  function recall() {
    if (!shown) return;

    const query = currentFile();
    if (!query) {
      stopAsking();
      light.hide();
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
          if (reply.state === "ready") keep(key, reply);
        }

        draw(reply);
      },
    });
    asking = { key, stop };
  }

  // Drops what was kept, and asks again when the tab shows.
  function recallAnew() {
    kept.clear();
    stopAsking();
    recall();
  }

  // Refresh: pulls the team's latest notes, then asks again.
  function startRefresh() {
    if (refresh.disabled) return;

    refresh.disabled = true;
    status.textContent = "Refreshing…";
    if (refreshing) return;

    refreshing = true;
    pollMemory("api/memory/refresh", {
      method: "POST",
      onReply(reply) {
        if (reply.state !== "pending") endRefresh(replyProblem(reply) ?? "");
      },
    });
  }

  function endRefresh(says) {
    refreshing = false;
    refresh.disabled = false;
    status.textContent = says;
    recallAnew();
    onRefreshed();
  }

  return {
    show() {
      shown = true;
      recall();
    },
    hide() {
      shown = false;
      light.hide();
      stopAsking();
      if (!refreshing) return;

      // Shown again, the tab starts afresh: the header does not say the pull runs, and what
      // was kept, which may be older than it, goes.
      refresh.disabled = false;
      status.textContent = "";
      kept.clear();
    },
    fileOpened: recall,
    // A memory was saved: what was kept may lack it, as the server's recalls did (src/memory.rs,
    // `run_remember`).
    remembered: recallAnew,
  };
}

// The answers of `urlOf(id)`, each asked for once, when it is first wanted, and again while it
// is pending. `onSettled()` is called when one comes in. `replyOf(id)` is the answer, pending
// until then; `stop()` ends every ask and forgets the answers.
function repliesById(urlOf, onSettled) {
  const replies = new Map();
  const asking = new Map();

  return {
    replyOf(id) {
      if (!replies.has(id) && !asking.has(id)) {
        const stop = pollMemory(urlOf(id), {
          onReply(reply) {
            if (reply.state === "pending") return;

            asking.delete(id);
            replies.set(id, reply);
            onSettled();
          },
        });
        asking.set(id, stop);
      }

      return replies.get(id) ?? { state: "pending" };
    },
    stop() {
      for (const stop of asking.values()) stop();
      asking.clear();
      replies.clear();
    },
  };
}

// The run dialog's Memory section: the recall for the thread that ends with a run, asked while
// the dialog is open (`repliesById`). `onSettled()` is called when an answer comes in, for the
// dialog to draw again; `key(id)` changes then. `stop()` is for when the dialog closes.
export function runMemory({ openMemory, onSettled }) {
  const { replyOf, stop } = repliesById(
    (id) => `api/memory/recall?run=${encodeURIComponent(id)}`,
    onSettled,
  );

  return {
    key: (id) => replyOf(id).state,
    // The section's content, or null when hippius-mem cannot run here: the section is left
    // out then.
    view(id) {
      const reply = replyOf(id);
      if (reply.state === "unavailable") return null;

      return recallView(reply, { nothing: "Nothing recorded for this run.", openMemory });
    },
    stop,
  };
}

// The memories review findings name (src/review.rs, `Finding.memory`), each read while a view
// shows it (`repliesById`). The run log keeps only the id: the summary is read here, as the
// vault holds it now. `summary(id)` is the summary once read, else null (pending, or it cannot
// be read); `key(ids)` changes when one of `ids` settles, and `onSettled()` is called then, for
// the view to draw again. `stop()` is for when the view closes.
export function findingMemories({ onSettled }) {
  const { replyOf, stop } = repliesById(
    (id) => `api/memory?id=${encodeURIComponent(id)}`,
    onSettled,
  );
  // Only an id as hippius-mem writes them is sent (src/memory.rs, `MemoryId`).
  const checked = (id) => (isMemoryId(id) ? replyOf(id) : { state: "failed" });

  return {
    summary: (id) => checked(id).summary ?? null,
    key: (ids) => ids.map((id) => `${id}:${checked(id).state}`).join(" "),
    stop,
  };
}

// The memory a finding names, as a button that opens it (`openMemory(id)`): its id and
// summary, or the id alone while the summary is not known. A sibling of the finding's own card,
// never inside it: a button in a button gets both clicks.
export function findingMemoryLink(id, summary, openMemory) {
  const button = plainButton("finding-memory", summary ? `${id} · ${summary}` : id);
  button.title = "Open the team memory this finding names";
  button.setAttribute("data-memory", id);
  button.addEventListener("click", () => openMemory(id));

  return button;
}
