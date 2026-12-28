// What a pull request is, for the one who reviews it: whether it needs a review and where to look
// first, as its evaluation found (src/hub/brief.rs), what others said of it, what it changes, file
// by file, and its own words. Its Triage, Review and Merge stages all show it.

import { changedImages } from "./changed-images.js";
import { hero, pill } from "./cockpit-parts.js";
import { highlightDiffContainer, languageForPath, renderDiffText } from "./diff-parts.js";
import { countText, el, errorText, plainButton, seenCode } from "./dom.js";
import { briefOf, filesLabel, formatAge, isReviewAsked, reviewNeed } from "./hub.js";
import { fetchJson, queryOf } from "./hub-load.js";
import { plainTitle } from "./line-model.js";
import { fillInlineMarkdown, fillMarkdown, isLongText, wordsOf } from "./markdown-view.js";
import { movedSays, noLinesSays, parsePatch } from "./patch.js";
import { prConversations } from "./pr-comments.js";
import { reviewFindings, showsFound } from "./pr-found.js";
import { ownReviews } from "./pr-own-review.js";
import { filesSince, placeAmongAll, sinceReviews } from "./pr-since.js";
import { viewedFiles } from "./pr-viewed.js";
import { segmented } from "./settings-controls.js";
import { uiIcon } from "./ui-icons.js";
import { hasUnseen, written } from "./unseen.js";

// A change of this many lines at most is shown whole at once; of a longer one, each file opens
// with a click.
const OPEN_LINES = 80;
// The most lines of a file drawn at first, and the most files listed.
const FILE_LINES = 400;
// How many more a click draws, and the most of one line: a file may be 1 MiB of either.
const MORE_LINES = 2000;
const LINE_CHARS = 2000;
const FILES_SHOWN = 100;
// The diffs kept, the last read first to stay.
const DIFFS_KEPT = 12;
// How long changes that are here wait to know whether the engineer reviewed them before.
const SINCE_WAIT_MS = 3000;
const MAX_TEXT = 60_000;

const SIGNS = { add: "+", del: "−" };
const STATUS = {
  added: ["plus", "done", "Added"],
  deleted: ["minus", "fail", "Deleted"],
  modified: ["pencil", "info", "Changed"],
};

// What the head of the brief says of pull request `item`: `{ tone, icon, title, why, busy }`.
// `reviewed` is whether a review of it as it is now is done, which ends the question, and
// `isContested` whether one found something, or asks for changes, that is still open.
export function verdictOf(item, reviewed = false, isContested = false) {
  const asked = isReviewAsked(item) ? "Your review is asked for" : "";
  const why = [asked, briefOf(item)?.reason].filter(Boolean).join(" · ");
  if (reviewed) return { tone: "done", icon: "shieldCheck", title: "Reviewed", why: "" };

  const failed = item.aiEvalError ?? "";
  // A draft is still to be marked ready, and an approval GitHub asks for is a review.
  const isAsked =
    isContested || item.isDraft || item.reviewDecision === "REVIEW_REQUIRED" || isReviewAsked(item);

  return {
    review: { tone: "fail", icon: "eye", title: "Needs a review", why },
    trivial: {
      tone: "done",
      icon: "check",
      title: isAsked ? "Trivial" : "Trivial, no review needed",
      why,
    },
    evaluating: {
      tone: "work",
      icon: "compass",
      title: "Evaluating the pull request…",
      why: "Whether it needs a review, and where to look first",
      busy: true,
    },
    unknown: failed
      ? { tone: "rest", icon: "alertCircle", title: "Not evaluated", why: failed }
      : {
          tone: "rest",
          icon: "compass",
          title: "Not evaluated yet",
          why: item.isDraft
            ? "A draft is evaluated once it is marked ready, or when you ask"
            : "Until it is, the review comes before the merge",
        },
  }[reviewNeed(item)];
}

export function prBriefs({ ui, reEvaluate, factsOf, issuesOf, openIssue, redraw }) {
  // By pull request, commit and base: `{ files, cut, head, error }`, empty while it is read;
  // `head` is the commit they are of.
  const diffs = new Map();
  // By pull request or issue: its description as it was last drawn, `{ body, isLong, node }`.
  const words = new Map();
  // What draws the lines of a file's row once it is open.
  const drawing = new WeakMap();
  // By pull request, where the engineer is in its changes, through the pushes to it: the files
  // `open` with how many of their entries are drawn, those `asked` for, and the control that had
  // the focus (`held`) when they began to be read again; and the `side` they picked, "since"
  // or "all", for the review and the commit `name` (`sinceOf`) is of (`picked`).
  const places = new Map();
  // The changes to which lines were added since what others said on them was last shown.
  const linesAdded = new Set();
  const viewed = viewedFiles();
  const reviews = sinceReviews({ redraw });
  const conversations = prConversations({ filesOf: diffOf, showFile, redraw });
  const { conversationSection, talksOnLines, lineTalk, talkOf } = conversations;
  const { foundSection } = reviewFindings({ filesOf: diffOf, showFile, redraw });
  const own = ownReviews({ redraw, headOf, showFile, onPosted: conversations.readNow });
  const { ownReviewSection, numberButton, writtenOn, isCommented, isUnposted } = own;

  const pullOf = (item) => `${item.repoPath}\n${item.number}`;

  const diffKey = (item) => [pullOf(item), item.headOid ?? "", item.baseRef ?? ""].join("\n");

  // The commit whose changes are shown of `item`: GitHub may have a newer one than the Hub.
  function headOf(item) {
    return diffs.get(diffKey(item))?.head ?? item.headOid;
  }

  function placeIn(pull) {
    if (!places.has(pull)) {
      places.set(pull, { open: new Map(), asked: new Set(), held: null, picked: null });
    }

    return places.get(pull);
  }

  function dropOldest(kept) {
    if (kept.size > DIFFS_KEPT) kept.delete(kept.keys().next().value);
  }

  // The changes of `item`, read from GitHub once for each commit it is at.
  function diffOf(item) {
    const key = diffKey(item);
    const known = diffs.get(key);
    if (known) return known;

    const read = {
      pull: pullOf(item),
      files: null,
      // Those drawn: `files`, or what came since the engineer's review; `isLate` once all of them
      // were shown, which then stay whatever is still read, unless the others are picked.
      shown: null,
      isLate: false,
      cut: 0,
      head: null,
      error: null,
      section: null,
      drawnFor: null,
      wanted: null,
      // What others said on its lines, as it is shown: the `talks`, and by the first comment of
      // each the box it has.
      said: { talks: null, boxes: new Map() },
    };
    diffs.set(key, read);
    dropOldest(diffs);

    const query = `repo=${encodeURIComponent(item.repoPath)}&number=${item.number}`;
    fetchJson(`api/hub/pull/diff?${query}`)
      .then(({ diff, cut, head }) =>
        Object.assign(read, { files: parsePatch(diff ?? ""), cut: cut ?? 0, head: head ?? null }),
      )
      .catch((error) => {
        read.error = errorText(error);
      })
      .finally(() => {
        redraw();
        setTimeout(() => {
          if (sinceOf(item) !== "reading") return;

          read.isLate = true;
          redraw();
        }, SINCE_WAIT_MS);
      });

    return read;
  }

  // Where the engineer's last review of `item` leaves its changes: null without one of an earlier
  // commit, else `{ name, from, at, head, read }`, `read` what came since (`sinceReviews`), its
  // commit `from` null when a force push took it away. "reading" until it is known.
  function sinceOf(item) {
    const { talk, error } = talkOf(item);
    if (!talk) return error ? null : "reading";

    const head = headOf(item);
    const { lastRead, isOwn } = talk;
    if (!lastRead || isOwn || !head || lastRead.commit === head) return null;

    const { commit: from, at } = lastRead;
    const known = lastRead.baseChanged ? { baseChanged: true } : { replaced: true };
    const read = from && !lastRead.baseChanged ? reviews.between(item, from, head) : known;

    return read.isReading ? "reading" : { name: `${from}\n${head}`, from, at, head, read };
  }

  // The brief of `item` in the order it is read: `head`, whether it needs a review and what to
  // look at, and `rest`, what Postil's review found, the issues it is for, its own words, what was
  // said of it, its changes and the engineer's own review.
  // `reviewed` and `isContested` as `verdictOf` takes them, `isBusy` while a run of Postil's
  // is at work on it, and `within` the item whose page this is, an issue's for the pull request it
  // is built in.
  // `review` is the pipeline whose findings show, when it is a review not posted yet.
  // One that ended and is kept for what is written in its page (`withEnd`, hub-view.js) keeps
  // what was read of it, and the boxes with words in them.
  function briefParts(
    item,
    { reviewed = false, isContested = false, isBusy = false, within = null, review } = {},
  ) {
    const isListed = !item.synthetic;
    const isOpen = isListed && !item.endedAs && !item.closedOnGitHub;
    const isRead = isOpen || Boolean(item.isKept);
    const ofReview = { ...item, pipeline: review };

    return {
      head: isOpen ? [verdictCard(item, { reviewed, isContested, isBusy })] : [],
      rest: [
        ...(isOpen && showsFound(ofReview) ? [foundSection(ofReview)] : []),
        ...issuesSection(item, within),
        aboutSection(item),
        ...(isRead ? [conversationSection(item), changesSection(item)] : []),
        ...(isRead ? ownReviewOnceKnown(item) : []),
      ],
    };
  }

  // The engineer's own review, once it is known whether they opened the pull request.
  function ownReviewOnceKnown(item) {
    const { talk, error } = talkOf(item);

    return talk || error ? [ownReviewSection(item, { isOwn: talk?.isOwn })] : [];
  }

  function verdictCard(item, { reviewed, isContested, isBusy }) {
    const brief = briefOf(item);
    const { tone, icon, title, why, busy = false } = verdictOf(item, reviewed, isContested);
    const isEvaluating = ui.evaluatingKey !== null || Boolean(item.aiEvaluating);
    const again = plainButton("icon-button brief-again");
    again.append(uiIcon("refresh", isEvaluating ? "spinning" : ""));
    again.dataset.focusKey = "evaluate";
    again.disabled = isEvaluating || isBusy;
    again.title = isEvaluating ? "Evaluating…" : brief ? "Evaluate again" : "Evaluate it now";
    again.setAttribute("aria-label", again.title);
    again.addEventListener("click", () => void reEvaluate(item));

    const reason = why ? fillInlineMarkdown(el("span"), why, { files: false, links: false }) : null;
    const head = hero({ tone, icon, title, sub: reason, end: again, busy });
    head.title = why;
    const card = el("section", `brief tone-${tone}`);
    card.dataset.need = reviewed ? "reviewed" : reviewNeed(item);
    card.append(head);
    if (!brief) return card;

    const body = el("div", "brief-body");
    body.append(
      fillInlineMarkdown(el("p", "brief-summary"), brief.summary, { files: false, links: false }),
    );
    if (brief.lookAt?.length) {
      const list = el("ul", "brief-look");
      list.append(...brief.lookAt.map((place) => lookRow(item, place)));
      body.append(el("div", "hub-subhead", "Look at"), list);
    }

    const by = [`Evaluated by ${brief.agent}`, formatAge(brief.writtenAt)];
    body.append(el("p", "brief-by", by.filter(Boolean).join(" · ")));
    card.append(body);

    return card;
  }

  // One place to look at: its file, which a click opens below, and what to check there.
  function lookRow(item, { path = null, note }) {
    const row = el("li");
    row.append(uiIcon("eye"));
    const text = el("div", "brief-look-text");
    const { files, error } = diffOf(item);
    const isMissing = Boolean(error || (files && !files.some((file) => file.path === path)));
    if (path && isMissing) {
      const name = el("span", "brief-path is-missing", path);
      name.title = "Its changes are not shown here: see them on GitHub";
      text.append(name);
    } else if (path) {
      const open = plainButton("brief-path", path);
      open.dataset.focusKey = `brief-look:${path}`;
      open.title = `Show the changes of ${path}`;
      open.addEventListener("click", () => showFile(item, path));
      text.append(open);
    }

    text.append(fillInlineMarkdown(el("span"), note, { files: false, links: false }));
    row.append(text);

    return row;
  }

  // Opens `path` among the changes of `item`, at the line `place` names (`{ line, before }`, in
  // the file as it was `before` the change or as it is after it) when its changes hold it; asked
  // while the changes are read, once they are here.
  function showFile(item, path, place = null) {
    const read = diffOf(item);
    const { section } = read;
    const files = [...(section?.querySelectorAll(".brief-file") ?? [])];
    const file = files.find((each) => each.dataset.path === path);
    if (read.shown !== read.files && !holds(read.shown, path, place)) {
      // It is among all changes, not among those since the review.
      if (holds(read.files, path, place) || (!file && holds(read.files, path, null))) {
        placeIn(read.pull).picked = { name: sinceOf(item).name, side: "all" };
        read.wanted = { path, place };
        redraw();

        return;
      }
    }

    read.wanted = file ? null : { path, place };
    if (!file) {
      // One of a change of many files has no row until it is asked for.
      const { asked } = placeIn(read.pull);
      const isLeftOut = read.files?.some((each) => each.path === path) && !asked.has(path);
      if (isLeftOut) {
        asked.add(path);
        redraw();
      }

      return;
    }

    for (const each of section.querySelectorAll(".is-pointed")) each.classList.remove("is-pointed");

    file.open = true;
    // Its own event comes only later, and the line is looked for now.
    drawing.get(file)();
    file.querySelector("summary").focus({ preventScroll: true });
    const line = place && lineIn(file, read.shown, place);
    if (!line) {
      file.scrollIntoView({ block: "start" });

      return;
    }

    line.scrollIntoView({ block: "center" });
    line.classList.add("is-pointed");
  }

  // Whether `files` hold `path`, and the line `place` names in it, if any.
  function holds(files, path, place) {
    const file = files?.find((each) => each.path === path);
    if (!file || !place) return Boolean(file);

    const side = place.before ? "old" : "new";

    return file.hunks.some(({ lines }) =>
      lines.some((line) => placeAmongAll(line)?.[side] === place.line),
    );
  }

  // The row of the line `place` names in the open `file`, drawing up to it, or null when the
  // changes do not hold it.
  function lineIn(file, files, { line, before }) {
    if (!holds(files, file.dataset.path, { line, before })) return null;

    const side = before ? "old" : "new";

    const drawn = () => file.querySelector(`.changes-line[data-${side}="${line}"]`);
    let more = file.querySelector(".brief-more");
    while (!drawn() && more) {
      more.click();
      more = file.querySelector(".brief-more");
    }

    return drawn();
  }

  // Changes once another window ticked a file of `item`, or wrote on a line of it.
  const othersKept = (item) => [viewed.othersTicked(pullOf(item)), own.othersWrote(item)];

  // What the pull request changes: how much, and a row a file with its diff under it. The
  // section stays the same node while it shows the same, so an open file stays open.
  function changesSection(item) {
    const read = diffOf(item);
    const lookAt = briefOf(item)?.lookAt ?? [];
    const place = placeIn(read.pull);
    const found = sinceOf(item);
    const isReading = !read.error && (!read.files || (found === "reading" && !read.isLate));
    const since = found === "reading" ? null : found;
    const news = !isReading && since?.read.files ? filesSince(since.read, read) : null;
    const side = place.picked?.name === since?.name ? place.picked?.side : null;
    const isSince = Boolean(news) && (side ? side === "since" : !read.isLate);
    const drawnFor = JSON.stringify([
      isReading,
      read.error,
      lookAt,
      place.asked.size,
      since?.name,
      since?.read.error,
      isSince,
      othersKept(item),
    ]);
    if (read.section && read.drawnFor === drawnFor) {
      const drawn = read.section;
      // Lines whose colours came while another item was open have none yet. By then a push may
      // have put the section of other changes in its place.
      requestAnimationFrame(() => {
        showSaid(item);
        void highlightDiffContainer(drawn);
      });

      return drawn;
    }

    // Pushed to while it is read, what was open stays open, and the page keeps its height until
    // the new changes are here.
    const others = [...diffs.values()].filter((each) => each !== read && each.pull === read.pull);
    const last = read.section ?? others.find((each) => each.section)?.section;
    if (last?.querySelector(".brief-file")) {
      const open = [...last.querySelectorAll(".brief-file[open]")];
      place.open = new Map(open.map((file) => [file.dataset.path, drawnIn(file)]));
    }

    read.shown = isSince ? news.files : read.files;
    if (!isReading && !isSince) read.isLate = true;
    // Of files whose lines came since, some may be left out; those of a merge are all here.
    const { cut } = isSince ? since.read : read;
    const section = el("section", "brief-changes");
    const count = el("span", "brief-quiet");
    // How many files it has, and how many the engineer is done with.
    const showCount = () => {
      const all = read.shown ?? [];
      const done = all.filter((file) => isViewed(read.pull, file)).length;
      const says = done > 0 ? ` · ${done === all.length + cut ? "all" : done} viewed` : "";
      const files = isSince ? all.length + cut : (item.changedFiles ?? 0);
      count.textContent = `${filesLabel(files)}${says}`;
    };
    showCount();
    section.append(changesHead(isSince ? sizeOf(news.files) : item, count));
    if (!isReading && !read.error && since) {
      section.append(sinceRow(item, since, news ? (isSince ? "since" : "all") : null));
    }
    if (read.error) {
      const retry = pill(
        "Try again",
        () => {
          diffs.delete(diffKey(item));
          redraw();
        },
        { icon: "refresh", key: "brief-retry" },
      );
      const line = el("div", "brief-says");
      line.append(el("span", "", `The changes could not be read: ${read.error}`), retry);
      section.append(line);
    } else if (isReading) {
      section.append(el("div", "brief-says", "Reading the changes…"));
      if (last) section.style.minHeight = `${last.offsetHeight}px`;
      const { activeElement } = document;
      if (last?.contains(activeElement)) {
        const keyed = activeElement.closest("[data-focus-key]") ?? activeElement;
        const row = activeElement.closest(".brief-file")?.querySelector("summary");
        place.held = keyed.dataset.focusKey ?? row?.dataset.focusKey ?? null;
      }
    } else {
      const { pull, shown: files } = read;
      // By file, a change that only moved within one is not told from the same change.
      const says = !isSince
        ? null
        : since.read.hasMerge
          ? "No file has other changes than at your review"
          : "Nothing it changes is different since your review";
      // What came since a review is told from the commit reviewed, unless a merge is among it.
      const from = isSince && !since.read.hasMerge ? since.from : null;
      const at = { lookAt, place, onViewed: showCount, says, from };
      section.append(...fileRows(item, { pull, files, cut }, at));
      if (isSince && since.read.hasMerge) section.append(mergeRow(news.takenBack));
      if (place.held) requestAnimationFrame(() => giveBackFocus(section, place));
    }

    // The boxes of its comments are in this one now.
    for (const each of others) each.section = null;

    Object.assign(read, { section, drawnFor, said: { talks: null, boxes: new Map() } });
    // Before the page puts the focus back, which may have been in one.
    showSaid(item);
    if (!isReading && read.files && read.wanted) {
      requestAnimationFrame(() => {
        if (!section.isConnected || !read.wanted) return;

        showFile(item, read.wanted.path, read.wanted.place);
      });
    }

    return section;
  }

  // What says that `item` was reviewed before (`since`, as `sinceOf`), and picks between what came
  // after that and all its changes, `side` being shown, or, without one, why there is none to pick.
  function sinceRow(item, since, side) {
    const { name, from, at, head, read } = since;
    const row = el("div", "brief-says brief-since");
    const says = el("span");
    row.append(says);
    if (!side) {
      const why = read.replaced
        ? "The commits you reviewed were replaced by a rebase or a force push."
        : read.baseChanged
          ? "Its base branch was changed or rewritten since your review."
          : read.error
            ? `GitHub could not be read: ${read.error}.`
            : "Another branch was merged in since your review, and it is too long to compare here.";
      says.textContent = `${why} What changed since cannot be told, so these are all changes.`;
      if (!read.error) return row;

      const retry = () => {
        reviews.readAgain(item, from, head);
        redraw();
      };
      row.append(pill("Try again", retry, { icon: "refresh", key: "brief-since-retry" }));

      return row;
    }

    const age = el("time", "", formatAge(at));
    age.dateTime = at;
    const code = el("code", "", from.slice(0, 7));
    says.append("You reviewed ", code, " ", age);
    if (side === "since") says.append(". An approval covers all changes.");
    const choose = (picked) => {
      placeIn(pullOf(item)).picked = { name, side: picked };
      redraw();
    };
    const sides = [
      ["since", "Since your review"],
      ["all", "All changes"],
    ];
    const label = "Which changes to show";
    row.append(segmented("brief-since", sides, side, choose, { label }));

    return row;
  }

  // How the changes since a review are told once another branch was merged in, with the files
  // `takenBack`, by name.
  function mergeRow(takenBack) {
    const row = el("div", "brief-says");
    const back =
      takenBack.length > 0
        ? ` No longer among its changes: ${takenBack.map(written).join(", ")}.`
        : "";
    row.append(
      "Another branch was merged in since your review, so a file whose changes are others now " +
        `shows all of them.${back}`,
    );

    return row;
  }

  // The lines `files` add and take away, as a pull request's item has them.
  function sizeOf(files) {
    const sum = (key) => files.reduce((all, file) => all + file[key], 0);

    return { additions: sum("added"), deletions: sum("removed") };
  }

  // The file whose tick stands for `file`: of those since a review, the same with all its changes.
  const tickedOf = (file) => (file.whole === undefined ? file : file.whole);

  function isViewed(pull, file) {
    const ticked = tickedOf(file);

    return Boolean(ticked) && viewed.standingOf(pull, ticked) === "viewed";
  }

  // Shows in the changes of `item` what others said on their lines, each conversation under its
  // line where that is drawn, and how many comments each file has. `isMore` once lines were added.
  function showSaid(item, isMore = false) {
    const read = diffs.get(diffKey(item));
    if (!read?.files || !read.section) return;

    const { talks, head } = talksOnLines(item);
    const { said, section } = read;
    for (const age of section.querySelectorAll(":is(.brief-said, .brief-since) time")) {
      age.textContent = formatAge(age.dateTime);
    }
    if (said.talks === talks && !isMore) return;

    // Just after a push, the lines of one are not those of the other.
    const isOfDiff = !head || !read.head || head === read.head;
    holdPlace(section, () => {
      const boxes = new Map();
      for (const row of section.querySelectorAll(".brief-file")) {
        const here = isOfDiff ? talks.filter(([{ path }]) => path === row.dataset.path) : [];
        const flag = row.querySelector(".brief-file-said");
        flag.hidden = here.length === 0;
        flag.lastChild.textContent = countText(here.flat().length, "comment");
        placeTalks(item, row, here, said.boxes, boxes);
      }
      for (const [id, { box }] of said.boxes) if (boxes.get(id)?.box !== box) box.remove();
      read.said = { talks, boxes };
    });
  }

  // The same once the page is drawn, one time for all the lines that were added until then.
  function showSaidSoon(item) {
    const key = diffKey(item);
    if (linesAdded.has(key)) return;

    linesAdded.add(key);
    requestAnimationFrame(() => {
      linesAdded.delete(key);
      showSaid(item, true);
    });
  }

  // Puts `talks`, those on lines of the file `row`, under their lines and into `boxes`: the box one
  // has in `last` while it says the same.
  function placeTalks(item, row, talks, last, boxes) {
    const ends = new Map();
    for (const talk of talks) {
      const [{ id, line, before }] = talk;
      const side = before ? "old" : "new";
      const under = row.querySelector(`.changes-line[data-${side}="${line}"]`);
      if (!under) continue;

      const sign = JSON.stringify(talk);
      const known = last.get(id);
      const box = known?.sign === sign ? known.box : lineTalk(item, talk);
      const after = ends.get(under) ?? under;
      if (after.nextElementSibling !== box) after.after(box);
      ends.set(under, box);
      boxes.set(id, { sign, box });
    }
  }

  // Runs `change` on `section`, and leaves what is read where it is on the screen, a line of it or
  // what follows it, and the focus on the control of that name.
  function holdPlace(section, change) {
    const scroller = section.closest(".hub-stage-wb-body");
    const from = scroller?.getBoundingClientRect().top ?? 0;
    const topOf = (node) => node.getBoundingClientRect().top;
    const isLeft = (node) => node.getBoundingClientRect().bottom <= from;
    let read = [...section.querySelectorAll(".changes-line")].find((line) => topOf(line) >= from);
    if (!read) {
      read = section.nextElementSibling;
      while (read && isLeft(read)) read = read.nextElementSibling;
    }
    const top = read && topOf(read);
    const held = section.contains(document.activeElement)
      ? document.activeElement.dataset.focusKey
      : null;

    change();
    if (read && scroller) scroller.scrollTop += topOf(read) - top;
    if (held && document.activeElement === document.body) focusOn(section, held);
  }

  // How many entries of its diff the row `file` shows.
  const drawnIn = (file) => file.querySelectorAll(".changes-line, .changes-hunk").length;

  // The focus goes back to what had it before the changes were read again, unless the engineer
  // went on elsewhere.
  function giveBackFocus(section, place) {
    const { held } = place;
    place.held = null;
    if (document.activeElement !== document.body) return;

    focusOn(section, held);
  }

  const focusOn = (section, key) =>
    section.querySelector(`[data-focus-key="${CSS.escape(key)}"]`)?.focus({ preventScroll: true });

  function changesHead(item, count) {
    const head = el("header", "brief-section-head");
    const added = item.additions ?? 0;
    const removed = item.deletions ?? 0;
    const size = el("span", "brief-size num");
    size.append(el("span", "is-added", `+${added}`), el("span", "is-removed", `−${removed}`));
    head.append(uiIcon("diff"), el("strong", "", "Changes"), count, size);
    if (added + removed > 0) {
      const bar = el("span", "brief-bar");
      bar.setAttribute("aria-hidden", "true");
      const share = el("span");
      share.style.width = `${(added / (added + removed)) * 100}%`;
      bar.append(share);
      head.append(bar);
    }

    return head;
  }

  // `says` is what stands in place of the files with none.
  function fileRows(item, { pull, files, cut }, { lookAt, place, onViewed, says, from }) {
    const lines = files.reduce((sum, { added, removed }) => sum + added + removed, 0);
    const looked = new Set([...place.asked, ...lookAt.map(({ path }) => path)]);
    const shown = files.filter(({ path }, at) => at < FILES_SHOWN || looked.has(path));
    const rows = shown.map((file) =>
      fileRow(item, file, {
        notes: lookAt.filter(({ path }) => path === file.path).map(({ note }) => note),
        isOpen: place.open.has(file.path) || (lines <= OPEN_LINES && !isViewed(pull, file)),
        drawn: place.open.get(file.path) ?? 0,
        onViewed,
        from,
      }),
    );
    const more = cut + files.length - shown.length;
    if (more > 0) {
      rows.push(el("div", "brief-says", `${countText(more, "more file")} on GitHub`));
    }

    if (rows.length === 0) rows.push(el("div", "brief-says", says ?? "It changes no file"));

    return rows;
  }

  // File `file` of the diff of `item`, `notes` what to look at in it; its lines are drawn when it
  // opens, `drawn` of them at least. `onViewed()` runs once it was ticked Viewed, or no longer is.
  // `from` is the commit it changed since, or null for where the pull request left its base.
  function fileRow(item, file, { notes, isOpen, drawn, onViewed, from }) {
    const [icon, tone, word] = STATUS[file.status] ?? STATUS.modified;
    const row = el("details", "brief-file");
    row.dataset.path = file.path;
    const head = el("summary", `tone-${tone}`);
    head.dataset.focusKey = `brief-file:${file.path}`;
    const moved = movedSays(file);
    head.title = [`${word}: ${written(file.path)}`, moved].filter(Boolean).join("\n");
    const cut = file.path.lastIndexOf("/") + 1;
    const path = el("span", "brief-file-path");
    path.append(
      el("span", "brief-quiet", written(file.path.slice(0, cut))),
      el("span", "", written(file.path.slice(cut))),
    );
    const size = el("span", "brief-size num");
    size.append(
      el("span", "is-added", `+${file.added}`),
      el("span", "is-removed", `−${file.removed}`),
    );
    head.append(uiIcon(icon), path);
    if (moved) head.append(el("span", "brief-quiet", file.from ? "Renamed" : "Mode changed"));
    if (notes.length > 0) {
      const flag = el("span", "brief-flag");
      flag.append(uiIcon("eye"), el("span", "", "Look here"));
      head.append(flag);
    }

    const said = el("span", "brief-file-said");
    said.append(uiIcon("ask"), el("span"));
    said.hidden = true;
    head.append(said);

    if (hidesText(file)) {
      const flag = el("span", "brief-flag");
      flag.append(uiIcon("alertTriangle"), el("span", "", "Hidden characters"));
      flag.title = "It adds characters that are not drawn, and may hide what the text says";
      head.append(flag);
    }

    // Folded from far down in it, what follows would pass by: its row stays in sight.
    const fold = () => {
      row.open = false;
      row.scrollIntoView({ block: "nearest" });
    };
    head.addEventListener("click", (event) => {
      if (!row.open || event.defaultPrevented) return;

      event.preventDefault();
      fold();
    });
    const ticked = tickedOf(file);
    const onTick = (isDone) => {
      if (isDone) fold();
      else row.open = true;

      onViewed();
    };
    // Taken back since the review, the pull request no longer has it to tick.
    const [news, button] = ticked
      ? viewedTick(pullOf(item), ticked, onTick)
      : [el("span", "brief-quiet", "No longer among its changes"), ""];
    head.append(news, size, button, uiIcon("chevronDown", "brief-chevron"));
    row.append(head);

    let isDrawn = false;
    const draw = () => {
      if (isDrawn || !row.open) return;

      isDrawn = true;
      for (const note of notes) {
        const says = el("div", "brief-note");
        const text = fillInlineMarkdown(el("span"), note, { files: false, links: false });
        says.append(uiIcon("eye"), text);
        row.append(says);
      }

      if (moved) row.append(el("div", "brief-says", moved));

      const images = changedImages(file, ({ path: at, isBefore }) =>
        imageRoute(item, at, isBefore, from),
      );
      if (images) row.append(images);
      // The picture says it all.
      if (images && file.binary) return;

      const box = el("div", "brief-diff");
      row.append(box);
      // As far as the last comment written on it, whose box may be typed in.
      const last = entriesOf(file).findLastIndex(
        (entry) =>
          entry.header === undefined &&
          placeAmongAll(entry) &&
          isCommented(item, file.path, placeAmongAll(entry)),
      );
      drawLines(item, box, file, 0, Math.max(FILE_LINES, last + 1, drawn));
    };
    drawing.set(row, draw);
    row.addEventListener("toggle", draw);
    row.open = isOpen;
    draw();

    return row;
  }

  // Where the image `path` of `item` is read, as it is at the commit shown, or as it was before:
  // at commit `from`, or without one where the pull request left its base.
  function imageRoute(item, path, isBefore, from) {
    const at = (isBefore && from) || headOf(item) || "";
    // Of another base it is another picture: `base` tells the two routes apart.
    const ofBase = isBefore && !from ? { before: true, base: item.baseRef ?? "" } : {};
    const query = queryOf({ repo: item.repoPath, number: item.number, path, at, ...ofBase });

    return `api/hub/pull/image?${query}`;
  }

  // Whether what `file` adds, or its name, holds a character that is not drawn, but for the mark
  // of its encoding that a file may start with.
  const hidesText = ({ path, hunks }) =>
    hasUnseen(path) ||
    hunks.some(({ lines }) =>
      lines.some((line) => {
        const text = line.new === 1 ? line.text.replace(/^\ufeff/u, "") : line.text;

        return line.kind === "add" && hasUnseen(text);
      }),
    );

  // The button that ticks `file` of `pull` Viewed, or takes that back, and before it, when the
  // file has other changes than those viewed, a word of that. `onTick(isViewed)` runs after.
  function viewedTick(pull, file, onTick) {
    const news = el("span", "brief-flag");
    news.append(uiIcon("refresh"), el("span", "", "Changed since you viewed it"));
    const button = plainButton("brief-viewed");
    button.append(uiIcon("check"), el("span", "", "Viewed"));
    button.dataset.focusKey = `brief-viewed:${file.path}`;
    const show = () => {
      const standing = viewed.standingOf(pull, file);
      news.hidden = standing !== "changed";
      button.setAttribute("aria-pressed", String(standing === "viewed"));
    };
    button.addEventListener("click", (event) => {
      // The row it is in would open or fold.
      event.preventDefault();
      // As it is shown: another window may have ticked it since.
      const isViewed = button.getAttribute("aria-pressed") !== "true";
      viewed.mark(pull, file, isViewed);
      show();
      onTick(isViewed);
    });
    show();

    return [news, button];
  }

  // A hunk's header is an entry of `file`, as each of its lines is.
  const entriesOf = (file) => file.hunks.flatMap(({ header, lines }) => [{ header }, ...lines]);

  // Draws up to `most` entries of `file` of `item`'s diff into `box`, from entry `start` on.
  function drawLines(item, box, file, start, most) {
    const entries = entriesOf(file);
    if (entries.length === 0) {
      box.append(el("div", "brief-says", noLinesSays(file)));

      return;
    }

    const part = el("div");
    const lang = languageForPath(file.path);
    const shown = entries.slice(start, start + most);
    for (const entry of shown) {
      part.append(entry.header === undefined ? lineRow(item, file, entry, lang) : hunkRow(entry));
      const place = entry.header === undefined ? placeAmongAll(entry) : null;
      const written = place && writtenOn(item, file.path, place);
      if (written) part.append(written);
    }
    box.append(part);

    const left = entries.length - start - shown.length;
    if (left > 0) {
      const step = Math.min(left, MORE_LINES);
      const of = left > step ? ` of ${left}` : "";
      const more = pill(`Show ${countText(step, "more line")}${of}`, () => {
        const isFocused = document.activeElement === more;
        more.remove();
        drawLines(item, box, file, start + shown.length, MORE_LINES);
        // The keyboard stays where it was: on the next such button, or on the file.
        const next = box.querySelector(".brief-more") ?? box.parentElement.querySelector("summary");
        if (isFocused) next.focus({ preventScroll: true });
      });
      more.classList.add("brief-more");
      box.append(more);
    }

    // Once the section is on the page: what is not there is not coloured.
    requestAnimationFrame(() => void highlightDiffContainer(part));
    showSaidSoon(item);
  }

  const hunkRow = ({ header }) => seenCode("div", "changes-hunk", header);

  // A line of `file`: its number, on the side it is on, takes a comment where all changes of the
  // pull request hold the line.
  function lineRow(item, file, entry, lang) {
    const text =
      entry.text.length > LINE_CHARS ? `${entry.text.slice(0, LINE_CHARS)}… (cut)` : entry.text;
    const row = el("div", `changes-line ${entry.kind}`);
    const place = placeAmongAll(entry);
    if (place && place.old !== null) row.dataset.old = place.old;
    if (place && place.new !== null) row.dataset.new = place.new;
    const own = entry.kind === "del" ? entry.old : entry.new;
    const number = place
      ? numberButton(item, file.path, place, row)
      : el("span", "changes-number", String(own));
    const other = entry.kind === "del" ? entry.new : entry.old;
    const plain = el("span", "changes-number", other === null ? "" : String(other));
    row.append(
      ...(entry.kind === "del" ? [number, plain] : [plain, number]),
      el("span", "changes-sign", SIGNS[entry.kind] ?? " "),
      renderDiffText(text, null, lang),
    );

    return row;
  }

  // What the pull request is for: the open issues it closes or names, each with its own words at
  // a click. None without one.
  function issuesSection(item, within) {
    const linked = issuesOf(item);
    if (linked.length === 0) return [];

    const isSame = (issue) => within?.kind === "issue" && within.number === issue.number;
    const section = el("section", "brief-issues");
    section.append(...linked.map((each) => issueRow(each, isSame(each.issue))));

    return [section];
  }

  function issueRow({ issue, closes }, isHere) {
    const key = `${issue.repoPath}\n${issue.number}`;
    const row = el("details", "brief-issue");
    const head = el("summary");
    head.dataset.focusKey = `brief-issue:${issue.number}`;
    const title = el("span", "brief-issue-title", plainTitle(issue.title));
    title.title = plainTitle(issue.title);
    head.append(
      uiIcon("issue"),
      el("span", "brief-quiet", `${closes ? "Closes" : "Linked to"} #${issue.number}`),
      title,
      uiIcon("chevronDown", "brief-chevron"),
    );
    row.append(head);

    const draw = () => {
      if (row.open) ui.briefUnfolded.add(key);
      else ui.briefUnfolded.delete(key);
      if (!row.open || row.children.length > 1) return;

      row.append(drawnWords(key, issue.body ?? "").node);
      if (isHere) return;

      const open = pill(`Open issue #${issue.number}`, () => openIssue(issue), {
        icon: "issue",
        key: `brief-issue-open:${issue.number}`,
      });
      row.append(open);
    };
    row.open = ui.briefUnfolded.has(key);
    draw();
    row.addEventListener("toggle", draw);

    return row;
  }

  // Who opened it, from where to where, and what it says of itself, a long text folded.
  function aboutSection(item) {
    const section = el("section", "brief-about");
    const head = el("header", "brief-section-head");
    head.append(uiIcon(item.isDraft ? "prDraft" : "pr"), el("strong", "", "Description"));
    const key = `${item.repoPath}\n${item.number}`;
    const { node, isLong } = drawnWords(key, item.body ?? "");
    section.append(head, factsOf(item), node);
    if (!isLong) return section;

    const unfold = pill("Show all", () => {
      if (!ui.briefUnfolded.delete(key)) ui.briefUnfolded.add(key);
      show();
    });
    unfold.dataset.focusKey = "brief-unfold";
    const show = () => {
      const isWhole = ui.briefUnfolded.has(key);
      section.classList.toggle("is-folded", !isWhole);
      unfold.lastChild.textContent = isWhole ? "Show less" : "Show all";
      unfold.setAttribute("aria-expanded", String(isWhole));
    };
    show();
    section.append(unfold);

    return section;
  }

  // The description `body` of pull request or issue `key`, drawn: the same node while it says the
  // same, so what the reviewer unfolded in it stays so.
  function drawnWords(key, body) {
    const known = words.get(key);
    if (known?.body === body) return known;

    const text = wordsOf(body);
    const node = el("div", "hub-insp-desc hub-prose");
    if (text) fillMarkdown(node, text.slice(0, MAX_TEXT), { files: false });
    else node.append(el("p", "hub-doc-empty", "Nothing written."));

    const drawn = { body, isLong: isLongText(text), node };
    words.delete(key);
    words.set(key, drawn);
    dropOldest(words);

    return drawn;
  }

  return { briefParts, isUnposted };
}
