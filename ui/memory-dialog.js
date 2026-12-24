// A memory's dialog: its summary, author and times, its body (`get`) and its history
// (`history`) with where each change was anchored (docs/review-assist.md, "Postil shows
// memory"). The body is a teammate's writing: it is drawn as the Markdown subset, node by node
// (markdown-view.js, `fillMarkdown`), never as HTML, and cut at MEMORY_BODY_LIMIT.

import { dialogHeader, dialogSection } from "./dialog-parts.js";
import { el } from "./dom.js";
import { fillMarkdown } from "./markdown-view.js";
import {
  MEMORY_BODY_LIMIT,
  anchorWords,
  cutBody,
  isMemoryId,
  memoryAge,
  pollMemory,
  replyProblem,
  shortAuthor,
} from "./memory.js";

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
      // `open` drew the pending state; drawing it again would replace the header under a
      // click on esc.
      onReply: (reply) => {
        if (reply.state !== "pending") draw(id, reply);
      },
    });
  }

  function draw(id, reply) {
    const ready = reply.state === "ready";
    const body = el("div", "note-dialog-body");
    if (reply.state === "pending") body.append(el("div", "empty", "Loading…"));
    else if (!ready) body.append(el("div", "run-notice", replyProblem(reply)));
    else body.append(...detailParts(reply));
    dialogEl.replaceChildren(header(ready ? reply.summary : id, ready ? reply.noteType : ""), body);
  }

  function header(title, where) {
    return dialogHeader({
      title,
      titleId: "memory-dialog-title",
      where,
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

function detailParts(detail) {
  const now = Date.now();
  const times = ` · written ${ago(detail.created, now)} · changed ${ago(detail.updated, now)}`;
  const { text, cut } = cutBody(detail.body);
  const message = el("div", "run-message");
  fillMarkdown(message, text);
  const parts = [quiet(authorEl(detail.author), times), message];
  if (cut) parts.push(quiet(`Cut at ${MEMORY_BODY_LIMIT / 1024} KiB.`));
  if (detail.tags.length > 0) parts.push(quiet(detail.tags.join(", ")));

  const history = el("ol", "memory-history");
  for (const { kind, author, anchor } of detail.history) {
    const row = el("li");
    row.append(`${kind} · `, authorEl(author), ` · ${anchorWords(anchor)}`);
    history.append(row);
  }

  return [...parts, dialogSection("History", history)];
}
