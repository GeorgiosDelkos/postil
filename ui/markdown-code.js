// The code blocks of a drawn Markdown text: colored as the code pane colors a file, a `diff` by
// its lines, and a Mermaid block as its diagram.

import { appendTokens, copyText, el, plainButton } from "./dom.js";
import { renderMermaidBlock } from "./mermaid.js";

// Code blocks already colored, by language and text, the one used longest ago first: a view
// drawn again (a dialog redrawn as its run moves on) colors its blocks at once, with no
// second request and no flash of plain text. Each holds `{ lines, size }`.
const colored = new Map();
let coloredSize = 0;
// The most text kept colored, and the longest block asked for, in characters. Arbitrary: a
// long thread's blocks, and far more code than a reply holds in one block.
const COLORED_KEPT = 2_000_000;
const COLORED_LONGEST = 200_000;
// How long a block must stay as it is before it is colored, in ms: one still streaming is
// drawn again each frame, and asking for each of those would be a request a frame.
const COLOR_AFTER_MS = 250;
// The requests under way, by language and text: two views that show one block ask once.
const coloring = new Map();
// How many are sent at a time. The rest wait their turn, so a thread opened with fifty
// blocks does not fill the workers that also answer a file's read and a run's Stop.
const COLORING_AT_ONCE = 2;
let coloringNow = 0;
const coloringNext = [];
// Fences that name no language to color.
const PLAIN = new Set(["", "text", "txt", "plain", "plaintext", "diff", "patch", "mermaid"]);

// Runs `task` once fewer than COLORING_AT_ONCE are under way, and resolves to its result.
function inTurn(task) {
  return new Promise((resolve) => {
    const run = async () => {
      coloringNow += 1;
      try {
        resolve(await task());
      } finally {
        coloringNow -= 1;
        coloringNext.shift()?.();
      }
    };
    if (coloringNow < COLORING_AT_ONCE) run();
    else coloringNext.push(run);
  });
}

// Pending blocks queued for the next batched `POST api/highlight/batch` round trip.
const BATCH_MAX = 24;
const BATCH_MAX_BYTES = 1_500_000;
const BATCH_WAIT_MS = 16;
let batchQueue = [];
let batchTimer = null;

function takeHighlightChunk() {
  const chunk = [];
  let bytes = 0;
  while (batchQueue.length > 0 && chunk.length < BATCH_MAX) {
    const next = batchQueue[0];
    const nextBytes = new TextEncoder().encode(next.text).length;
    if (chunk.length > 0 && bytes + nextBytes > BATCH_MAX_BYTES) break;

    chunk.push(batchQueue.shift());
    bytes += nextBytes;
  }

  return chunk;
}

function rememberColored(key, lines, size) {
  colored.set(key, { lines, size });
  coloredSize += size;
  for (const [oldest, entry] of colored) {
    if (coloredSize <= COLORED_KEPT) break;
    colored.delete(oldest);
    coloredSize -= entry.size;
  }
}

function flushHighlightBatch() {
  batchTimer = null;
  while (batchQueue.length > 0) {
    const chunk = takeHighlightChunk();
    void inTurn(async () => {
      try {
        if (chunk.length === 1) {
          const [item] = chunk;
          const response = await fetch("api/highlight", {
            method: "POST",
            body: JSON.stringify({ language: item.language, text: item.text }),
          });
          if (!response.ok) {
            item.resolve(null);
            return;
          }

          const { lines } = await response.json();
          if (lines) rememberColored(item.key, lines, item.text.length);
          item.resolve(lines ?? null);

          return;
        }

        const response = await fetch("api/highlight/batch", {
          method: "POST",
          body: JSON.stringify({
            blocks: chunk.map(({ language, text }) => ({ language, text })),
          }),
        });
        if (!response.ok) {
          for (const item of chunk) item.resolve(null);
          return;
        }

        const { results } = await response.json();
        chunk.forEach((item, index) => {
          const lines = results?.[index]?.lines ?? null;
          if (lines) rememberColored(item.key, lines, item.text.length);
          item.resolve(lines);
        });
      } catch {
        for (const item of chunk) item.resolve(null);
      } finally {
        for (const item of chunk) coloring.delete(item.key);
      }
    });
  }
}

// The lines of `text` in `language`, each a list of `[class, text]` tokens (src/highlight.rs),
// or null when they could not be had.
async function coloredLines(key, language, text) {
  const known = colored.get(key);
  if (known) {
    // Used now: the last to go.
    colored.delete(key);
    colored.set(key, known);

    return known.lines;
  }

  let asked = coloring.get(key);
  if (!asked) {
    asked = new Promise((resolve) => {
      batchQueue.push({ key, language, text, resolve });
      if (batchQueue.length >= BATCH_MAX) {
        if (batchTimer !== null) {
          clearTimeout(batchTimer);
          batchTimer = null;
        }
        flushHighlightBatch();
      } else if (batchTimer === null) {
        batchTimer = setTimeout(flushHighlightBatch, BATCH_WAIT_MS);
      }
    });
    coloring.set(key, asked);
  }

  return asked;
}

// Draws `lines` of tokens into `pre`.
function paintLines(pre, lines) {
  pre.replaceChildren();
  lines.forEach((tokens, index) => {
    if (index > 0) pre.append("\n");
    appendTokens(pre, tokens);
  });
}

// Colors `pre`, which shows `text` in `language`, as the code pane colors a file: at once
// when this text was colored before, else once the block has settled. A failure, and a
// language the app has no grammar for, leave the plain text.
function colorCode(pre, language, text) {
  const key = `${language}\n${text}`;
  const known = colored.get(key);
  if (known) {
    paintLines(pre, known.lines);

    return;
  }

  if (text.length > COLORED_LONGEST) return;

  setTimeout(async () => {
    if (!pre.isConnected) return;
    const lines = await coloredLines(key, language, text);
    if (lines && pre.isConnected) paintLines(pre, lines);
  }, COLOR_AFTER_MS);
}

// The lines of a `diff` block as tokens, each with its class: added, removed, a hunk's head,
// or none. `--- a/file` and `+++ b/file` name the files only before the first hunk: inside
// one, `--- old` is the removed line `-- old` (a comment in SQL or Lua).
function diffLines(text) {
  let inHunk = false;
  return text.split("\n").map((line) => {
    let kind = "";
    if (line.startsWith("@@")) {
      inHunk = true;
      kind = "md-diff-hunk";
    } else if (line.startsWith("diff ")) {
      inHunk = false;
    } else if (inHunk || !/^(?:--- |\+\+\+ )/.test(line)) {
      if (line.startsWith("+")) kind = "md-diff-add";
      else if (line.startsWith("-")) kind = "md-diff-del";
    }
    return [[kind, line]];
  });
}

// How long a code block's Copy button says it copied, in ms.
const COPIED_FOR_MS = 1400;

// A fenced code block, colored as the code pane colors a file of its language when the app
// has its grammar: its text under a bar with its language, when the fence named one, and a
// Copy button that shows as the pointer comes over the block. With no language there is no
// bar to give a line to, and the button floats at the block's corner. A `diff` block has its
// added and removed lines colored, as the changes view colors them.
function codeBlock(block) {
  const wrap = el("div", block.lang ? "md-code-wrap md-code-named" : "md-code-wrap");
  const pre = el("pre", "run-code");
  const language = block.lang.toLowerCase();
  if (language === "diff" || language === "patch") {
    paintLines(pre, diffLines(block.text));
  } else {
    pre.textContent = block.text;
    if (!PLAIN.has(language)) colorCode(pre, language, block.text);
  }

  const bar = el("div", "md-code-bar");
  if (block.lang) bar.append(el("span", "md-code-lang", block.lang));
  const copy = plainButton("button small md-code-copy", "Copy");
  copy.setAttribute("aria-label", "Copy code");
  copy.addEventListener("click", async () => {
    copy.textContent = (await copyText(block.text)) ? "Copied" : "Not copied";
    setTimeout(() => {
      copy.textContent = "Copy";
    }, COPIED_FOR_MS);
  });
  bar.append(copy);
  wrap.append(bar, pre);

  return wrap;
}

// A Mermaid block as its diagram, or null to show it as code: when it is no diagram the
// renderer draws, or when the renderer throws on it. It reads text an agent wrote, and a throw
// here would lose the whole message.
function mermaidDiagram(text) {
  try {
    return renderMermaidBlock(text);
  } catch {
    return null;
  }
}

// The element of code block `block`: the one this view built for the same source before
// (`reuse.spare`), else a new one. Either way it is noted in `reuse.built` for the next draw.
export function codeNode(block, reuse) {
  const source = `${block.lang}\n${block.text}`;
  const node =
    reuse.spare.get(source)?.pop() ??
    (block.lang.toLowerCase() === "mermaid" ? mermaidDiagram(block.text) : null) ??
    codeBlock(block);
  const same = reuse.built.get(source);
  if (same) same.push(node);
  else reuse.built.set(source, [node]);

  return node;
}
