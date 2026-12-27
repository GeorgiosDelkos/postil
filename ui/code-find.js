// Find in file (Cmd-F) and go to line (Cmd-G) over the code.

import { $, appendSeen, appendTokens, el, isComposing } from "./dom.js";
import { lineText } from "./note-place.js";

// Each line of a file read, as find in file compares it: its text, lowercased. Made once per
// read of the file, not on every key typed in the find box.
const searchable = new WeakMap();
function searchableLines(lines) {
  let texts = searchable.get(lines);
  if (!texts) {
    texts = lines.map((tokens) => lineText(tokens).toLowerCase());
    searchable.set(lines, texts);
  }
  return texts;
}

// The bar above the code: what is typed is looked for in the open file's lines (with optional
// case-sensitive and regex toggles), and `:` then a number goes to that line.
//
// `state` is the page's state, of which it reads `file`. `showLine(line)` shows a 1-based line,
// `showSource()` turns a rendered Markdown file to its source, and `redecorateRows()` draws the
// matches on the lines.
export function codeFind({ state, lineCount, redecorateRows, showLine, showSource, codeEl }) {
  const findBar = $("code-find-bar");
  const findInput = $("code-find-input");
  const findCount = $("code-find-count");
  const findCaseBtn = $("code-find-case");
  const findRegexBtn = $("code-find-regex");

  // The 1-based lines that match, and which of them the pane shows.
  let findMatches = [];
  let findIndex = 0;
  let findCaseSensitive = false;
  let findUseRegex = false;
  let findMatcher = null;
  let findQueryKey = "";

  // Whether the box asks for a line by its number, not for a text.
  const asksLine = () => findInput.value.startsWith(":");

  // Finds what the box holds in the open file. `keep`: the file was read again (a refresh),
  // and the engineer is still where they were: the find goes on from the match at or after the
  // line last shown, not from the first.
  function findInFile({ keep = false } = {}) {
    const raw = findInput.value;
    const was = keep ? findMatches[findIndex] : undefined;
    findMatches = [];
    findIndex = 0;
    findMatcher = null;
    findQueryKey = `${findCaseSensitive ? 1 : 0}:${findUseRegex ? 1 : 0}:${raw}`;
    if (!state.file || !raw) findCount.textContent = "";
    else findCount.textContent = asksLine() ? findLine(raw) : findText(raw, was);
    redecorateRows();
  }

  // Finds the line `raw` (":12") asks for, and returns what the count says.
  function findLine(raw) {
    const line = Number(raw.slice(1).trim());
    const max = lineCount();
    if (!Number.isInteger(line) || line < 1 || line > max) return `1–${max}`;

    findMatches = [line];

    return `Line ${line}/${max}`;
  }

  // Finds the lines that hold `raw`, from the match at or after line `was` when given, and
  // returns what the count says.
  function findText(raw, was) {
    const source = findUseRegex ? raw : raw.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    try {
      findMatcher = new RegExp(source, findCaseSensitive ? "g" : "gi");
    } catch {
      return "Invalid regex";
    }

    const { lines } = state.file;
    let holds = (index) => {
      findMatcher.lastIndex = 0;
      return findMatcher.test(lineText(lines[index]));
    };
    if (!findCaseSensitive && !findUseRegex) {
      const needle = raw.toLowerCase();
      const texts = searchableLines(lines);
      holds = (index) => texts[index].includes(needle);
    }

    for (let index = 0; index < lines.length; index += 1) {
      if (holds(index)) findMatches.push(index + 1);
    }

    if (findMatches.length === 0) return "0 matches";

    if (was !== undefined) {
      const at = findMatches.findIndex((line) => line >= was);
      findIndex = at === -1 ? findMatches.length - 1 : at;
    }

    return `${findIndex + 1} / ${findMatches.length}`;
  }

  // Shows the match `delta` after the one shown (0 for that one), wrapping round.
  function stepFind(delta) {
    if (!state.file || findMatches.length === 0) return;

    findIndex = (findIndex + delta + findMatches.length) % findMatches.length;
    if (!asksLine()) {
      findCount.textContent = `${findIndex + 1} / ${findMatches.length}`;
    }

    showLine(findMatches[findIndex]);
  }

  // Opens the bar, with `initial` in its box when given: ":" for Cmd-G, the caret after it.
  function openFind(initial = "") {
    showSource();
    findBar.hidden = false;
    if (initial !== "") findInput.value = initial;
    findInFile();
    findInput.focus();
    if (initial === ":") findInput.setSelectionRange(1, 1);
    else findInput.select();
  }

  // Closes the bar, and returns whether it was open.
  function closeFind() {
    if (findBar.hidden) return false;

    findBar.hidden = true;
    findMatcher = null;
    redecorateRows();
    codeEl.focus();

    return true;
  }

  // Shows the match the find is at; a line asked for by number waits for Enter.
  function showFound() {
    if (!asksLine()) stepFind(0);
  }

  function onToggle(button, flip) {
    button.addEventListener("click", () => {
      button.setAttribute("aria-pressed", String(flip()));
      findInFile({ keep: true });
      showFound();
      findInput.focus();
    });
  }
  onToggle(findCaseBtn, () => (findCaseSensitive = !findCaseSensitive));
  onToggle(findRegexBtn, () => (findUseRegex = !findUseRegex));

  findInput.addEventListener("input", () => {
    findInFile();
    showFound();
  });
  findInput.addEventListener("keydown", (event) => {
    if (isComposing(event)) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      closeFind();
    } else if (event.key === "Enter") {
      event.preventDefault();
      if (!asksLine()) stepFind(event.shiftKey ? -1 : 1);
      else if (findMatches.length > 0) {
        stepFind(0);
        closeFind();
      }
    }
  });
  $("code-find-prev").addEventListener("click", () => stepFind(-1));
  $("code-find-next").addEventListener("click", () => stepFind(1));
  $("code-find-close").addEventListener("click", closeFind);

  // Closes the bar with no lines drawn again and the focus left alone: for a file shown rendered.
  function dropFind() {
    findBar.hidden = true;
    findMatcher = null;
  }

  // Where the find's text stands in `text`, `[start, end]` each: the first 200, as a line may be
  // very long.
  function hitsIn(text) {
    const ranges = [];
    findMatcher.lastIndex = 0;
    for (const { index, 0: hit } of text.matchAll(findMatcher)) {
      if (hit.length > 0) ranges.push([index, index + hit.length]);
      if (ranges.length >= 200) break;
    }

    return ranges;
  }

  // Highlights inline find-in-file substring matches inside `.ln > .c` without dropping syntax
  // color tokens. When nothing is looked for, restores the original token spans if previously
  // marked.
  function applyFindHighlight(row, index) {
    const codeSpan = row.querySelector(".c");
    if (!codeSpan) return;

    const active = !findBar.hidden && findMatcher !== null;
    const isCurrent = active && findMatches[findIndex] === index + 1;
    const key = active ? `${findQueryKey}:${isCurrent ? 1 : 0}` : "";
    if ((codeSpan.dataset.findKey ?? "") === key) return;

    codeSpan.dataset.findKey = key;
    const tokens = state.file?.lines[index];
    if (!tokens) return;

    codeSpan.replaceChildren();
    if (!active) {
      appendTokens(codeSpan, tokens);

      return;
    }

    const text = lineText(tokens);
    const ranges = hitsIn(text);
    if (ranges.length === 0) {
      appendTokens(codeSpan, tokens);

      return;
    }

    // Each token is cut where a match starts or ends inside it.
    let start = 0;
    let r = 0;
    for (const [cls, slice] of tokens) {
      const end = start + slice.length;
      let at = start;
      while (at < end) {
        while (ranges[r]?.[1] <= at) r += 1;
        const [from, to] = ranges[r] ?? [end, end];
        const hit = from <= at;
        const until = Math.min(end, hit ? to : from);
        const part = slice.slice(at - start, until - start);
        if (hit) {
          const mark = el("mark", isCurrent ? "find-hit current" : "find-hit");
          appendSeen(mark, part, until < text.length);
          if (cls) mark.classList.add(cls);
          codeSpan.append(mark);
        } else {
          appendTokens(codeSpan, [[cls, part]], until < text.length);
        }

        at = until;
      }
      start = end;
    }
  }

  return {
    openFind,
    closeFind,
    dropFind,
    findIsOpen: () => !findBar.hidden,
    findInFile,
    applyFindHighlight,
  };
}
