// The diff of a pull request under review: a click on a line's number writes a comment there, and
// the agents' findings and the comments written stand under their lines.

import { highlightDiffContainer, languageForPath, renderDiffText } from "./diff-parts.js";
import { countText, el, plainButton, seenCode } from "./dom.js";
import { movedSays, noLinesSays } from "./patch.js";
import { reviewEditor } from "./pr-review-editor.js";
import { movedSinceReview, shownCommit } from "./reviews-overview.js";
import { showToast } from "./toast.js";

// How many lines are drawn at first: of all files together, and of one.
const FIRST_LINES = 800;
const FIRST_LINES_OF_FILE = 300;
// The files with a card on a line not drawn at first are drawn whole, up to this many lines of
// them together: with more, each draw of the review would be slow.
const LINES_FOR_CARDS = 2000;

const SIGNS = { add: "+", del: "-" };
const CARDS = ".work-diff-cards";
// The box of the comment being written: the cards in the diff have boxes of their own.
const COMPOSER = ".reviews-pr-diff-composer textarea";
const NOT_COLORED = '.changes-text[data-lang]:not([data-highlighted="1"])';

export function sideLabel(side) {
  return side === "LEFT" ? "Old line" : "New line";
}

// The section of the diff of review `pr`: the one drawn before while what it shows is the same,
// so it keeps its place and its colors. `drafts` is what the page holds of the reviews
// (pr-review-drafts.js, `reviewDrafts`), and `onRedraw` draws the review again once more of a file
// is shown, for the cards on its lines.
export function diffSection(pr, drafts, onRedraw) {
  const view = drafts.viewOf(pr);
  const { composer } = drafts.pullOf(pr.number);
  const writing = composer?.pipeline === pr.id ? composerKey(composer) : null;
  const { drawn } = view;
  const isSame =
    drawn &&
    drawn.loading === view.loading &&
    drawn.error === view.error &&
    drawn.detail === view.detail &&
    writing === (drawn.section.querySelector(COMPOSER)?.dataset.focusKey ?? null);
  if (isSame) {
    if (!drawn.colored && drawn.coloring === 0) color(drawn, drawn.section, view);

    return drawn.section;
  }

  const { loading, error, detail } = view;
  const section = el("section", "runs-detail-section work-diff-section");
  section.dataset.read = "diff";
  // `colored` is whether every line is, and `coloring` how many requests for it are under way.
  // `showRest` has what draws the rest of a file, by the path of each not drawn whole.
  const showRest = new Map();
  view.drawn = {
    section,
    loading,
    error,
    detail,
    colored: false,
    coloring: 0,
    showRest,
    forCards: 0,
  };
  const head = el("div", "hub-roster-head");
  head.append(el("div", "hub-subhead", `PR #${pr.number} Diff`));
  if (detail?.baseRef && detail.headRef) {
    head.append(el("span", "meta", `${detail.headRef} → ${detail.baseRef}`));
  }

  section.append(head);
  const hint = (text) => el("p", "hub-insp-hint", text);
  if (loading) {
    section.append(hint("Loading PR diff from GitHub…"));
  } else if (error) {
    section.append(el("div", "hub-banner tone-error", `Could not load PR diff: ${error}`));
  } else {
    const moved = movedSinceReview(detail);
    if (moved) section.append(el("div", "hub-banner tone-warn", moved));
    const files = detail ? drafts.filesOf(detail) : [];
    if (files.length === 0) {
      section.append(hint("No changed files in this PR diff."));
    } else {
      section.append(
        hint("Click any diff line number to attach a manual inline comment to this GitHub review."),
      );
      drawFiles(section, files, { pr, drafts, onRedraw });
    }
  }

  color(view.drawn, section, view);

  return section;
}

const composerKey = ({ pipeline, path, line, side }) =>
  `diff-comment:${pipeline}:${path}:${line}:${side}`;

// Colors the lines of `part` of the section `drawn`, unless the view draws another by then.
function color(drawn, part, view) {
  const check = () => {
    drawn.colored = !drawn.section.querySelector(NOT_COLORED);
  };
  if (!part.querySelector(NOT_COLORED)) {
    check();

    return;
  }

  drawn.coloring += 1;
  void highlightDiffContainer(part, {
    isStale: () => !part.isConnected || view.drawn !== drawn,
    onDone: check,
  }).finally(() => {
    drawn.coloring -= 1;
  });
}

function drawFiles(section, files, { pr, drafts, onRedraw }) {
  const view = drafts.viewOf(pr);
  const { drawn } = view;
  const pull = drafts.pullOf(pr.number);
  // The box of the comment being written, when it is in this section.
  let box = null;

  function closeComposer() {
    box?.remove();
    box = null;
    pull.composer = null;
  }

  function drawComposer(row) {
    const { path, line, side, text } = pull.composer;
    box = reviewEditor({
      className: "reviews-pr-diff-composer",
      rows: 2,
      focusKey: composerKey(pull.composer),
      text,
      writing: pull.composer,
      placeholder: `Comment on ${path}:${line} (${sideLabel(side)})…`,
      saveLabel: "Add Comment",
      onInput(written) {
        if (pull.composer) pull.composer.text = written;
      },
      onSave(written) {
        const commit = shownCommit(view.detail) || undefined;
        closeComposer();
        drafts.saveComments(pr.number, [
          ...pull.comments,
          { path, line, side, body: written.trim(), commit },
        ]);
      },
      onCancel: closeComposer,
      onEscape() {
        if (!holdsComment(pull)) closeComposer();
      },
    });
    const cards = row.nextElementSibling;
    (cards?.matches(CARDS) ? cards : row).after(box);
  }

  section.addEventListener("click", ({ target }) => {
    const button = target.closest("button[data-comment-path]");
    if (!button) return;

    if (!pull.loaded) {
      showToast(
        pull.error
          ? "Retry loading saved PR comments before adding a new one."
          : "Waiting for saved PR comments to finish loading…",
      );

      return;
    }

    if (holdsComment(pull)) return;

    const { commentPath: path, commentLine, commentSide: side } = button.dataset;
    closeComposer();
    pull.composer = { pipeline: pr.id, path, line: Number(commentLine), side, text: "" };
    drawComposer(button.closest(".changes-line"));
  });

  // Draws up to `most` lines of `file` into `fileBox`, from entry `start` of its hunks on (a
  // hunk's header is an entry, as each line is); how many it drew.
  function drawLines(fileBox, file, start, most) {
    const entries = file.hunks.flatMap(({ header, lines }) => [{ header }, ...lines]);
    let block = null;
    let drawnLines = 0;
    let next = start;
    for (; next < entries.length && drawnLines < most; next += 1) {
      const entry = entries[next];
      const isHeader = entry.header !== undefined;
      if (isHeader || !block) {
        block = el("div", "changes-hunk-block");
        fileBox.append(block);
      }

      if (isHeader) {
        const head = el("div", "changes-hunk");
        head.append(seenCode("span", "changes-hunk-header", entry.header));
        block.append(head);
        continue;
      }

      const row = lineRow(file.path, entry);
      block.append(row);
      drawnLines += 1;
      if (isWrittenAt(file.path, entry)) drawComposer(row);
    }

    const hidden = entries.slice(next).filter((entry) => entry.header === undefined).length;
    if (hidden > 0) {
      fileBox.append(
        moreButton(fileBox, file, next, `Show remaining ${countText(hidden, "line")}`),
      );
    }

    return drawnLines;
  }

  function isWrittenAt(path, line) {
    const { composer } = pull;
    const at = placeOf(line);

    return (
      composer?.pipeline === pr.id &&
      composer.path === path &&
      composer.line === at.line &&
      composer.side === at.side
    );
  }

  // Draws the rest of `file`, from entry `start` on.
  function moreButton(fileBox, file, start, label) {
    const button = plainButton("button changes-more", label);
    const showRest = () => {
      drawn.showRest.delete(file.path);
      view.expandedFiles.add(file.path);
      button.remove();
      drawLines(fileBox, file, start, Number.POSITIVE_INFINITY);
      drawn.colored = false;
      color(drawn, fileBox, view);
    };
    drawn.showRest.set(file.path, showRest);
    button.addEventListener("click", () => {
      showRest();
      onRedraw();
    });

    return button;
  }

  let left = FIRST_LINES;
  for (const file of files) {
    const fileBox = el("div", "changes-file");
    fileBox.dataset.read = `diff:${file.path}`;
    const head = el("header", "changes-file-head");
    head.append(
      seenCode("span", "changes-path", file.path),
      el("span", "changes-stats", `+${file.added} -${file.removed}`),
    );
    fileBox.append(head);
    const says = [movedSays(file), file.hunks.length === 0 && noLinesSays(file)].filter(Boolean);
    if (says.length > 0) fileBox.append(el("div", "changes-file-says", says.join(" · ")));
    const isWritten = pull.composer?.pipeline === pr.id && pull.composer.path === file.path;
    if (view.expandedFiles.has(file.path) || isWritten) {
      drawLines(fileBox, file, 0, Number.POSITIVE_INFINITY);
    } else if (left > 0) {
      left -= drawLines(fileBox, file, 0, Math.min(FIRST_LINES_OF_FILE, left));
    } else if (file.hunks.length > 0) {
      const lines = file.hunks.reduce((sum, hunk) => sum + hunk.lines.length, 0);
      fileBox.append(moreButton(fileBox, file, 0, `Show diff (${countText(lines, "line")})`));
    }

    section.append(fileBox);
  }
}

// Puts each of `cards`, `{ path, line, side, commit, node }`, under its line in the diff of review
// `pr` as `diffSection` drew it, in place of those put there before; the set of the ones whose line
// is in the diff. The others are to be shown elsewhere, one written on another `commit` than the
// diff's among them: its line may hold other code now.
export function placeCards(pr, drafts, cards) {
  const { drawn, detail } = drafts.viewOf(pr);
  const placed = new Set();
  if (!drawn) return placed;

  for (const old of drawn.section.querySelectorAll(CARDS)) old.remove();
  if (!detail) return placed;

  const files = new Map(drafts.filesOf(detail).map((file) => [file.path, file]));
  const keyOf = (path, line, side) => JSON.stringify([path, Number(line), side]);
  const drawnRows = () =>
    new Map(
      [...drawn.section.querySelectorAll("button[data-comment-path]")].map((button) => {
        const { commentPath, commentLine, commentSide } = button.dataset;

        return [keyOf(commentPath, commentLine, commentSide), button.closest(".changes-line")];
      }),
    );
  const shown = shownCommit(detail);
  const here = cards.filter(({ commit }) => !commit || !shown || commit === shown);
  let rows = drawnRows();
  const isAway = ({ path, line, side }) =>
    !rows.has(keyOf(path, line, side)) && holdsLine(files.get(path), { line, side });
  const away = new Set(here.filter(isAway).map(({ path }) => path));
  for (const path of away) {
    const lines = linesOf(files.get(path)).length;
    if (drawn.forCards + lines > LINES_FOR_CARDS) continue;

    drawn.forCards += lines;
    drawn.showRest.get(path)?.();
  }

  if (away.size > 0) rows = drawnRows();

  const boxes = new Map();
  for (const card of here) {
    const row = rows.get(keyOf(card.path, card.line, card.side));
    if (!row) continue;

    if (!boxes.has(row)) {
      boxes.set(row, el("div", "changes-notes work-diff-cards"));
      row.after(boxes.get(row));
    }

    boxes.get(row).append(card.node);
    placed.add(card);
  }

  return placed;
}

const linesOf = (file) => file?.hunks.flatMap((hunk) => hunk.lines) ?? [];

// Whether `file` of the diff has the line `at`.
function holdsLine(file, at) {
  return linesOf(file).some((each) => {
    const { line, side } = placeOf(each);

    return line === at.line && side === at.side;
  });
}

// Whether a comment is being written on the diff of `pull`, which is said: it is to be added or
// cancelled first.
export function holdsComment(pull) {
  if (!pull.composer?.text.trim()) return false;

  showToast("Add or cancel the comment you are writing first.", "you");

  return true;
}

// Where GitHub puts a comment on `line`: a removed line is of the old side.
function placeOf(line) {
  return line.kind === "del" ? { line: line.old, side: "LEFT" } : { line: line.new, side: "RIGHT" };
}

function lineRow(path, line) {
  const { side } = placeOf(line);
  const row = el("div", `changes-line ${line.kind}`);
  row.append(
    numberCell(path, line.old, side === "LEFT" ? side : null),
    numberCell(path, line.new, side === "RIGHT" ? side : null),
    el("span", "changes-sign", SIGNS[line.kind] ?? " "),
    renderDiffText(line.text, null, languageForPath(path)),
  );

  return row;
}

// A line's number, a button when a comment can go there: on side `side`.
function numberCell(path, number, side) {
  if (!side) return el("span", "changes-number", number === null ? "" : String(number));

  const button = plainButton("changes-number new", String(number));
  button.title = `Add PR comment on ${path}:${number} (${side})`;
  Object.assign(button.dataset, {
    commentPath: path,
    commentLine: String(number),
    commentSide: side,
  });

  return button;
}

// Scrolls to line `line` of `path` in `section`, or to the file when the line is not in it (or
// null); whether the file is there at all.
export function showInDiff(section, path, line) {
  const box = [...section.querySelectorAll(".changes-file")].find(
    (file) => file.querySelector(".changes-path").textContent === path,
  );
  if (!box) return false;

  const find = () => {
    const number = `button.changes-number[data-comment-line="${line}"]`;

    return box.querySelector(`${number}[data-comment-side="RIGHT"]`) ?? box.querySelector(number);
  };
  let button = line ? find() : null;
  if (line && !button) {
    // Draws the review again too, with the cards on what it shows: the section stays the same.
    box.querySelector("button.changes-more")?.click();
    button = find();
  }

  if (button) {
    button.scrollIntoView({ behavior: "smooth", block: "center" });
    button.focus();
  } else {
    box.scrollIntoView({ behavior: "smooth", block: "start" });
  }

  return true;
}
