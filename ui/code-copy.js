// Copying from the code: the text selected in it, or the lines chosen in the gutter.

import { copyText as copyToClipboard } from "./dom.js";
import { lineText } from "./note-place.js";

// `selectedRange()` is the lines selected, 0-based and inclusive, or null.
export function codeCopy({ state, codeEl, rowsEl, selectedRange }) {
  // The lines the browser's text selection covers in the code, or null when nothing is
  // selected there. As in VS Code, the line a selection starts on counts even when it starts
  // at that line's end, and the line it ends on does not count when it ends at its start.
  function textSelectionLines() {
    const selection = window.getSelection();
    if (!selection || selection.isCollapsed || selection.rangeCount === 0) return null;

    const range = selection.getRangeAt(0);
    const lineOf = (node) => {
      const element = node.nodeType === Node.TEXT_NODE ? node.parentElement : node;
      const row = element?.closest(".ln");
      return row && rowsEl.contains(row) ? row : null;
    };
    const first = lineOf(range.startContainer);
    const last = lineOf(range.endContainer);
    if (!first || !last) return null;

    const start = Number(first.dataset.line);
    let end = Number(last.dataset.line);
    // A selection that runs to the very start of a line (a triple click, or a drag down to
    // the left edge) takes none of that line's text, so the line is not part of it.
    if (end > start) {
      const before = document.createRange();
      before.setStart(last.querySelector(".c") ?? last, 0);
      before.setEnd(range.endContainer, range.endOffset);
      if (before.toString() === "") end -= 1;
    }

    return { start, end };
  }

  // The text of lines `start` to `end` (0-based, inclusive) as the page shows them.
  function linesText({ start, end }) {
    return state.file.lines
      .slice(start, end + 1)
      .map((tokens) => lineText(tokens))
      .join("\n");
  }

  // The code the text selection covers, without the line numbers, map chips and note chips
  // that sit in the same rows: WebKit's own selection text includes them even though they cannot be
  // selected (seen 2026-11-22: a two-line selection copied the gutter's "3"). Null when the
  // selection is not in the code, or covers other lines than the selected ones (a leftover
  // from before the gutter or a right-click chose new lines).
  function selectedCodeText() {
    const lines = textSelectionLines();
    const chosen = selectedRange();
    if (!lines || !chosen || lines.start !== chosen.start || lines.end !== chosen.end) {
      return null;
    }

    const range = window.getSelection().getRangeAt(0);
    const code = (line) => rowsEl.querySelector(`.ln[data-line="${line}"] .c`);

    // How many characters of `cell` come before (container, offset), or null when that
    // position is not inside the cell (it is in the gutter, or on another line).
    const offsetIn = (cell, container, offset) => {
      if (!cell?.contains(container)) return null;

      const before = document.createRange();
      before.setStart(cell, 0);
      before.setEnd(container, offset);

      return before.toString().length;
    };

    const text = linesText(lines);
    const from = offsetIn(code(lines.start), range.startContainer, range.startOffset) ?? 0;
    const lastLine = linesText({ start: lines.end, end: lines.end });
    const to = offsetIn(code(lines.end), range.endContainer, range.endOffset) ?? lastLine.length;

    return text.slice(from, text.length - (lastLine.length - to));
  }

  rowsEl.addEventListener("copy", (event) => {
    const text = selectedCodeText();
    if (text === null) return;

    event.preventDefault();
    event.clipboardData.setData("text/plain", text);
  });

  // Cmd-C with lines selected. With text selected, the browser copies, and in the code the
  // `copy` handler fixes the text: returns false. Lines chosen in the gutter have no text
  // selection, so the whole lines are copied here: returns true.
  function copyLines() {
    if (selectedCodeText() !== null) return false;

    // Text selected elsewhere on the page (a run's message, the prompt) is what Cmd-C copies:
    // the lines chosen in the gutter stay chosen while the engineer reads another pane.
    const selection = window.getSelection();
    if (!selection.isCollapsed && !rowsEl.contains(selection.anchorNode)) return false;

    copyText(linesText(selectedRange()));

    return true;
  }

  // Copies `text` and gives the code its focus back when the fallback's selection took it.
  async function copyText(text) {
    if ((await copyToClipboard(text)) === "command") codeEl.focus();
  }

  return { textSelectionLines, selectedCodeText, linesText, copyLines, copyText };
}
