// A memory's dialog, laid out as a note's is (note-dialog.js): its kind, then its summary with
// the author and times, its body (`get`), its tags and its history (`history`) with where each
// change was anchored (docs/review-assist.md, "Postil shows memory"). The history is asked for once
// the rest shows, and filled in, or why there is none, when it comes. The body is a teammate's
// writing: it is drawn as the Markdown subset, node by node (markdown-view.js, `fillMarkdown`),
// never as HTML, and cut at MEMORY_BODY_LIMIT.

import { dialogHeader, dialogSection } from "./dialog-parts.js";
import { el } from "./dom.js";
import { fillMarkdown } from "./markdown-view.js";
import { memoryLook } from "./memory-marks.js";
import {
  MEMORY_BODY_LIMIT,
  SOON,
  anchorWords,
  cutBody,
  isMemoryId,
  memoryAge,
  pollMemory,
  replyProblem,
  shortAuthor,
} from "./memory.js";
import { uiIcon } from "./ui-icons.js";

// `dialogEl` is the `<dialog>`. `open(id)` shows memory `id`, asking for it until it is in;
// an id that is not a memory id opens nothing.
export function memoryDialog(dialogEl) {
  let stop = null;
  dialogEl.addEventListener("close", () => {
    stop?.();
    stop = null;
  });

  function open(id) {
    if (!isMemoryId(id)) return;

    stop?.();
    draw(id, { state: "pending" });
    if (!dialogEl.open) {
      dialogEl.showModal();
      dialogEl.focus();
    }

    stop = pollMemory(`api/memory?id=${encodeURIComponent(id)}`, {
      ...SOON,
      // `open` drew the pending state; drawing it again would replace the header under a
      // click on esc.
      onReply(reply) {
        if (reply.state === "pending") return;

        const historyEl = el("div", "memory-history");
        historyEl.append(quiet("Loading…"));
        draw(id, reply, historyEl);
        if (reply.state === "ready") askHistory(id, historyEl);
      },
    });
  }

  // Fills in the history alone, so what is read or selected above it stays as it is.
  function askHistory(id, historyEl) {
    stop = pollMemory(`api/memory/history?id=${encodeURIComponent(id)}`, {
      onReply(reply) {
        if (reply.state !== "pending") historyEl.replaceChildren(changesEl(reply));
      },
    });
  }

  function draw(id, reply, historyEl) {
    const body = el("div", "note-dialog-body");
    if (reply.state === "pending") body.append(el("div", "empty", "Loading…"));
    else if (reply.state !== "ready") body.append(el("div", "run-notice", replyProblem(reply)));
    else body.append(...detailParts(reply, historyEl));
    dialogEl.replaceChildren(header(id, reply), body);
  }

  // What kind of memory it is, with the icon its mark has in the code, once that is known.
  function header(id, reply) {
    const look = reply.state === "ready" ? memoryLook(reply) : null;

    return dialogHeader({
      title: look?.word ?? "Team memory",
      titleId: "memory-dialog-title",
      where: id,
      lead: look ? [uiIcon(look.icon, `memory-icon ${look.tone}`)] : [],
      onClose: () => dialogEl.close(),
    });
  }

  return { open };
}

function ago(ms, now) {
  const age = memoryAge(ms, now);

  return age === "now" ? "just now" : `${age} ago`;
}

// Who `address` is, short, with the whole address on hover.
function authorEl(address) {
  const author = el("span", "", shortAuthor(address));
  author.title = address;

  return author;
}

const quiet = (...content) => {
  const line = el("div", "note-dialog-said muted");
  line.append(...content);

  return line;
};

function detailParts(detail, historyEl) {
  const now = Date.now();
  const times = ` · written ${ago(detail.created, now)} · changed ${ago(detail.updated, now)}`;
  const { text, cut } = cutBody(detail.body);
  const message = el("div", "work-prose-card hub-prose note-dialog-note memory-body");
  fillMarkdown(message, text);
  const memory = dialogSection("Memory", message);
  if (cut) memory.append(quiet(`Cut at ${MEMORY_BODY_LIMIT / 1024} KiB.`));

  const parts = [
    dialogSection(
      "Summary",
      el("div", "note-dialog-note", detail.summary),
      quiet(authorEl(detail.author), times),
    ),
    memory,
  ];
  if (detail.tags.length > 0) {
    const tags = el("div", "memory-tags");
    tags.append(...detail.tags.map((tag) => el("span", "memory-tag", tag)));
    parts.push(dialogSection("Tags", tags));
  }

  return [...parts, dialogSection("History", historyEl)];
}

function changesEl(reply) {
  if (reply.state !== "ready") return el("div", "run-notice", replyProblem(reply));

  const history = el("ol", "note-dialog-history");
  for (const { kind, author, anchor } of reply.history) {
    const row = el("li");
    const said = el("span", "target");
    said.append(`${kind} · `, authorEl(author), ` · ${anchorWords(anchor)}`);
    row.append(said);
    history.append(row);
  }

  return history;
}
