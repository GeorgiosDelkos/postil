// The engineer's comments on a run's changes, in the changes view: a card under the line each is
// on, and the bar that sends them all to the run's agent (run-comments.js has the rules).

import { countText, el, errorText, plainButton, seenCode } from "./dom.js";
import { markdownView } from "./markdown-view.js";
import { commentsPrompt, placeComments } from "./run-comments.js";

// `view` is the changes view's state (changes-view.js): `takes` in it is the thread that takes the
// comments (run-comments.js, `commentTarget`), or null when what shows takes ordinary notes.
// `comments` keeps and sends them (app.js). `edit(comment, line)` opens the box on one, on line
// `line`; `holdDraft(action)` and `letGo()`, which closes it, are the box's; `draw()` draws the
// view again, and `changed()` does once no box is open.
export function changesComments({
  view,
  comments,
  edit,
  holdDraft,
  letGo,
  draw,
  changed,
  onError,
}) {
  const bar = el("div", "changes-send");

  // The threads whose comments are on their way to the agent, by id.
  const sending = new Set();

  // What is kept for the changes shown: `{ all, placed }`, each comment in the order of the files
  // and their lines, and the line each is on (`placeComments`). The same object while nothing
  // changed.
  let known = null;
  function current() {
    const { files } = view.read;
    const all = view.takes ? comments.list(view.takes) : [];
    const key = JSON.stringify(all);
    if (known?.files === files && known.key === key) return known;

    const placed = placeComments(all, files);
    const fileAt = new Map(files.map((file, index) => [file.path, index]));
    const lineOf = ({ id, line }) => placed.get(id) ?? line;
    const sorted = all.toSorted(
      (a, b) =>
        (fileAt.get(a.path) ?? files.length) - (fileAt.get(b.path) ?? files.length) ||
        lineOf(a) - lineOf(b),
    );
    known = { files, key, all: sorted, placed };

    return known;
  }

  // The comments on `file`, by the new-side line each is on.
  function commentsByLine(file) {
    const { all, placed } = current();
    const byLine = new Map();
    for (const comment of all) {
      const line = placed.get(comment.id);
      if (comment.path !== file.path || line === undefined) continue;
      if (!byLine.has(line)) byLine.set(line, []);
      byLine.get(line).push(comment);
    }

    return byLine;
  }

  // The cards of the comments whose line is not in the changes shown, or null.
  function strayCards() {
    const { all, placed } = current();
    const strays = all.filter(({ id }) => !placed.has(id));
    if (strays.length === 0) return null;

    const cards = el("div", "changes-notes changes-loose");
    cards.append(...strays.map((comment) => commentCard(comment, null)));

    return cards;
  }

  // The card of `comment`, on line `line`, or on one not shown (null).
  function commentCard(comment, line) {
    const card = el("div", "note changes-comment");
    const head = el("div", "note-where");
    const place =
      line === null
        ? `${comment.path}:${comment.line}, not in the changes shown`
        : `${comment.path}:${line}`;
    head.append(el("span", "changes-comment-word", "Comment"), el("span", "note-place", place));
    if (line !== null) {
      const change = plainButton("button small", "Edit");
      change.addEventListener("click", () => edit(comment, line));
      head.append(change);
    }

    const remove = plainButton("button small", "Delete");
    remove.addEventListener("click", () => {
      // Null once the thread ended, which forgot them all.
      if (view.takes) comments.remove(view.takes, [comment]);
      draw();
    });
    head.append(remove);
    card.append(head);
    if (line === null) card.append(seenCode("code", "changes-comment-line", comment.snippet));
    card.append(markdownView(comment.body));

    return card;
  }

  // How many comments wait to be sent.
  function unsent() {
    if (!view.read || !view.takes || sending.has(view.takes.thread)) return 0;

    return current().all.length;
  }

  // The bar that sends the comments, up to date, or null with none.
  function sendBar() {
    drawBar();

    return bar.hidden ? null : bar;
  }

  // Left alone while it reads the same: its button may hold the focus, and runs change often.
  let drawn = null;
  function drawBar() {
    const { takes } = view;
    const count = takes ? current().all.length : 0;
    bar.hidden = count === 0;
    if (bar.hidden) return;

    const isSending = sending.has(takes.thread);
    const key = JSON.stringify([count, isSending, takes.agent, takes.busy]);
    if (key === drawn) return;

    drawn = key;
    const button = plainButton(
      "button primary tone-run",
      isSending ? "Sending…" : `Send to ${takes.agent}`,
    );
    button.disabled = isSending || takes.busy !== "";
    button.addEventListener("click", () => void send());
    bar.replaceChildren(
      el("span", "changes-send-count", countText(count, "comment")),
      el("span", "changes-send-why", takes.busy),
      button,
    );
  }

  // Sends every comment in one follow-up; those written meanwhile stay for the next.
  async function send() {
    if (holdDraft("sending the comments")) return;

    // A box with nothing new in it would hold back what the send changes.
    if (view.composer) letGo();
    const { takes } = view;
    if (!takes || !view.read) return;

    const { all, placed } = current();
    // Sent or deleted in another window meanwhile.
    if (all.length === 0) {
      changed();

      return;
    }

    // Lines of an earlier turn's file are not the file's now.
    const lines = comments.isLatestEdit(view.shown.to) ? placed : new Map();
    sending.add(takes.thread);
    drawBar();
    try {
      await comments.send(takes, commentsPrompt(all, lines));
      comments.remove(takes, all);
    } catch (error) {
      onError(errorText(error));
    }

    sending.delete(takes.thread);
    if (view.read) {
      drawBar();
      changed();
    }
  }

  return { current, commentsByLine, strayCards, commentCard, unsent, sendBar, drawBar };
}
