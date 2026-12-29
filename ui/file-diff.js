// A changed file as the Hub's pages show it: the parts of its row, and its lines, drawn a part at
// a time as a file may have very many.

import { pill } from "./cockpit-parts.js";
import { highlightDiffContainer, languageForPath, renderDiffText } from "./diff-parts.js";
import { countText, el, seenCode } from "./dom.js";
import { movedSays, noLinesSays } from "./patch.js";
import { uiIcon } from "./ui-icons.js";
import { hasUnseen, written } from "./unseen.js";

// A change of this many lines at most is shown whole at once; of a longer one, each file opens
// with a click.
export const OPEN_LINES = 80;
// The most lines of a file drawn at first, and the most files listed.
export const FILE_LINES = 400;
export const FILES_SHOWN = 100;
// How many more a click draws, and the most of one line: a file may be 1 MiB of either.
const MORE_LINES = 2000;
const LINE_CHARS = 2000;

const SIGNS = { add: "+", del: "−" };
const STATUS = {
  added: ["plus", "done", "Added"],
  deleted: ["minus", "fail", "Deleted"],
  modified: ["pencil", "info", "Changed"],
};

// The head of the row of `file`, to which its caller adds: what happened to it, and its path.
export function fileHead(file) {
  const [icon, tone, word] = STATUS[file.status] ?? STATUS.modified;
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
  head.append(uiIcon(icon), path);
  if (moved) head.append(el("span", "brief-quiet", file.from ? "Renamed" : "Mode changed"));

  return head;
}

// How many lines come and go.
export function sizeText(added, removed) {
  const size = el("span", "brief-size num");
  size.append(el("span", "is-added", `+${added}`), el("span", "is-removed", `−${removed}`));

  return size;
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

// The flag of a `file` that hides characters, in a list: none for any other.
export function hiddenFlag(file) {
  if (!hidesText(file)) return [];

  const flag = el("span", "brief-flag");
  flag.append(uiIcon("alertTriangle"), el("span", "", "Hidden characters"));
  flag.title = "It adds characters that are not drawn, and may hide what the text says";

  return [flag];
}

// Folds the open `row` at a click on its `head`. Folded from far down in it, what follows would
// pass by: its row stays in sight. Gives what folds it.
export function foldsInSight(row, head) {
  const fold = () => {
    row.open = false;
    row.scrollIntoView({ block: "nearest" });
  };
  head.addEventListener("click", (event) => {
    if (!row.open || event.defaultPrevented) return;

    event.preventDefault();
    fold();
  });

  return fold;
}

// A hunk's header is an entry of `file`, as each of its lines is.
export const entriesOf = (file) =>
  file.hunks.flatMap(({ header, lines }) => [{ header }, ...lines]);

const hunkRow = ({ header }) => seenCode("div", "changes-hunk", header);

// The row of line `entry` in the language `lang`.
export function diffLine(entry, lang) {
  const text =
    entry.text.length > LINE_CHARS ? `${entry.text.slice(0, LINE_CHARS)}… (cut)` : entry.text;
  const row = el("div", `changes-line ${entry.kind}`);
  // On a line that comes or goes, the other side has no number.
  const numberOf = (line) => el("span", "changes-number", line === null ? "" : String(line));
  row.append(
    numberOf(entry.old),
    numberOf(entry.new),
    el("span", "changes-sign", SIGNS[entry.kind] ?? " "),
    renderDiffText(text, null, lang),
  );

  return row;
}

// Draws up to `most` entries of `file` into `box`, from entry `start` on, each line as the nodes
// `rowsOf(entry, lang)` gives. `onDrawn()` runs after, also once more were asked for.
export function drawLines(box, file, { start = 0, most, rowsOf, onDrawn = () => {} }) {
  const entries = entriesOf(file);
  if (entries.length === 0) {
    box.append(el("div", "brief-says", noLinesSays(file)));

    return;
  }

  const part = el("div");
  const lang = languageForPath(file.path);
  const shown = entries.slice(start, start + most);
  for (const entry of shown) {
    part.append(...(entry.header === undefined ? rowsOf(entry, lang) : [hunkRow(entry)]));
  }
  box.append(part);

  const left = entries.length - start - shown.length;
  if (left > 0) {
    const step = Math.min(left, MORE_LINES);
    const of = left > step ? ` of ${left}` : "";
    const more = pill(`Show ${countText(step, "more line")}${of}`, () => {
      const isFocused = document.activeElement === more;
      more.remove();
      drawLines(box, file, { start: start + shown.length, most: MORE_LINES, rowsOf, onDrawn });
      // The keyboard stays where it was: on the next such button, or on the file.
      const next = box.querySelector(".brief-more") ?? box.parentElement.querySelector("summary");
      if (isFocused) next.focus({ preventScroll: true });
    });
    more.classList.add("brief-more");
    box.append(more);
  }

  // Once the section is on the page: what is not there is not coloured.
  requestAnimationFrame(() => void highlightDiffContainer(part));
  onDrawn();
}
