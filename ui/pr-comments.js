// What others said of a pull request or an issue on GitHub, for the one who reviews it: the
// conversations of its page (pr-brief.js, hub-triage.js), and what the work view
// (runs-view-thread.js) shows of a comment too.

import { pill } from "./cockpit-parts.js";
import { countText, el, errorText, plainButton, webUrl } from "./dom.js";
import { formatAge } from "./hub.js";
import { fetchJson } from "./hub-load.js";
import { isLongText, markdownView, wordsOf } from "./markdown-view.js";
import { prAnswers } from "./pr-answer.js";
import { commenterOf, commentThreads } from "./reviews-overview.js";
import { uiIcon } from "./ui-icons.js";
import { written } from "./unseen.js";

// How many open conversations are listed at first.
const THREADS_SHOWN = 5;
// A comment longer than this is folded.
const LONG_COMMENT = { chars: 700, lines: 12 };
const MAX_COMMENT = 60_000;
// GitHub does not always count what happens to a conversation (one resolved) as an update of its
// pull request: what was read this long ago, in milliseconds, is read again.
const READ_FOR = 5 * 60_000;
// The pull requests whose comments are kept, the last read first to stay.
const READS_KEPT = 12;

// GitHub's own name for an account that was deleted.
const GHOST = "ghost";

const NO_TALKS = { got: null, talks: [], head: null };

const keyOf = (item) => `${item.repoPath}\n${item.number}`;

// Where review comment `comment` was made, in words.
export function commentPlace({ path, line, outdated, before }) {
  if (!path) return "General";

  const age = outdated ? " (outdated)" : before ? " (before the change)" : "";

  return `${path}${line ? `:${line}` : ""}${age}`;
}

// The way to `comment` on GitHub, or null for one without an address.
export function commentLink({ url, author }) {
  const href = webUrl(url);
  if (!href) return null;

  const link = el("a", "icon-button");
  link.href = href;
  link.rel = "noopener noreferrer";
  link.title = "Open the comment on GitHub";
  link.setAttribute("aria-label", `Open the comment by ${author || GHOST} on GitHub`);
  link.append(uiIcon("externalLink"));

  return link;
}

const madeAt = ({ createdAt }) => Date.parse(createdAt) || 0;
const isIssue = ({ kind }) => kind === "issue";
const lastAt = (talk) => Math.max(...talk.map(madeAt));
// The conversation last written in first.
const byLastWritten = (a, b) => lastAt(b) - lastAt(a);

const threadOf = ([{ thread }]) => thread?.id;

// The `comments` of a pull request by conversation, `{ open, resolved }`: each a list of its
// comments in the order they were made, the conversation last written in first. One that says
// nothing to a reader (a bot's notes to itself) is left out.
export function conversationsOf(comments) {
  const grouped = (list) => {
    // By conversation: the replies of one whose first comment was deleted are together too.
    const talks = new Map();
    for (const comment of list) {
      const key = comment.thread?.id ?? comment.replyTo ?? comment.id;
      if (talks.has(key)) talks.get(key).push(comment);
      else talks.set(key, [comment]);
    }

    return [...talks.values()]
      .filter((talk) => talk.some(({ body }) => wordsOf(body)))
      .toSorted(byLastWritten);
  };
  const { open, resolved } = commentThreads(comments);

  return { open: grouped(open), resolved: grouped(resolved) };
}

// What the page says of a review, an approval or a request for changes: `{ tone, icon, says,
// notes }`, `notes` what makes it count for less. Only an approval that counts for what is there
// now is green. `isAwaited` for one whose author is asked to review again.
export function reviewSays({ state, outdated, canWrite }, isAwaited = false) {
  const notes = [
    outdated ? "on an earlier commit" : "",
    canWrite ? "" : "no write access",
    isAwaited ? "asked to review again" : "",
  ].filter(Boolean);

  return state === "APPROVED"
    ? { tone: notes.length > 0 ? "rest" : "done", icon: "check", says: "approved", notes }
    : { tone: "attention", icon: "pencil", says: "asked for changes", notes };
}

// Whose review is awaited, in words: the `people` GitHub names, and how many `others`.
export function awaitedNames(people, others) {
  const names = people.map((name) => `@${name}`);
  if (others > 0) names.push(countText(others, names.length > 0 ? "other" : "reviewer"));

  return names.join(", ");
}

// How long ago `comment` was made, or null when that is not known.
function ageOf({ createdAt }) {
  const age = formatAge(createdAt);
  if (!age) return null;

  const time = el("time", "brief-quiet", age);
  time.dateTime = createdAt;
  time.title = new Date(createdAt).toLocaleString();

  return time;
}

// `filesOf(item)` is what is known of the changes of a pull request, `{ files, error }`, and
// `showFile(item, path, place)` opens one of its files, at a line when `place` names one.
export function prConversations({ filesOf, showFile, redraw }) {
  // By pull request: the comments last read, and what the reviewer opened of them.
  const reads = new Map();
  const { answerRow, isWriting, othersWrote } = prAnswers({
    readAgain: readWhatIsNew,
    foldOf,
    redraw,
  });

  // The comments of `item`, read again whenever GitHub says it changed, and when they are old;
  // until the new ones are here, those read before.
  function commentsOf(item) {
    const key = keyOf(item);
    let read = reads.get(key);
    if (!read) {
      read = {
        version: null,
        readAt: 0,
        isReading: false,
        asked: 0,
        got: 0,
        talk: null,
        error: null,
        isAll: false,
        isResolvedOpen: false,
        unfolded: new Set(),
        // The ids of the conversations listed, and of those in the opened fold of the resolved
        // ones; and the conversations listed for the reply being written in them alone.
        listed: new Set(),
        inFold: new Set(),
        held: [],
        // The first comments of the conversations drawn: a new comment on an issue comes below
        // those being read, and takes none of them away.
        drawn: new Set(),
        section: null,
        drawnFor: null,
        onLines: NO_TALKS,
      };
      reads.set(key, read);
      if (reads.size > READS_KEPT) reads.delete(reads.keys().next().value);
    }

    // One that ended while its page was open is read no more: Postil reads the open ones.
    if (item.endedAs) return read;

    const version = String(item.updatedAt ?? "");
    if (read.version !== version || Date.now() - read.readAt > READ_FOR) {
      read.version = version;
      void readAgain(item, read);
    }

    return read;
  }

  async function readAgain(item, read, onRead = () => {}) {
    read.asked += 1;
    read.readAt = Date.now();
    read.isReading = true;
    const { asked } = read;
    let talk = null;
    let error = null;
    try {
      const query = `repo=${encodeURIComponent(item.repoPath)}&number=${item.number}`;
      const kind = isIssue(item) ? "issue" : "pull";
      talk = await fetchJson(`api/hub/${kind}/comments?${query}`);
    } catch (failure) {
      error = errorText(failure);
    }

    if (asked !== read.asked) return;

    read.isReading = false;
    const isSame = error === read.error && JSON.stringify(talk) === JSON.stringify(read.talk);
    if (!isSame) read.got += 1;
    read.talk = talk ?? read.talk;
    read.error = error;
    if (talk) onRead(talk.comments);
    redraw();
  }

  // The conversations of `item`. The section stays the same node while it shows the same, so
  // what was opened or selected in it stays so; only the ages move on.
  function conversationSection(item) {
    const read = commentsOf(item);
    const { files, error } = filesOf(item);
    const drawnFor = () => {
      const held = read.held.filter(isWriting).map(threadOf);

      const drawn = [read.got, read.error, read.isAll, Boolean(files), error, held, othersWrote()];

      return JSON.stringify([...drawn, item.endedAs]);
    };
    if (read.section && read.drawnFor === drawnFor()) {
      for (const age of read.section.querySelectorAll("time")) {
        age.textContent = formatAge(age.dateTime);
      }
      syncAgain(read);

      return read.section;
    }

    // Of an issue's comments of one second, which GitHub gives in order, the last is the newest;
    // those of a pull request are mostly of one review, and stay in its order.
    const comments = read.talk?.comments ?? [];
    const talks = conversationsOf(isIssue(item) ? comments.toReversed() : comments);
    const section = el("section", "brief-talk");
    section.append(sectionHead(item, read, talks));
    if (read.error) section.append(errorLine(item, read));

    if (read.talk) section.append(...reviewRows(read.talk));

    // One listed stays so while a reply to it is written, whatever others do meanwhile: resolve
    // it, or start conversations that come before it.
    const { listed, inFold } = read;
    const isFirst = ([{ id }], at) =>
      read.isAll || at < THREADS_SHOWN || (isIssue(item) && read.drawn.has(id));
    const first = talks.open.filter(isFirst);
    const rest = talks.open.filter((talk) => !first.includes(talk));
    const settled = talks.resolved.filter((talk) => listed.has(threadOf(talk)) && isWriting(talk));
    // One in the fold is listed once it is opened again.
    const pushedOut = rest.filter(
      (talk) => (listed.has(threadOf(talk)) || inFold.has(threadOf(talk))) && isWriting(talk),
    );
    const shown = [...first, ...pushedOut, ...settled].toSorted(byLastWritten);
    // An issue's comments follow from each other: they read down, the newest last.
    if (isIssue(item)) shown.reverse();
    section.append(
      ...shown.map((talk) => (settled.includes(talk) ? settledBox : talkBox)(item, read, talk)),
    );
    Object.assign(read, {
      listed: new Set(shown.map(threadOf)),
      inFold: new Set(),
      held: [...pushedOut, ...settled],
      drawn: new Set(shown.map(([{ id }]) => id)),
    });
    const hidden = rest.filter((talk) => !pushedOut.includes(talk));
    if (hidden.length > 0) {
      const all = pill(
        `Show all ${talks.open.length}`,
        () => {
          read.isAll = true;
          redraw();
          // The keyboard goes on with the first conversation that was not shown.
          const next = isIssue(item) ? hidden.at(-1) : hidden[0];
          boxOf(read, next[0].id)?.querySelector("button, a")?.focus({ preventScroll: true });
        },
        { key: "brief-talk-all" },
      );
      const line = el("div", "brief-talk-more");
      line.append(all);
      if (isIssue(item)) section.querySelector(".brief-thread").before(line);
      else section.append(line);
    }

    const folded = talks.resolved.filter((talk) => !settled.includes(talk));
    if (folded.length > 0) section.append(resolvedBox(item, read, folded));

    Object.assign(read, { section, drawnFor: drawnFor() });

    return section;
  }

  function sectionHead(item, read, { open, resolved }) {
    const counts = [
      open.length > 0 && isIssue(item) ? countText(open.length, "comment") : "",
      open.length > 0 && !isIssue(item) ? `${open.length} open` : "",
      resolved.length > 0 ? `${resolved.length} resolved` : "",
    ];
    const known = counts.filter(Boolean).join(" · ") || "No comments yet";
    const unknown = read.error ? "" : "Reading what was said…";
    const head = el("header", "brief-section-head");
    head.append(
      uiIcon("ask"),
      el("strong", "", "Conversation"),
      el("span", "brief-quiet", read.talk ? known : unknown),
    );

    const again = plainButton("icon-button brief-again");
    again.dataset.focusKey = "brief-talk-again";
    again.title = "Read it again from GitHub";
    again.setAttribute("aria-label", "Read the conversation again");
    again.append(uiIcon("refresh"));
    again.addEventListener("click", () => askAgain(item, read));
    if (!item.endedAs) head.append(again);
    read.again = again;
    syncAgain(read);

    return head;
  }

  function askAgain(item, read) {
    if (read.isReading) return;

    void readAgain(item, read);
    redraw();
  }

  function syncAgain({ again, isReading }) {
    again.setAttribute("aria-disabled", String(isReading));
    again.firstChild.classList.toggle("spinning", isReading);
  }

  // Who approved the pull request or asked for changes, and whose review is awaited.
  function reviewRows({ reviews, awaited, awaitedOthers }) {
    const rows = reviews.map((review, at) => {
      const author = review.author || GHOST;
      const { tone, icon, says, notes } = reviewSays(review, awaited.includes(author));
      const row = el("div", `brief-review tone-${tone}`);
      row.append(
        uiIcon(icon),
        el("strong", "", `@${author}`),
        el("span", "brief-review-says", says),
      );
      const time = ageOf(review);
      if (time) row.append(time);
      row.append(...notes.map((note) => el("span", "tone-attention", note)));

      const link = commentLink(review);
      if (link) {
        link.title = "Open the review on GitHub";
        link.setAttribute("aria-label", `Open the review by ${author} on GitHub`);
        link.dataset.focusKey = `brief-review:${at}`;
        row.append(link);
      }

      return row;
    });
    const reviewed = new Set(reviews.map(({ author }) => author));
    const first = awaited.filter((name) => !reviewed.has(name));
    const names = awaitedNames(first, awaitedOthers);
    if (names) {
      const row = el("div", "brief-review tone-rest");
      row.append(uiIcon("eye"), el("span", "", `Review asked of ${names}`));
      rows.push(row);
    }

    return rows;
  }

  function errorLine(item, read) {
    const what = read.talk ? "What was said since" : "What was said";
    const line = el("div", "brief-says");
    const retry = pill("Try again", () => askAgain(item, read), {
      icon: "refresh",
      key: "brief-talk-retry",
    });
    line.append(el("span", "", `${what} could not be read: ${read.error}`));
    if (!item.endedAs) line.append(retry);

    return line;
  }

  // The resolved conversations are dealt with: folded, and drawn once they are opened.
  function resolvedBox(item, read, talks) {
    const box = el("details", "brief-resolved");
    const head = el("summary", "", countText(talks.length, "resolved conversation"));
    head.dataset.focusKey = "brief-resolved";
    box.append(head);

    const draw = () => {
      read.isResolvedOpen = box.open;
      if (box.open && box.children.length === 1) {
        box.append(...talks.map((talk) => talkBox(item, read, talk)));
      }
      read.inFold = new Set(box.open ? talks.map(threadOf) : []);
    };
    box.open = read.isResolvedOpen;
    draw();
    box.addEventListener("toggle", draw);

    return box;
  }

  // A conversation resolved while a reply to it is written.
  function settledBox(item, read, talk) {
    const box = talkBox(item, read, talk);
    const still = item.endedAs ? "" : " You can still reply.";
    const says = `This conversation was resolved while you were writing.${still}`;
    box.querySelector(".brief-answer").before(el("div", "brief-quiet", says));

    return box;
  }

  function talkBox(item, read, talk) {
    const box = el("article", "brief-thread");
    box.dataset.talk = talk[0].id;
    if (talk[0].path) box.append(placeRow(item, talk[0]));
    box.append(...talk.map((comment) => commentBox(read, comment)));
    const answer = answerRow(item, talk);
    if (answer) box.append(answer);

    return box;
  }

  // Where in the changes a conversation is: its file, which a click opens below at its line.
  function placeRow(item, comment) {
    const { path, line, outdated, before } = comment;
    const { files, error } = filesOf(item);
    const says = written(commentPlace(comment));
    const isMissing = error || (files && !files.some((file) => file.path === path));
    if (isMissing) {
      const name = el("span", "brief-path is-missing", says);
      name.title = "Its changes are not shown here: see them on GitHub";

      return name;
    }

    const open = plainButton("brief-path", says);
    open.dataset.focusKey = `brief-talk:${comment.id}`;
    open.title = `Show the changes of ${written(path)}`;
    // An outdated line is one of an older version of the file.
    const place = line && !outdated ? { line, before } : null;
    open.addEventListener("click", () => showFile(item, path, place));

    return open;
  }

  // What is known of the conversations of `item`, which is not read for that.
  const knownOf = (item) => reads.get(keyOf(item));

  // The open conversations on lines of the changes of `item`, and the commit those lines are of,
  // `{ talks, head }`: the same while GitHub says the same.
  function talksOnLines(item) {
    const read = knownOf(item);
    if (!read) return NO_TALKS;

    if (read.onLines.got !== read.got) {
      const { open } = conversationsOf(read.talk?.comments ?? []);
      const talks = open.filter(([{ path, line, outdated }]) => path && line && !outdated);
      read.onLines = { got: read.got, talks, head: read.talk?.head };
    }

    return read.onLines;
  }

  // Conversation `talk` as its line in the changes shows it: what was said, and the way to where
  // it is answered.
  function lineTalk(item, talk) {
    const read = knownOf(item);
    const [{ id }] = talk;
    const box = el("div", "brief-said");
    const go = pill("Answer", () => showTalk(read, id), { icon: "ask", key: `line:talk:${id}` });
    go.title = "Show it in the conversation, to reply or resolve it";
    box.append(...talk.map((comment) => commentBox(read, comment, "line:")), go);

    return box;
  }

  // What shows conversation `id` of `item` when it is not listed.
  function foldOf(item, id) {
    const comments = knownOf(item)?.talk?.comments ?? [];
    const isResolved = comments.some(({ thread, resolved }) => resolved && thread?.id === id);

    return isResolved ? "brief-resolved" : "brief-talk-all";
  }

  // The box of the conversation whose first comment is `id`, or null while it is not drawn.
  const boxOf = (read, id) => read.section.querySelector(`[data-talk="${CSS.escape(id)}"]`);

  // Brings the conversation whose first comment is `id` into view, the keyboard with it.
  function showTalk(read, id) {
    if (!boxOf(read, id)) {
      read.isAll = true;
      redraw();
    }

    const box = boxOf(read, id);
    const answer = box?.querySelector(".brief-answer button") ?? box?.querySelector("button, a");
    answer?.focus({ preventScroll: true });
    box?.scrollIntoView({ block: "center" });
  }

  // `at` starts the names of its controls, which are those of the same comment elsewhere.
  function commentBox(read, comment, at = "") {
    const { says, ours } = commenterOf(comment);
    const box = el("div", `brief-comment${comment.replyTo ? " is-reply" : ""}`);
    const head = el("div", "brief-comment-head");
    head.append(
      el("strong", "", `@${comment.author || GHOST}`),
      el("span", ours ? "brief-quiet" : "tone-attention", says),
    );
    const time = ageOf(comment);
    if (time) head.append(time);

    const link = commentLink(comment);
    if (link) {
      link.dataset.focusKey = `${at}brief-comment-link:${comment.id}`;
      head.append(link);
    }

    // Of a repository that may not be the open one: a path it names is no button.
    const text = wordsOf(comment.body);
    const body = markdownView(text.slice(0, MAX_COMMENT), "md-small", { files: false });
    box.append(head, text ? body : el("p", "brief-quiet", "Nothing written."));
    if (isLongText(text, LONG_COMMENT)) box.append(unfoldPill(read, `${at}${comment.id}`, box));

    return box;
  }

  function unfoldPill(read, id, box) {
    const unfold = pill(
      "",
      () => {
        if (!read.unfolded.delete(id)) read.unfolded.add(id);
        show();
      },
      { key: `brief-comment:${id}` },
    );
    const show = () => {
      const isWhole = read.unfolded.has(id);
      box.classList.toggle("is-folded", !isWhole);
      unfold.lastChild.textContent = isWhole ? "Show less" : "Show all";
      unfold.setAttribute("aria-expanded", String(isWhole));
    };
    show();

    return unfold;
  }

  // What was read of `item` at last, `{ talk, error }`, both null until then.
  const talkOf = (item) => commentsOf(item);
  // What is known of them now, with nothing read: for an `item` that may be old, as a timer or a
  // control drawn before has it, whose version would pass for a change of the pull request.
  const knownTalkOf = (item) => reads.get(keyOf(item)) ?? { talk: null, error: null };
  const keptReadOf = (item) => reads.get(keyOf(item)) ?? commentsOf(item);

  // Reads the conversations of `item` again after the engineer did something in one, which is
  // drawn anew even when GitHub says the same.
  function readWhatIsNew(item, onRead) {
    const read = keptReadOf(item);
    read.got += 1;

    return readAgain(item, read, onRead);
  }

  // What was just posted is in no read under way.
  const readNow = (item) => void readAgain(item, keptReadOf(item));

  return { conversationSection, talksOnLines, lineTalk, talkOf, knownTalkOf, readNow };
}
