// The engineer's own review of a pull request, at the end of its page (pr-brief.js): what they
// write of it, and whether they approve it, posted to GitHub under their name.

import { confirmPill, pill } from "./cockpit-parts.js";
import { el, errorText } from "./dom.js";
import { formatAge, ownReviewOf } from "./hub.js";
import { postText } from "./hub-load.js";
import { readChoice, saveChoice } from "./storage.js";
import { uiIcon } from "./ui-icons.js";

const STORAGE_KEY = "postil.own-reviews";
// The unposted texts kept, the last written in first to stay.
const DRAFTS_KEPT = 50;

const POSTED = {
  comment: "Your comment is on GitHub",
  approve: "You approved it",
  requestChanges: "You asked for changes",
};

// The unposted texts kept from before, by pull request.
function keptDrafts() {
  try {
    const kept = JSON.parse(readChoice(STORAGE_KEY) ?? "[]");

    return new Map(kept.filter((each) => each.length === 2 && typeof each[1] === "string"));
  } catch {
    return new Map();
  }
}

// `onPosted(item)` runs once GitHub took a review of `item`.
export function ownReviews({ redraw, onPosted }) {
  let drafts = keptDrafts();
  // By pull request: `verdict`, the one being posted, `posted`, the one that last was, why it was
  // not (`error`), and the section as it was drawn.
  const states = new Map();

  function stateOf(key) {
    if (!states.has(key)) {
      states.set(key, {
        verdict: null,
        error: null,
        posted: null,
        section: null,
        says: null,
        drawnFor: null,
      });
    }

    return states.get(key);
  }

  function keep(key, text) {
    // Read again: another window may have written of another pull request since.
    drafts = keptDrafts();
    drafts.delete(key);
    if (text.trim()) drafts.set(key, text);
    if (drafts.size > DRAFTS_KEPT) drafts.delete(drafts.keys().next().value);
    saveChoice(STORAGE_KEY, JSON.stringify([...drafts]));
  }

  async function post(item, key, verdict) {
    const state = stateOf(key);
    if (state.verdict) return;

    Object.assign(state, { verdict, error: null, posted: null });
    redraw();
    try {
      await postText(`api/pr/review?repo=${encodeURIComponent(item.repoPath)}`, {
        number: item.number,
        head: item.headOid ?? "",
        verdict,
        body: drafts.get(key) ?? "",
      });
      keep(key, "");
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
    const key = `${item.repoPath}\n${item.number}`;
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
    area.value = drafts.get(key) ?? "";
    area.readOnly = Boolean(verdict);
    area.placeholder = "What do you think of it?";
    area.setAttribute("aria-label", "Your review");
    area.dataset.focusKey = "own-review";

    const act = (name) => () => void post(item, key, name);
    const options = (name) => ({ key: `own-review:${name}`, disabled: Boolean(verdict) });
    // GitHub takes neither without words.
    const worded = [pill("Comment", act("comment"), { icon: "ask", ...options("comment") })];
    const acts = el("div", "brief-own-acts");
    if (isOwn) {
      acts.append(
        el("span", "brief-quiet", "GitHub lets no one approve their own pull request"),
        ...worded,
      );
    } else {
      worded.push(
        pill("Ask for changes", act("requestChanges"), {
          icon: "pencil",
          tone: "you",
          ...options("requestChanges"),
        }),
      );
      const approve = confirmPill("Approve", act("approve"), {
        icon: "check",
        tone: "done",
        armKey: `own-review:${key}:${item.headOid}`,
        ...options("approve"),
      });
      acts.append(el("span", "brief-quiet", "Goes to GitHub under your name"), ...worded, approve);
    }

    const showWorded = () => {
      for (const button of worded) button.disabled = Boolean(verdict) || !area.value.trim();
    };
    area.addEventListener("input", () => {
      keep(key, area.value);
      showWorded();
    });
    showWorded();

    section.append(head, area);
    if (error) section.append(el("div", "brief-own-error", `Not posted: ${error}`));
    section.append(acts);
    Object.assign(state, { section, says, drawnFor });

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

  return { ownReviewSection };
}
