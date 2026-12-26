// What others said of a pull request on GitHub, for the one who reviews it: the conversations of
// its page (pr-brief.js), and what the work view (runs-view-thread.js) shows of a comment too.

import { pill } from "./cockpit-parts.js";
import { countText, el, errorText, plainButton, webUrl } from "./dom.js";
import { formatAge } from "./hub.js";
import { fetchJson } from "./hub-load.js";
import { isLongText, markdownView } from "./markdown-view.js";
import { commenterOf, commentThreads } from "./reviews-overview.js";
import { uiIcon } from "./ui-icons.js";

// How many open conversations are listed at first.
const THREADS_SHOWN = 5;
// A comment longer than this is folded.
const LONG_COMMENT = { chars: 700, lines: 12 };
const MAX_COMMENT = 60_000;
// The pull requests whose comments are kept, the last read first to stay.
const READS_KEPT = 12;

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
  link.setAttribute("aria-label", `Open the comment by ${author || "reviewer"} on GitHub`);
  link.append(uiIcon("externalLink"));

  return link;
}

// The `comments` of a pull request by conversation, `{ open, resolved }`: each a list of its
// comments in the order they were made, the conversation last written in first.
export function conversationsOf(comments) {
  const grouped = (list) => {
    const talks = [];
    for (const comment of list) {
      const talk = talks.at(-1);
      if (comment.replyTo && talk?.[0].id === comment.replyTo) talk.push(comment);
      else talks.push([comment]);
    }

    const madeAt = ({ createdAt }) => Date.parse(createdAt) || 0;
    const lastAt = (talk) => Math.max(...talk.map(madeAt));

    return talks.toSorted((a, b) => lastAt(b) - lastAt(a));
  };
  const { open, resolved } = commentThreads(comments);

  return { open: grouped(open), resolved: grouped(resolved) };
}

// `filesOf(item)` is what is known of the changes of a pull request, `{ files, error }`, and
// `showFile(item, path, place)` opens one of its files, at a line when `place` names one.
export function prConversations({ filesOf, showFile, redraw }) {
  // By pull request: the comments last read, and what the reviewer opened of them.
  const reads = new Map();

  // The comments of `item`, read again whenever GitHub says it changed; until the new ones are
  // here, those read before.
  function commentsOf(item) {
    const key = `${item.repoPath}\n${item.number}`;
    let read = reads.get(key);
    if (!read) {
      read = {
        version: null,
        asked: 0,
        got: 0,
        list: null,
        error: null,
        isAll: false,
        isResolvedOpen: false,
        unfolded: new Set(),
        section: null,
        drawnFor: null,
      };
      reads.set(key, read);
      if (reads.size > READS_KEPT) reads.delete(reads.keys().next().value);
    }

    const version = String(item.updatedAt ?? "");
    if (read.version !== version) {
      read.version = version;
      void readAgain(item, read);
    }

    return read;
  }

  async function readAgain(item, read) {
    read.asked += 1;
    const { asked } = read;
    let list = null;
    let error = null;
    try {
      const query = `repo=${encodeURIComponent(item.repoPath)}&number=${item.number}`;
      list = await fetchJson(`api/hub/pull/comments?${query}`);
    } catch (failure) {
      error = errorText(failure);
    }

    if (asked !== read.asked) return;

    read.got += 1;
    read.list = list ?? read.list;
    read.error = error;
    redraw();
  }

  // The conversations of `item`. The section stays the same node while it shows the same, so
  // what was opened or selected in it stays so; only the ages move on.
  function conversationSection(item) {
    const read = commentsOf(item);
    const { files, error } = filesOf(item);
    const drawnFor = JSON.stringify([read.got, read.error, read.isAll, Boolean(files), error]);
    if (read.section && read.drawnFor === drawnFor) {
      for (const age of read.section.querySelectorAll("time")) {
        age.textContent = formatAge(age.dateTime);
      }

      return read.section;
    }

    const talks = conversationsOf(read.list ?? []);
    const section = el("section", "brief-talk");
    section.append(sectionHead(read, talks));
    if (read.error) section.append(errorLine(item, read));

    const shown = read.isAll ? talks.open : talks.open.slice(0, THREADS_SHOWN);
    section.append(...shown.map((talk) => talkBox(item, read, talk)));
    if (talks.open.length > shown.length) {
      const all = pill(
        `Show all ${talks.open.length}`,
        () => {
          read.isAll = true;
          redraw();
        },
        { key: "brief-talk-all" },
      );
      const line = el("div", "brief-talk-more");
      line.append(all);
      section.append(line);
    }

    if (talks.resolved.length > 0) section.append(resolvedBox(item, read, talks.resolved));

    Object.assign(read, { section, drawnFor });

    return section;
  }

  function sectionHead(read, { open, resolved }) {
    const counts = [
      open.length > 0 ? `${open.length} open` : "",
      resolved.length > 0 ? `${resolved.length} resolved` : "",
    ];
    const known = counts.filter(Boolean).join(" · ") || "Nothing said yet";
    const unknown = read.error ? "" : "Reading what was said…";
    const head = el("header", "brief-section-head");
    head.append(
      uiIcon("ask"),
      el("strong", "", "Conversation"),
      el("span", "brief-quiet", read.list ? known : unknown),
    );

    return head;
  }

  function errorLine(item, read) {
    const what = read.list ? "What was said since" : "What was said";
    const line = el("div", "brief-says");
    const again = () => {
      read.error = null;
      void readAgain(item, read);
      redraw();
    };
    const retry = pill("Try again", again, { icon: "refresh", key: "brief-talk-retry" });
    line.append(el("span", "", `${what} could not be read: ${read.error}`), retry);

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
    };
    box.open = read.isResolvedOpen;
    draw();
    box.addEventListener("toggle", draw);

    return box;
  }

  function talkBox(item, read, talk) {
    const box = el("article", "brief-thread");
    if (talk[0].path) box.append(placeRow(item, talk[0]));
    box.append(...talk.map((comment) => commentBox(read, comment)));

    return box;
  }

  // Where in the changes a conversation is: its file, which a click opens below at its line.
  function placeRow(item, comment) {
    const { path, line, outdated, before } = comment;
    const { files, error } = filesOf(item);
    const says = commentPlace(comment);
    const isMissing = error || (files && !files.some((file) => file.path === path));
    if (isMissing) {
      const name = el("span", "brief-path is-missing", says);
      name.title = "Its changes are not shown here: see them on GitHub";

      return name;
    }

    const open = plainButton("brief-path", says);
    open.dataset.focusKey = `brief-talk:${comment.id}`;
    open.title = `Show the changes of ${path}`;
    // An outdated line is one of an older version of the file.
    const place = line && !outdated ? { line, before } : null;
    open.addEventListener("click", () => showFile(item, path, place));

    return open;
  }

  function commentBox(read, comment) {
    const { says, ours } = commenterOf(comment);
    const box = el("div", `brief-comment${comment.replyTo ? " is-reply" : ""}`);
    const head = el("div", "brief-comment-head");
    head.append(
      el("strong", "", `@${comment.author || "reviewer"}`),
      el("span", ours ? "brief-quiet" : "tone-attention", says),
    );
    const age = formatAge(comment.createdAt);
    if (age) {
      const time = el("time", "brief-quiet", age);
      time.dateTime = comment.createdAt;
      time.title = new Date(comment.createdAt).toLocaleString();
      head.append(time);
    }

    const link = commentLink(comment);
    if (link) head.append(link);

    // Of a repository that may not be the open one: a path it names is no button.
    const body = markdownView(comment.body.slice(0, MAX_COMMENT), "md-small", { files: false });
    box.append(head, body);
    if (isLongText(comment.body, LONG_COMMENT)) box.append(unfoldPill(read, comment, box));

    return box;
  }

  function unfoldPill(read, { id }, box) {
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

  return { conversationSection };
}
