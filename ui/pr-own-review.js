// The engineer's own review of a pull request, on its page (pr-brief.js): what they write on the
// lines of its changes and, at the end, of the whole, and whether they approve it, posted to
// GitHub together under their name.

import { confirmPill, holdButton, pill } from "./cockpit-parts.js";
import { countText, el, errorText, plainButton } from "./dom.js";
import { formatAge, ownReviewOf } from "./hub.js";
import { postText } from "./hub-load.js";
import { readChoice, saveChoice } from "./storage.js";
import { uiIcon } from "./ui-icons.js";

const STORAGE_KEY = "postil.own-reviews";
// The pull requests whose unposted words are kept, the last written in first to stay.
const DRAFTS_KEPT = 50;

const POSTED = {
  comment: "Your comment is on GitHub",
  approve: "You approved it",
  requestChanges: "You asked for changes",
};

// What was written and not posted before, by pull request: `{ text, comments }`, each comment as
// `POST /api/pr/review` takes it.
function keptDrafts() {
  try {
    const kept = JSON.parse(readChoice(STORAGE_KEY) ?? "[]");

    return new Map(kept.filter(([, draft]) => Array.isArray(draft?.comments)));
  } catch {
    return new Map();
  }
}

const keyOf = (item) => `${item.repoPath}\n${item.number}`;

const isWritten = ({ body }) => Boolean(body.trim());

// Where GitHub puts a comment on `entry` of a diff: a removed line is of the old side.
const placeOf = (entry) =>
  entry.kind === "del" ? { line: entry.old, side: "LEFT" } : { line: entry.new, side: "RIGHT" };

// `showFile(item, path, place)` opens a file of the changes at a line, and `onPosted(item)` runs
// once GitHub took a review of `item`.
export function ownReviews({ redraw, showFile, onPosted }) {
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
        section: null,
        says: null,
        drawnFor: null,
        refresh: null,
      });
    }

    return states.get(key);
  }

  function draftOf(key) {
    if (!drafts.has(key)) drafts.set(key, keptDrafts().get(key) ?? { text: "", comments: [] });

    return drafts.get(key);
  }

  function keep(key) {
    const { text, comments } = draftOf(key);
    const written = comments.filter(isWritten);
    // Read again: another window may have written of another pull request since.
    const kept = keptDrafts();
    kept.delete(key);
    if (text.trim() || written.length > 0) kept.set(key, { text, comments: written });
    if (kept.size > DRAFTS_KEPT) kept.delete(kept.keys().next().value);
    saveChoice(STORAGE_KEY, JSON.stringify([...kept]));
  }

  function remove(key, comment) {
    const draft = draftOf(key);
    draft.comments = draft.comments.filter((each) => each !== comment);
    boxes.get(comment)?.remove();
    keep(key);
    stateOf(key).refresh?.();
  }

  // The comment written on `at` of file `path` of `item`, at the commit it is at now.
  const commentAt = (item, path, at) =>
    draftOf(keyOf(item)).comments.find(
      (each) =>
        each.path === path &&
        each.line === at.line &&
        each.side === at.side &&
        each.commit === item.headOid,
    );

  // The number of line `entry` of file `path`, which a click comments on, in the box under `row`.
  function numberButton(item, path, entry, row) {
    const at = placeOf(entry);
    const button = plainButton("changes-number", String(at.line));
    button.title = "Comment on this line";
    button.setAttribute("aria-label", `Comment on line ${at.line}`);
    button.addEventListener("click", () => {
      let comment = commentAt(item, path, at);
      if (!comment) {
        comment = { path, ...at, body: "", commit: item.headOid };
        draftOf(keyOf(item)).comments.push(comment);
        row.after(commentBox(item, comment));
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

  function commentBox(item, comment) {
    const key = keyOf(item);
    const name = `${comment.path}:${comment.line}:${comment.side}`;
    const box = el("div", "brief-own-comment");
    const area = el("textarea", "field");
    area.rows = 2;
    area.value = comment.body;
    area.placeholder = "Your comment, posted with your review";
    area.setAttribute("aria-label", `Your comment on line ${comment.line}`);
    area.dataset.focusKey = `own-comment:${name}`;
    area.addEventListener("input", () => {
      comment.body = area.value;
      keep(key);
      stateOf(key).refresh?.();
    });
    box.append(area, removeButton(key, comment, `own-comment-remove:${name}`));
    boxes.set(comment, box);

    return box;
  }

  const removeButton = (key, comment, focusKey) =>
    holdButton("trash", "Remove the comment", () => remove(key, comment), { key: focusKey });

  // The comments written on lines, a row each: a click goes to one in the changes. One written
  // on an earlier commit has no line there any more, and is posted in the review's own words.
  function commentRows(item, key) {
    return draftOf(key)
      .comments.filter(isWritten)
      .map((comment, at) => {
        const { path, line, side, body, commit } = comment;
        const isPast = commit !== item.headOid;
        const name = `${path}:${line}`;
        const place = isPast
          ? el("span", "brief-path is-missing", name)
          : plainButton("brief-path", name);
        if (!isPast) {
          place.dataset.focusKey = `own-review-comment:${at}`;
          place.addEventListener("click", () =>
            showFile(item, path, { line, before: side === "LEFT" }),
          );
        }

        const says = el("span", "brief-own-words", body.trim());
        says.title = body.trim();
        const row = el("div", "brief-own-row");
        row.append(place, says);
        if (isPast) row.append(el("span", "tone-attention", "on an earlier commit"));
        row.append(removeButton(key, comment, `own-review-remove:${at}`));

        return row;
      });
  }

  async function post(item, key, verdict) {
    const state = stateOf(key);
    if (state.verdict) return;

    const draft = draftOf(key);
    const sent = draft.comments
      .filter(isWritten)
      .map((comment) => ({ comment, was: comment.body }));
    Object.assign(state, { verdict, error: null, posted: null });
    redraw();
    try {
      await postText(`api/pr/review?repo=${encodeURIComponent(item.repoPath)}`, {
        number: item.number,
        head: item.headOid ?? "",
        verdict,
        body: draft.text,
        comments: sent.map(({ comment }) => comment),
      });
      draft.text = "";
      // One written further meanwhile is not all on GitHub.
      for (const { comment, was } of sent) if (comment.body === was) remove(key, comment);
      keep(key);
      state.posted = { verdict, head: item.headOid };
      onPosted(item);
    } catch (error) {
      state.error = errorText(error);
    } finally {
      state.verdict = null;
      redraw();
    }
  }

  // The review of open pull request `item`; `isOwn` when the engineer opened it, which leaves them
  // a comment alone. The section stays the same node while it shows the same.
  function ownReviewSection(item, { isOwn = false } = {}) {
    const key = keyOf(item);
    const state = stateOf(key);
    const { verdict, error } = state;
    const drawnFor = JSON.stringify([item.headOid, isOwn, verdict, error]);
    if (state.section && state.drawnFor === drawnFor) {
      state.says.textContent = saysOf(item, state);

      return state.section;
    }

    const section = el("section", "brief-own");
    const head = el("header", "brief-section-head");
    const says = el("span", "brief-quiet", saysOf(item, state));
    head.append(uiIcon("pencil"), el("strong", "", "Your review"), says);

    const area = el("textarea", "field");
    area.rows = 3;
    area.value = draftOf(key).text;
    area.readOnly = Boolean(verdict);
    area.placeholder = "What do you think of it?";
    area.setAttribute("aria-label", "Your review");
    area.dataset.focusKey = "own-review";

    const act = (name) => () => void post(item, key, name);
    const options = (name) => ({ key: `own-review:${name}`, disabled: Boolean(verdict) });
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
        armKey: `own-review:${key}:${item.headOid}`,
        ...options("approve"),
      });
    }

    acts.append(goes, ...worded, ...(approve ? [approve] : []));

    const written = el("div", "brief-own-rows");
    const refresh = () => {
      const rows = commentRows(item, key);
      written.replaceChildren(...rows);
      const isBlank = !area.value.trim() && rows.length === 0;
      for (const button of worded) button.disabled = Boolean(verdict) || isBlank;
      const count = rows.length > 0 ? ` with ${countText(rows.length, "comment")} on lines` : "";
      goes.textContent = isOwn
        ? "GitHub lets no one approve their own pull request"
        : `Goes to GitHub under your name${count}`;
    };
    area.addEventListener("input", () => {
      draftOf(key).text = area.value;
      keep(key);
      refresh();
    });
    refresh();

    section.append(head, written, area);
    if (error) section.append(el("div", "brief-own-error", `Not posted: ${error}`));
    section.append(acts);
    Object.assign(state, { section, says, drawnFor, refresh });

    return section;
  }

  // What stands beside the section's title: the review being posted, or what was last posted.
  function saysOf(item, { verdict, posted }) {
    if (verdict) return "Posting…";

    const isPosted = posted && posted.head === item.headOid;
    const own = ownReviewOf(item);
    if (own && !(isPosted && posted.verdict === "comment")) {
      return `${POSTED[own.verdict]} · ${formatAge(own.at)}`;
    }

    return isPosted ? POSTED[posted.verdict] : "";
  }

  return { ownReviewSection, numberButton, writtenOn };
}
