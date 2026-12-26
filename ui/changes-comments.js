// The engineer's comments on a run's changes, in the changes view: a card under the line each is
// on, and the bar that sends them all to the run's agent (run-comments.js has the rules).

import { countText, el, errorText, plainButton } from "./dom.js";
import { markdownView } from "./markdown-view.js";
import { commentsPrompt, placeComments } from "./run-comments.js";

// `view` is the changes view's state (changes-view.js): `takes` in it is the thread that takes the
// comments (run-comments.js, `commentTarget`), or null when what shows takes ordinary notes.
// `comments` keeps and sends them (app.js). `edit(comment, line)` opens the box on one, on line
// `line`; `holdDraft(action)` is the box's; `draw()` draws the view again, and `changed()` does
// once no box is open.
export function changesComments({ view, comments, edit, holdDraft, draw, changed, onError }) {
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

  // The cards of the comments whose line is no longer in the changes, or null.
  function strayCards() {
    const { all, placed } = current();
    const strays = all.filter(({ id }) => !placed.has(id));
    if (strays.length === 0) return null;

    const cards = el("div", "changes-notes changes-loose");
    cards.append(...strays.map((comment) => commentCard(comment, null)));

    return cards;
  }

  // The card of `comment`, on line `line`, or on one that is gone (null).
  function commentCard(comment, line) {
    const card = el("div", "note changes-comment");
    const head = el("div", "note-where");
    const place =
      line === null
        ? `${comment.path}:${comment.line}, a line changed since`
        : `${comment.path}:${line}`;
    head.append(el("span", "changes-comment-word", "Comment"), el("span", "note-place", place));
    if (line !== null) {
      const change = plainButton("button small", "Edit");
      change.addEventListener("click", () => edit(comment, line));
      head.append(change);
    }

    const remove = plainButton("button small", "Delete");
    remove.addEventListener("click", () => {
      comments.remove(view.takes, [comment]);
      draw();
    });
    head.append(remove);
    card.append(head);
    if (line === null) card.append(el("code", "changes-comment-line", comment.snippet));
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

  function drawBar() {
    const { takes } = view;
    const count = takes ? current().all.length : 0;
    bar.hidden = count === 0;
    if (bar.hidden) return;

    const isSending = sending.has(takes.thread);
    const button = plainButton("button primary", isSending ? "Sending…" : `Send to ${takes.agent}`);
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

    const { takes } = view;
    const { all, placed } = current();
    sending.add(takes.thread);
    drawBar();
    try {
      await comments.send(takes, commentsPrompt(all, placed));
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
