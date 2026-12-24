// Find in the changes view (Cmd-F): marks the lines that hold a text, and goes from one to the
// next.

import { el, isComposing, plainButton } from "./dom.js";

// `viewEl` is the view's element, whose drawn lines are searched.
export function changesFind({ viewEl }) {
  // The lines that hold the text, and which of them is the current one.
  let hits = [];
  let index = 0;

  const input = el("input", "field code-find-input");
  input.type = "text";
  input.placeholder = "Find in diff (⌘F)";
  input.autocomplete = "off";
  input.spellcheck = false;
  const count = el("span", "meta code-find-count");
  const bar = el("div", "code-find-bar changes-find-bar");
  bar.hidden = true;
  bar.append(
    input,
    count,
    barButton("↑", "Previous match (⇧↵)", () => stepFind(-1)),
    barButton("↓", "Next match (↵)", () => stepFind(1)),
    barButton("×", "Close (Esc)", closeFind),
  );

  input.addEventListener("input", () => {
    findInDiff();
    scrollToHit();
  });
  input.addEventListener("keydown", (event) => {
    if (isComposing(event)) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      closeFind();
    } else if (event.key === "Enter") {
      event.preventDefault();
      stepFind(event.shiftKey ? -1 : 1);
    }
  });

  function clearMarks() {
    for (const line of viewEl.querySelectorAll(".changes-find-match")) {
      line.classList.remove("changes-find-match", "current");
    }
  }

  // Marks the drawn lines that hold the box's text. `keep` stays at the match it was at, for a
  // part of the view drawn again; else the first is the current one.
  function findInDiff({ keep = false } = {}) {
    clearMarks();
    hits = [];
    const needle = input.value.toLowerCase();
    if (needle) {
      for (const text of viewEl.querySelectorAll(".changes-text")) {
        if (!text.dataset.rawText.toLowerCase().includes(needle)) continue;

        const line = text.closest(".changes-line, .changes-split-cell");
        line.classList.add("changes-find-match");
        hits.push(line);
      }
    }

    index = keep ? Math.max(0, Math.min(index, hits.length - 1)) : 0;
    if (hits.length > 0) markHit();
    else count.textContent = needle ? "0 matches" : "";
  }

  function markHit() {
    hits[index].classList.add("current");
    count.textContent = `${index + 1} / ${hits.length}`;
  }

  function scrollToHit() {
    hits[index]?.scrollIntoView({ block: "center", behavior: "auto" });
  }

  // Goes to the match `by` after the current one, wrapping round.
  function stepFind(by) {
    if (hits.length === 0) return;

    hits[index].classList.remove("current");
    index = (index + by + hits.length) % hits.length;
    markHit();
    scrollToHit();
  }

  function openFind() {
    if (!bar.isConnected) viewEl.prepend(bar);
    bar.hidden = false;
    findInDiff();
    input.focus();
    input.select();
  }

  // Closes the bar, and returns whether it was open.
  function closeFind() {
    if (bar.hidden) return false;

    clearMarks();
    dropFind();
    viewEl.focus({ preventScroll: true });

    return true;
  }

  // Closes the bar with the view: its lines are gone.
  function dropFind() {
    bar.hidden = true;
    hits = [];
    index = 0;
  }

  // The bar while it is open, else null.
  const openBar = () => (bar.hidden ? null : bar);

  return { findInDiff, openFind, closeFind, dropFind, openBar };
}

function barButton(text, title, act) {
  const button = plainButton("button", text);
  button.title = title;
  button.addEventListener("click", act);

  return button;
}
