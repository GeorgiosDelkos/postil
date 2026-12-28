// What the engineer can do in a conversation on the lines of a pull request, under it on its page
// (pr-comments.js): reply, and resolve it or open it again, as far as GitHub lets them.

import { pill } from "./cockpit-parts.js";
import { copyText, el, errorText, isComposing } from "./dom.js";
import { postText } from "./hub-load.js";
import {
  changeKept,
  claimKept,
  isPostedElsewhere,
  keptMark,
  keptValue,
  releaseKept,
} from "./kept.js";

// The reply not posted yet, by conversation: `{ text }`.
const STORE = "replies";

const keepDraft = (id, text) =>
  changeKept(STORE, id, (kept) => (text.trim() || kept?.posting ? { ...kept, text } : null));

// What stands under words written for a pull request that ended before they were posted: Postil
// posts to open ones only, so they are the engineer's to take along. `wordsOf()` gives them, and
// `key` is the button's. `{ acts, copy }`, the row and its button.
export function takeAlong(wordsOf, key) {
  const acts = el("div", "brief-own-acts");
  const says = el("span", "brief-quiet", "It is no longer open: post it on GitHub yourself");
  const copy = pill(
    "Copy your words",
    async () => {
      const how = await copyText(wordsOf());
      says.textContent = how ? "Copied" : "Your words could not be copied";
      copy.focus({ preventScroll: true });
    },
    { icon: "copy", key },
  );
  acts.append(says, copy);

  return { acts, copy };
}

// `readAgain(item, onRead)` reads the conversations of `item` from GitHub and draws them, whatever
// they say by then, once `onRead(comments)` ran on what was read. `foldOf(item, id)` is the key of
// the control that shows conversation `id` when it is not listed, and `redraw()` draws the page
// again.
export function prAnswers({ readAgain, foldOf, redraw }) {
  // By conversation: the reply being written (`text`, shown when `isOpen`), what is being done
  // (`doing`), and why the last thing was not (`error`).
  const states = new Map();

  function stateOf(id) {
    if (!states.has(id)) states.set(id, { text: "", isOpen: false, doing: null, error: null });

    const state = states.get(id);
    const theirs = otherText(id, state);
    if (theirs !== null) Object.assign(state, { text: theirs, isOpen: Boolean(theirs) });

    return state;
  }

  // What another window made of the reply `state` holds, "" once it posted it, or null when it
  // is the same here.
  function otherText(id, state) {
    const kept = keptValue(STORE, id)?.text ?? "";
    const isOther = kept !== (state.text.trim() ? state.text : "");

    return isOther && !state.doing ? kept : null;
  }

  // Whether a reply to `talk`, a conversation, is being written. It only looks: the box on screen
  // would not show words taken over from another window here, and post them.
  function isWriting([{ thread }]) {
    const state = states.get(thread?.id);
    if (!thread?.canReply || !state) return false;

    return Boolean(otherText(thread.id, state) ?? state.isOpen);
  }

  // What can be done in `talk`, a conversation of `item`, or null for one that takes nothing.
  function answerRow(item, talk) {
    const { thread, resolved } = talk[0];
    if (!thread?.canReply && !thread?.canSettle) return null;

    const state = stateOf(thread.id);
    if (item.endedAs) {
      if (!state.isOpen && !state.text.trim() && !state.doing) return null;

      // Emptied to be written anew, the box stays.
      state.isOpen ||= Boolean(state.text.trim());
    }

    const row = el("div", "brief-answer");
    const keys = {
      reply: `brief-reply:${thread.id}`,
      text: `brief-reply-text:${thread.id}`,
      settle: `brief-settle:${thread.id}`,
    };

    // Does `doing` by posting `body` to `route`; `isDone(comments)` tells from what GitHub says
    // whether it was. The keyboard goes on from the control `next` names, as the one used may be
    // gone, or from that one, `used`, when it failed.
    async function act(doing, [route, body], isDone, { used, next }) {
      if (state.doing) return;

      Object.assign(state, { doing, error: null });
      show();
      try {
        if (doing === "reply") await claimKept(STORE, thread.id);
        await postText(`${route}?repo=${encodeURIComponent(item.repoPath)}`, {
          number: item.number,
          ...body,
        });
        done();
      } catch (error) {
        state.error = errorText(error);
      }

      // This row says what is being done until GitHub was read. A call that gave up waiting may
      // have done it all the same.
      state.doing = null;
      await readAgain(item, (comments) => {
        if (state.error && isDone(comments)) done();
      });
      // Not before it is known: another window would post it again.
      if (state.error && doing === "reply") {
        releaseKept(STORE, thread.id, (kept) => (kept?.text ? kept : null));
      }
      goOnFrom(state.error ? used : next);

      function done() {
        state.error = null;
        // The reply not posted is kept, but one who resolves the conversation is done with it.
        if (doing === "settle" && !resolved) state.isOpen = false;
        if (doing !== "reply") return;

        // What another window wrote meanwhile stays.
        releaseKept(STORE, thread.id, (kept) => (kept?.text === body.body ? null : kept));
        Object.assign(state, { text: "", isOpen: false });
      }
    }

    // Gives the keyboard, when nothing has it, to the control `key` names, or to what the
    // conversation went behind, as one resolved meanwhile does once its reply is posted.
    function goOnFrom(key) {
      if (document.activeElement !== document.body) return;

      const keyed = (name) => document.querySelector(`[data-focus-key="${CSS.escape(name)}"]`);
      (keyed(key) ?? keyed(foldOf(item, thread.id)))?.focus({ preventScroll: true });
    }

    function send() {
      const { text } = state;
      if (!text.trim() || item.endedAs) return;

      const known = new Set(talk.map(({ id }) => id));
      const isPosted = (each) =>
        each.thread?.id === thread.id && !known.has(each.id) && each.body.trim() === text.trim();
      void act(
        "reply",
        ["api/pr/reply", { comment: talk[0].id, body: text }],
        (comments) => comments.some(isPosted),
        { used: keys.text, next: keys.reply },
      );
    }

    function settle() {
      const all = [...document.querySelectorAll('.brief-talk [data-focus-key^="brief-settle:"]')];
      const at = all.findIndex((each) => each.dataset.focusKey === keys.settle);
      const next = (all[at + 1] ?? all[at - 1])?.dataset.focusKey ?? "brief-talk-again";
      void act(
        "settle",
        ["api/pr/resolve", { thread: thread.id, resolved: !resolved }],
        (comments) =>
          comments.some((each) => each.thread?.id === thread.id && each.resolved !== resolved),
        { used: keys.settle, next },
      );
    }

    function setOpen(isOpen) {
      state.isOpen = isOpen;
      show();
      const to = isOpen ? "textarea" : `[data-focus-key="${CSS.escape(keys.reply)}"]`;
      row.querySelector(to).focus({ preventScroll: !isOpen });
      if (isOpen) return;

      // It may have been listed for its reply alone.
      redraw();
      goOnFrom(keys.reply);
    }

    function writingBox(sendButton) {
      const area = el("textarea", "field");
      area.rows = 2;
      area.value = state.text;
      area.readOnly = Boolean(state.doing) || isPostedElsewhere(STORE, thread.id);
      area.placeholder = "Your reply";
      area.setAttribute("aria-label", "Your reply");
      area.dataset.focusKey = keys.text;
      area.addEventListener("input", () => {
        state.text = area.value;
        keepDraft(thread.id, area.value);
        sendButton.disabled = !area.value.trim();
      });
      area.addEventListener("keydown", (event) => {
        if (isComposing(event)) return;

        if (event.key === "Escape" && !item.endedAs) {
          event.preventDefault();
          event.stopPropagation();
          setOpen(false);
        } else if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
          event.preventDefault();
          send();
        }
      });

      return area;
    }

    function show() {
      const { doing, isOpen, text, error } = state;
      const isElsewhere = isPostedElsewhere(STORE, thread.id);
      const isBusy = Boolean(doing) || isElsewhere;
      const failure = error ? [el("div", "brief-own-error", `Not done: ${error}`)] : [];
      // One being posted as the pull request ended may be on GitHub yet.
      if (item.endedAs && !isBusy) {
        const { acts, copy } = takeAlong(() => state.text.trim(), `brief-reply-copy:${thread.id}`);
        copy.disabled = !text.trim();
        row.replaceChildren(writingBox(copy), ...failure, acts);

        return;
      }

      const acts = el("div", "brief-answer-acts");
      const nodes = [];
      if (thread.canReply && isOpen) {
        const label = doing === "reply" || isElsewhere ? "Posting…" : "Post reply";
        const post = pill(label, send, {
          icon: "ask",
          key: `brief-reply-post:${thread.id}`,
          disabled: isBusy || !text.trim(),
        });
        nodes.push(writingBox(post));
        acts.append(
          post,
          pill("Close", () => setOpen(false), { key: keys.reply }),
        );
      } else if (thread.canReply) {
        const label = text.trim() ? "Go on with your reply" : "Reply";
        const options = { icon: "ask", key: keys.reply, disabled: isBusy };
        acts.append(pill(label, () => setOpen(true), options));
      }

      if (thread.canSettle) {
        const [does, doingIt] = resolved
          ? ["Open again", "Opening again…"]
          : ["Resolve", "Resolving…"];
        const options = { icon: resolved ? "refresh" : "check", key: keys.settle };
        const label = doing === "settle" ? doingIt : does;
        acts.append(pill(label, settle, { ...options, disabled: isBusy }));
      }

      row.replaceChildren(...nodes, ...failure, acts);
    }
    show();

    return row;
  }

  // Changes once another window wrote a reply.
  const othersWrote = () => keptMark(STORE);

  return { answerRow, isWriting, othersWrote };
}
