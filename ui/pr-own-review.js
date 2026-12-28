// The engineer's own review of a pull request, on its page (pr-brief.js): what they write on the
// lines of its changes and, at the end, of the whole, and whether they approve it, posted to
// GitHub together under their name.

import { confirmPill, holdButton, pill } from "./cockpit-parts.js";
import { copyText, countText, el, errorText, plainButton } from "./dom.js";
import { formatAge, ownReviewOf, pastOwnReviewOf } from "./hub.js";
import { postText } from "./hub-load.js";
import {
  changeKept,
  claimKept,
  isPostedElsewhere,
  keptMark,
  keptValue,
  keptValues,
  releaseKept,
} from "./kept.js";
import { uiIcon } from "./ui-icons.js";

// By pull request, what was written and not posted: `{ text, comments }`, each comment as
// `POST /api/pr/review` takes it.
const STORE = "own-reviews";

const POSTED = {
  comment: "Your comment is on GitHub",
  approve: "You approved it",
  requestChanges: "You asked for changes",
};

const keyOf = (item) => `${item.repoPath}\n${item.number}`;

const isWritten = ({ body }) => Boolean(body.trim());

const isBegun = ({ text, comments }) => Boolean(text.trim()) || comments.some(isWritten);

// What is kept, `kept`, as a draft: one posted without words holds only that it is being posted.
const draftIn = (kept) => ({
  ...kept,
  text: kept?.text ?? "",
  comments: [...(kept?.comments ?? [])],
});

// Tells of a pull request whether the engineer wrote a review of it that is not posted, in any
// window, as it is kept now.
export function unpostedReviews() {
  const kept = keptValues(STORE);

  return (item) => {
    const draft = kept.get(keyOf(item));

    return Boolean(draft) && isBegun(draftIn(draft));
  };
}

const isSamePlace = (one, other) =>
  ["path", "line", "side", "commit"].every((part) => one[part] === other[part]);

const nameOf = ({ path, line, side, commit }) => `${path}:${line}:${side}:${commit}`;

// Where GitHub puts a comment on `entry` of a diff: a removed line is of the old side.
const placeOf = (entry) =>
  entry.kind === "del" ? { line: entry.old, side: "LEFT" } : { line: entry.new, side: "RIGHT" };

// `headOf(item)` is the commit whose changes the page shows, which the Hub may not know yet: what
// is written is of that one. `showFile(item, path, place)` opens a file of the changes at a line,
// and `onPosted(item)` runs once GitHub took a review of `item`.
export function ownReviews({ redraw, headOf, showFile, onPosted }) {
  // By pull request, as this window has it.
  const drafts = new Map();
  // By pull request: `verdict`, the one being posted, `posted`, the one that last was, why it was
  // not (`error`), the section as it was drawn, and what shows the comments in it (`refresh`).
  const states = new Map();
  // The box of a comment under its line, once it was drawn.
  const boxes = new WeakMap();

  function stateOf(key) {
    if (!states.has(key)) {
      states.set(key, {
        verdict: null,
        error: null,
        posted: null,
        // What others wrote of it is in this window's draft up to here (`keptMark`).
        mark: -1,
        section: null,
        says: null,
        drawnFor: null,
        refresh: null,
      });
    }

    return states.get(key);
  }

  function draftOf(key) {
    if (!drafts.has(key)) drafts.set(key, { text: "", comments: [] });

    const draft = drafts.get(key);
    const state = stateOf(key);
    const mark = keptMark(STORE, key);
    // What is being posted stays as it is until it was.
    if (state.mark !== mark && !state.verdict) {
      state.mark = mark;
      takeKept(draft, draftIn(keptValue(STORE, key)));
    }

    return draft;
  }

  // Makes `draft`, this window's, say what is kept, which another window may have changed. A
  // comment both have stays the same one, with its box, and one with nothing in it yet stays.
  function takeKept(draft, { text, comments }) {
    draft.text = text;
    const known = draft.comments;
    const kept = comments.map((comment) => {
      const own = known.find((each) => isSamePlace(each, comment));
      if (!own) return { ...comment };

      own.body = comment.body;
      const area = boxes.get(own)?.querySelector("textarea");
      if (area && area.value !== own.body) area.value = own.body;

      return own;
    });
    draft.comments = kept.concat(known.filter((each) => !kept.includes(each) && !isWritten(each)));
  }

  // Makes `change` to the draft of `key`, here and in what is kept, which another window may have
  // written in too. `store` is `releaseKept` once a post ended.
  function keep(key, change, store = changeKept) {
    // As it is on screen: what others wrote is taken in once the page is drawn again.
    change(drafts.get(key) ?? draftOf(key));
    store(STORE, key, (kept) => {
      const draft = draftIn(kept);
      change(draft);

      return draft.text.trim() || draft.comments.length > 0 || draft.posting ? draft : null;
    });
  }

  // Keeps what `comment`, one of this window's draft, says now.
  function keepComment(key, comment) {
    const written = isWritten(comment) ? [{ ...comment }] : [];
    keep(key, (draft) => {
      const at = draft.comments.findIndex((each) => isSamePlace(each, comment));
      if (at >= 0 && draft.comments[at] === comment) return;

      if (at >= 0) draft.comments.splice(at, 1, ...written);
      else draft.comments.push(...written);
    });
  }

  function remove(key, comment) {
    // The keyboard goes on from the comment's line, or from the review without one.
    let row = boxes.get(comment)?.previousElementSibling;
    // What others said on the line stands between.
    while (row?.matches(".brief-said")) row = row.previousElementSibling;
    const line = row?.querySelector("button.changes-number");
    boxes.get(comment)?.remove();
    keep(key, (draft) => {
      draft.comments = draft.comments.filter((each) => !isSamePlace(each, comment));
    });
    const { section, refresh } = stateOf(key);
    const isListed = Boolean(section?.contains(document.activeElement));
    refresh?.();
    const next = (!isListed && line) || section?.querySelector('[data-focus-key="own-review"]');
    next?.focus({ preventScroll: true });
  }

  // Whether the review of `key` is being posted, from here or from another window.
  const isHeld = (key) => Boolean(stateOf(key).verdict) || isPostedElsewhere(STORE, key);

  // Whether what is written of `key` can be changed: not while it is being posted.
  function holdBoxes(key, isHeld) {
    for (const comment of draftOf(key).comments) {
      const box = boxes.get(comment);
      if (!box) continue;

      box.querySelector("textarea").readOnly = isHeld;
      box.querySelector("button").disabled = isHeld;
    }
  }

  // The comment written on `at` of file `path` of `item`, at the commit it is at now.
  const commentAt = (item, path, at) =>
    draftOf(keyOf(item)).comments.find(
      (each) =>
        each.path === path &&
        each.line === at.line &&
        each.side === at.side &&
        each.commit === headOf(item),
    );

  const isCommented = (item, path, entry) => Boolean(commentAt(item, path, placeOf(entry)));

  // The number of line `entry` of file `path`, which a click comments on, in the box under `row`.
  function numberButton(item, path, entry, row) {
    const at = placeOf(entry);
    const button = plainButton("changes-number", String(at.line));
    button.title = "Comment on this line";
    button.setAttribute("aria-label", `Comment on line ${at.line}`);
    button.addEventListener("click", () => {
      let comment = commentAt(item, path, at);
      if (!comment) {
        comment = { path, ...at, body: "", commit: headOf(item) };
        draftOf(keyOf(item)).comments.push(comment);
        // Under what others said on the line.
        let last = row;
        while (last.nextElementSibling?.matches(".brief-said")) last = last.nextElementSibling;
        last.after(commentBox(item, comment));
      }

      boxes.get(comment).querySelector("textarea").focus();
    });

    return button;
  }

  // The box of the comment written on line `entry` of file `path`, or null without one.
  function writtenOn(item, path, entry) {
    const comment = commentAt(item, path, placeOf(entry));

    return comment ? commentBox(item, comment) : null;
  }

  // The same box wherever it is shown, so what is being typed goes on when the page is drawn
  // again.
  function commentBox(item, comment) {
    if (boxes.has(comment)) return boxes.get(comment);

    const key = keyOf(item);
    const name = nameOf(comment);
    const box = el("div", "brief-own-comment");
    const area = el("textarea", "field");
    area.rows = 2;
    area.value = comment.body;
    area.readOnly = isHeld(key);
    area.placeholder = "Your comment, posted with your review";
    area.setAttribute("aria-label", `Your comment on line ${comment.line}`);
    area.dataset.focusKey = `own-comment:${name}`;
    area.addEventListener("input", () => {
      comment.body = area.value;
      keepComment(key, comment);
      stateOf(key).refresh?.();
    });
    box.append(area, removeButton(key, comment, `own-comment-remove:${name}`));
    boxes.set(comment, box);

    return box;
  }

  const removeButton = (key, comment, focusKey) =>
    holdButton("trash", "Remove the comment", () => remove(key, comment), {
      key: focusKey,
      disabled: isHeld(key),
    });

  // The row of a comment in the review's list, `{ row, says }`: a click goes to its line in the
  // changes. One written on an earlier commit has no line there any more: its box is in the row,
  // and it is posted in the review's own words.
  function commentRow(item, key, comment) {
    const { path, line, side, commit } = comment;
    const name = `${path}:${line}`;
    if (commit !== headOf(item)) {
      const about = el("div", "brief-own-row");
      about.append(
        el("span", "brief-path is-missing", name),
        el("span", "tone-attention", "on an earlier commit"),
      );
      const row = el("div");
      row.append(about, commentBox(item, comment));

      return { row, says: null };
    }

    const place = plainButton("brief-path", name);
    place.dataset.focusKey = `own-review-comment:${nameOf(comment)}`;
    place.addEventListener("click", () => showFile(item, path, { line, before: side === "LEFT" }));
    const says = el("span", "brief-own-words");
    const row = el("div", "brief-own-row");
    row.append(place, says, removeButton(key, comment, `own-review-remove:${nameOf(comment)}`));

    return { row, says };
  }

  // Shows in `list` the comments written on lines, `rows` those it has by comment, and leaves in
  // place what stays: one of them may be typed in, and is listed until it is removed.
  function listComments(item, key, list, rows) {
    const { comments } = draftOf(key);
    const head = headOf(item);
    const listed = comments.filter(
      (each) => isWritten(each) || (each.commit !== head && rows.has(each)),
    );
    for (const comment of listed) {
      if (!rows.has(comment)) rows.set(comment, commentRow(item, key, comment));
      const { says } = rows.get(comment);
      if (says) says.textContent = says.title = comment.body.trim();
    }

    const nodes = listed.map((comment) => rows.get(comment).row);
    const isSame =
      nodes.length === list.children.length &&
      nodes.every((node, at) => node === list.children[at]);
    if (!isSame) list.replaceChildren(...nodes);
  }

  async function post(item, key, verdict) {
    const state = stateOf(key);
    if (state.verdict) return;

    const draft = draftOf(key);
    const head = headOf(item);
    const { text } = draft;
    const begun = [...draft.comments];
    const sent = begun.filter(isWritten).map((comment) => ({ ...comment }));
    Object.assign(state, { verdict, error: null, posted: null });
    holdBoxes(key, true);
    redraw();
    try {
      await claimKept(STORE, key);
      await postText(`api/pr/review?repo=${encodeURIComponent(item.repoPath)}`, {
        number: item.number,
        head: head ?? "",
        verdict,
        body: text,
        comments: sent,
      });
      for (const comment of begun) boxes.get(comment)?.remove();
      // What another window wrote meanwhile is not on GitHub.
      const isPosted = (each) =>
        begun.includes(each) ||
        sent.some((one) => isSamePlace(one, each) && one.body === each.body);
      const takeOut = (each) => {
        if (each.text === text) each.text = "";
        each.comments = each.comments.filter((comment) => !isPosted(comment));
      };
      keep(key, takeOut, releaseKept);
      state.posted = { verdict, head };
      onPosted(item);
    } catch (error) {
      state.error = errorText(error);
      keep(key, () => {}, releaseKept);
    } finally {
      state.verdict = null;
      holdBoxes(key, false);
      redraw();
    }
  }

  // What stands under a review of `item`, a pull request that ended before it was posted: Postil
  // posts to open ones only, so the words are the engineer's to take.
  function endedActs(key) {
    const acts = el("div", "brief-own-acts");
    const says = el("span", "brief-quiet", "It is no longer open: post it on GitHub yourself");
    const copy = pill(
      "Copy your words",
      async () => {
        const { text, comments } = draftOf(key);
        const onLines = comments
          .filter(isWritten)
          .map(({ path, line, body }) => `${path}:${line}\n${body.trim()}`);
        const how = await copyText([text.trim(), ...onLines].filter(Boolean).join("\n\n"));
        says.textContent = how ? "Copied" : "Your words could not be copied";
      },
      { icon: "copy", key: "own-review:copy" },
    );
    acts.append(says, copy);

    return acts;
  }

  // The review of pull request `item`, open or kept as it ended (`isKept`, pr-brief.js); `isOwn`
  // when the engineer opened it, which leaves them a comment alone. The section stays the same
  // node while it shows the same.
  function ownReviewSection(item, { isOwn = false } = {}) {
    const key = keyOf(item);
    const state = stateOf(key);
    const { verdict, error } = state;
    const shown = headOf(item);
    const { text } = draftOf(key);
    const held = isHeld(key);
    const drawnFor = JSON.stringify([shown, isOwn, verdict, error, state.mark, held, item.endedAs]);
    if (state.section && state.drawnFor === drawnFor) {
      state.says.textContent = saysOf(item, state);

      return state.section;
    }

    holdBoxes(key, held);
    const section = el("section", "brief-own");
    const head = el("header", "brief-section-head");
    const says = el("span", "brief-quiet", saysOf(item, state));
    head.append(uiIcon("pencil"), el("strong", "", "Your review"), says);

    const area = el("textarea", "field");
    area.rows = 3;
    area.value = text;
    area.readOnly = held;
    area.placeholder = "What do you think of it?";
    area.setAttribute("aria-label", "Your review");
    area.dataset.focusKey = "own-review";

    const act = (name) => () => void post(item, key, name);
    const options = (name) => ({ key: `own-review:${name}`, disabled: held });
    // GitHub takes neither without words.
    const worded = [pill("Comment", act("comment"), { icon: "ask", ...options("comment") })];
    const acts = el("div", "brief-own-acts");
    const goes = el("span", "brief-quiet");
    let approve = null;
    if (!isOwn) {
      worded.push(
        pill("Ask for changes", act("requestChanges"), {
          icon: "pencil",
          tone: "you",
          ...options("requestChanges"),
        }),
      );
      approve = confirmPill("Approve", act("approve"), {
        icon: "check",
        tone: "done",
        armKey: `own-review:${key}:${shown}`,
        ...options("approve"),
      });
    }

    acts.append(goes, ...worded, ...(approve ? [approve] : []));

    const written = el("div", "brief-own-rows");
    const rows = new Map();
    const refresh = () => {
      listComments(item, key, written, rows);
      const count = draftOf(key).comments.filter(isWritten).length;
      const isBlank = !area.value.trim() && count === 0;
      for (const button of worded) button.disabled = held || isBlank;
      const more = count > 0 ? ` with ${countText(count, "comment")} on lines` : "";
      goes.textContent = isOwn
        ? "GitHub lets no one approve their own pull request"
        : `Goes to GitHub under your name${more}`;
    };
    area.addEventListener("input", () => {
      const written = area.value;
      keep(key, (draft) => {
        draft.text = written;
      });
      refresh();
    });
    refresh();

    section.append(head, written, area);
    if (error) section.append(el("div", "brief-own-error", `Not posted: ${error}`));
    section.append(item.endedAs ? endedActs(key) : acts);
    Object.assign(state, { section, says, drawnFor, refresh });

    return section;
  }

  // What stands beside the section's title: the review being posted, or what was last posted.
  function saysOf(item, { verdict, posted }) {
    if (verdict) return "Posting…";
    if (isPostedElsewhere(STORE, keyOf(item))) return "Another window is posting it…";

    const isPosted = posted && posted.head === headOf(item);
    const own = ownReviewOf(item);
    if (own && !(isPosted && posted.verdict === "comment")) {
      return `${POSTED[own.verdict]} · ${formatAge(own.at)}`;
    }

    if (isPosted) return POSTED[posted.verdict];

    const past = pastOwnReviewOf(item);

    return past ? `${POSTED[past.verdict]} before the last commits · ${formatAge(past.at)}` : "";
  }

  // Whether the engineer wrote something of `item` that is not posted yet.
  const isUnposted = (item) => isBegun(draftOf(keyOf(item)));

  // Changes once this window took in what another one wrote in the review of `item`: its comments
  // are under other lines.
  function othersWrote(item) {
    const key = keyOf(item);
    draftOf(key);

    return stateOf(key).mark;
  }

  return { ownReviewSection, numberButton, writtenOn, isCommented, isUnposted, othersWrote };
}
