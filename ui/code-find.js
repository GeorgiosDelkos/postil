// Find in file (Cmd-F) and go to line (Cmd-G) over the code.

import { $, appendTokens, el, isComposing } from "./dom.js";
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
export function codeFind({
  state,
  lineCount,
  redecorateRows,
  showLine,
  showSource,
  isRendered,
  codeEl,
}) {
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

  function buildFindRegex(raw) {
    if (!raw || raw.startsWith(":")) return null;
    const source = findUseRegex ? raw : raw.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    return new RegExp(source, findCaseSensitive ? "g" : "gi");
  }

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
    if (!state.file || !raw) {
      findCount.textContent = "";
      redecorateRows();

      return;
    }

    if (raw.startsWith(":")) {
      const line = Number(raw.slice(1).trim());
      const max = lineCount();
      if (Number.isInteger(line) && line >= 1 && line <= max) {
        findMatches = [line];
        findCount.textContent = `Line ${line}/${max}`;
      } else {
        findCount.textContent = `1–${max}`;
      }

      redecorateRows();

      return;
    }

    try {
      findMatcher = buildFindRegex(raw);
    } catch {
      findCount.textContent = "Invalid regex";
      redecorateRows();

      return;
    }

    if (!findCaseSensitive && !findUseRegex) {
      const needle = raw.toLowerCase();
      const lines = searchableLines(state.file.lines);
      for (let index = 0; index < lines.length; index += 1) {
        if (lines[index].includes(needle)) findMatches.push(index + 1);
      }
    } else {
      for (let index = 0; index < state.file.lines.length; index += 1) {
        findMatcher.lastIndex = 0;
        if (findMatcher.test(lineText(state.file.lines[index]))) findMatches.push(index + 1);
      }
    }

    if (was !== undefined && findMatches.length > 0) {
      const at = findMatches.findIndex((line) => line >= was);
      findIndex = at === -1 ? findMatches.length - 1 : at;
    }

    findCount.textContent = findMatches.length
      ? `${findIndex + 1} / ${findMatches.length}`
      : "0 matches";
    redecorateRows();
  }

  // Shows the match `delta` after the one shown (0 for that one), wrapping round.
  function stepFind(delta) {
    if (!state.file || findMatches.length === 0) return;

    findIndex = (findIndex + delta + findMatches.length) % findMatches.length;
    if (!findInput.value.startsWith(":")) {
      findCount.textContent = `${findIndex + 1} / ${findMatches.length}`;
    }

    showLine(findMatches[findIndex]);
  }

  // Opens the bar, with `initial` in its box when given: ":" for Cmd-G, the caret after it.
  function openFind(initial = "") {
    if (isRendered()) showSource();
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

  findCaseBtn?.addEventListener("click", () => {
    findCaseSensitive = !findCaseSensitive;
    findCaseBtn.setAttribute("aria-pressed", String(findCaseSensitive));
    findInFile({ keep: true });
    if (findMatches.length > 0 && !findInput.value.startsWith(":")) stepFind(0);
    findInput.focus();
  });
  findRegexBtn?.addEventListener("click", () => {
    findUseRegex = !findUseRegex;
    findRegexBtn.setAttribute("aria-pressed", String(findUseRegex));
    findInFile({ keep: true });
    if (findMatches.length > 0 && !findInput.value.startsWith(":")) stepFind(0);
    findInput.focus();
  });

  findInput.addEventListener("input", () => {
    findInFile();
    if (findMatches.length > 0 && !findInput.value.startsWith(":")) stepFind(0);
  });
  findInput.addEventListener("keydown", (event) => {
    if (isComposing(event)) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      closeFind();
    } else if (event.key === "Enter") {
      event.preventDefault();
      if (!findInput.value.startsWith(":")) stepFind(event.shiftKey ? -1 : 1);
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

  // Highlights inline find-in-file substring matches inside `.ln > .c` without dropping syntax
  // color tokens. When `findRegex` is null, restores the original token spans if previously marked.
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
    findMatcher.lastIndex = 0;
    const ranges = [];
    let m;
    while ((m = findMatcher.exec(text)) !== null) {
      if (m[0].length === 0) {
        findMatcher.lastIndex += 1;
        if (findMatcher.lastIndex > text.length) break;
        continue;
      }
      ranges.push([m.index, m.index + m[0].length]);
      if (ranges.length >= 200) break;
    }

    if (ranges.length === 0) {
      appendTokens(codeSpan, tokens);

      return;
    }

    let pos = 0;
    let r = 0;
    for (const [cls, slice] of tokens) {
      let local = 0;
      while (local < slice.length) {
        const abs = pos + local;
        while (r < ranges.length && ranges[r][1] <= abs) r += 1;
        const hit = r < ranges.length && ranges[r][0] <= abs && abs < ranges[r][1];
        const endAbs = hit
          ? Math.min(pos + slice.length, ranges[r][1])
          : r < ranges.length
            ? Math.min(pos + slice.length, ranges[r][0])
            : pos + slice.length;
        const part = slice.slice(local, endAbs - pos);
        if (hit) {
          const mark = el("mark", isCurrent ? "find-hit current" : "find-hit", part);
          if (cls) mark.classList.add(cls);
          codeSpan.append(mark);
        } else if (cls) {
          codeSpan.append(el("span", cls, part));
        } else {
          codeSpan.append(part);
        }

        local = endAbs - pos;
      }
      pos += slice.length;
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
