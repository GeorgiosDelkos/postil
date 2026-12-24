// What an agent, a teammate or GitHub wrote, drawn from its Markdown: every view that shows
// such text draws it through here. ui/markdown.js reads the text into blocks, and this builds
// their elements node by node: the text is never parsed as HTML. app.css styles them under
// `.run-message` and `.hub-prose`, and a single line's marks under `.md-inline`.

import { appendTokens, copyText, el, plainButton, scrollSmoothly } from "./dom.js";
import { markdownBlocks } from "./markdown.js";
import { inline, inlinePlainText } from "./markdown-inline.js";
import { stableMarkdownBoundary } from "./markdown-stream.js";
import { fileTarget, headingSlug, resolveRelativePath } from "./markdown-targets.js";
import { renderMermaidBlock } from "./mermaid.js";

// Titles for GitHub's five standard alerts (NOTE, TIP, IMPORTANT, WARNING, CAUTION) plus
// Postil's INFO extension.
const ALERT_TITLES = {
  note: "Note",
  info: "Info",
  tip: "Tip",
  important: "Important",
  warning: "Warning",
  caution: "Caution",
};

function decodeAnchor(raw) {
  let text = String(raw ?? "").replace(/^#/, "");
  try {
    text = decodeURIComponent(text);
  } catch {
    // Keep raw text when percent-encoding is malformed.
  }
  return text.trim().toLowerCase();
}

// Scrolls to the heading inside `view` whose `data-md-anchor` matches `rawAnchor`, opening
// what is folded over it. Returns whether a matching heading was found.
export function scrollToMarkdownAnchor(view, rawAnchor, scroller = null) {
  const slug = decodeAnchor(rawAnchor);
  if (!slug || !view?.querySelectorAll) return false;

  for (const heading of view.querySelectorAll("[data-md-anchor]")) {
    if (heading.getAttribute("data-md-anchor") !== slug) continue;

    // One inside a closed `<details>` has no place on the page until that is open.
    for (let above = heading.parentNode; above && above !== view; above = above.parentNode) {
      if (above.tagName === "DETAILS") above.open = true;
    }

    if (scroller) {
      const targetTop =
        scroller.scrollTop +
        heading.getBoundingClientRect().top -
        scroller.getBoundingClientRect().top -
        16;
      scrollSmoothly(scroller, Math.max(0, targetTop));
    } else {
      const reduce = globalThis.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches;
      heading.scrollIntoView?.({ behavior: reduce ? "auto" : "smooth", block: "start" });
    }

    return true;
  }

  return false;
}

// What `fillMarkdown` drew last in each view: `{ text, drawn, frozenLen, frozen }`. `drawn`
// holds each block's `{ key, nodes, built }`; the first `frozen` of them are the blocks of
// the text's first `frozenLen` characters, which end at a settled boundary
// (`stableMarkdownBoundary`). `built` holds the code blocks and diagrams inside the block, by
// their source.
const drawnBlocks = new WeakMap();

// Fills `view` with Markdown as elements.
// A view filled again (a streaming reply, a frame at a time) keeps the nodes of the blocks
// that did not change, and draws only from the first that did. A block drawn again (a list
// the reply is still adding to) takes back the code blocks and diagrams it already held: a
// finished Mermaid diagram is not laid out again on every frame and keeps its Diagram or
// Source choice, and a code block keeps its colors. A text that kept its frozen prefix (an
// append-only reply) is parsed only from there on.
// `files: false` is for text of another repository than the open one (an issue in the Hub):
// a path it names is not made a button, which would open this repository's file of that name.
// `document: true` is for standalone Markdown files in the code pane: real `h1`–`h6` heading
// levels with `data-md-anchor` slugs, in-document `#anchor` jump buttons, relative file
// link resolution from `basePath`, and what only a file has: lines joined into paragraphs,
// front matter, the repository's images and footnotes.
export function fillMarkdown(
  view,
  text,
  { files = true, document: isDocument = false, basePath = null, onAnchor = null } = {},
) {
  // A file keeps its first line as its first: front matter is only what it starts with.
  const trimmed = isDocument ? String(text ?? "").trimEnd() : String(text ?? "").trim();
  const prev = drawnBlocks.get(view);
  // Nodes someone else moved or removed since, or files named that are no longer the
  // repository's: start over.
  const whole =
    prev !== undefined &&
    prev.linked === (files ? fileLinksVersion : null) &&
    prev.isDocument === isDocument &&
    prev.basePath === basePath &&
    prev.drawn.every((block) => block.nodes.every((node) => node.parentNode === view));
  if (whole && prev.text === trimmed) return;

  const kept =
    !isDocument &&
    whole &&
    prev.frozenLen > 0 &&
    trimmed.startsWith(prev.text.slice(0, prev.frozenLen));
  const from = kept ? prev.frozenLen : 0;
  const frozen = kept ? prev.frozen : 0;
  const rest = trimmed.slice(from);
  const blocks = markdownBlocks(rest, { document: isDocument });
  const keys = blocks.map((block) => JSON.stringify(block));
  const before = whole && prev.drawn.length > 0 ? prev.drawn : [];
  if (before.length === 0) view.replaceChildren();
  // `before[frozen + n]` was drawn for what is now `blocks[n]`.
  let same = 0;
  if (!isDocument) {
    while (
      frozen + same < before.length &&
      same < keys.length &&
      before[frozen + same].key === keys[same]
    ) {
      same += 1;
    }
  }

  // What the blocks drawn again built before, for them to take back.
  const spare = new Map();
  for (const stale of before.slice(frozen + same)) {
    for (const node of stale.nodes) node.remove();
    for (const [source, nodes] of stale.built) spare.set(source, nodes);
  }

  const drawn = before.slice(0, frozen + same);
  const headingSlugs = isDocument ? new Map() : null;
  for (let index = same; index < blocks.length; index += 1) {
    const start = view.childNodes.length;
    const built = new Map();
    appendBlocks(view, [blocks[index]], {
      spare,
      built,
      files,
      images: files && isDocument,
      isDocument,
      basePath,
      headingSlugs,
      onAnchor,
      view,
    });
    const nodes = [];
    for (let at = start; at < view.childNodes.length; at += 1) nodes.push(view.childNodes[at]);
    drawn.push({ key: keys[index], nodes, built });
  }

  // The frozen prefix grows by what settled in `rest`, when its blocks are the first drawn.
  const next = {
    text: trimmed,
    drawn,
    frozenLen: from,
    frozen,
    linked: files ? fileLinksVersion : null,
    isDocument,
    basePath,
  };
  if (!isDocument) {
    const boundary = stableMarkdownBoundary(rest);
    if (boundary > 0) {
      const settled = markdownBlocks(rest.slice(0, boundary).trim());
      if (
        settled.length > 0 &&
        settled.length <= keys.length &&
        settled.every((block, index) => JSON.stringify(block) === keys[index])
      ) {
        next.frozenLen = from + boundary;
        next.frozen = frozen + settled.length;
      }
    }
  }

  drawnBlocks.set(view, next);
}

// An element holding `text` as Markdown: what an agent wrote that a view shows whole (a
// reply, a finding, a question). `className` is added to `run-message`, which styles it.
export function markdownView(text, className = "", options = undefined) {
  const view = el("div", className ? `run-message ${className}` : "run-message");
  fillMarkdown(view, text, options);
  return view;
}

// `text` an agent wrote, as Markdown under the small `label` that says what it is (a
// finding's "Proposed fix"): the label is ours and the text is theirs, so they are not joined
// into one string, which a list or a code block at the text's start would not survive.
export function labeledMarkdown(label, text, className = "") {
  const part = el("div", "md-labeled");
  part.append(el("div", "md-label", label), markdownView(text, className));
  return part;
}

// Fills `node` with one line an agent wrote, its inline Markdown drawn (`code`, bold, links)
// and nothing else: a row or a caption stays the one line it is, and keeps its own style.
export function fillInlineMarkdown(node, text, { files = true, links = true } = {}) {
  node.replaceChildren();
  const classes = node.className.split(" ").filter(Boolean);
  if (!classes.includes("md-inline")) node.className = [...classes, "md-inline"].join(" ");
  appendInline(node, inline(text), files, links);

  return node;
}

// What to call whenever the text `view` shows may have changed while it streams: `read()` is
// the text now, or null when there is none to show, and `shown` what the view was filled
// with. It is drawn once a frame at most, and only while the view is on the page.
export function markdownStream(view, shown, read) {
  let frame = null;
  return () => {
    const now = read();
    if (now === null || now === shown) return;

    shown = now;
    if (frame !== null) return;

    frame = requestAnimationFrame(() => {
      frame = null;
      if (view.isConnected) fillMarkdown(view, shown);
    });
  };
}

// ---- Files named in the text ---------------------------------------------------------------

// How the page finds and opens the files an agent's text names, set once at start (app.js):
// `resolve(path)` gives the repository's path for one an agent wrote, or null, and
// `open(path, line)` shows it in the code pane. Null in a page with no project, and in tests.
let fileLinks = null;
// Counts the changes of what `resolve` answers: a view drawn before the last one is drawn
// whole again when it is next filled, so its buttons are for the files there are now.
let fileLinksVersion = 0;

export function setFileLinks(links) {
  fileLinks = links;
  fileLinksVersion += 1;
}

// Says that the repository's files changed, or that another repository is open.
export function fileLinksChanged() {
  fileLinksVersion += 1;
}

// The file of the repository `written` names, as `{ path, line, anchor }`, or null.
// When `basePath` is set, relative paths (`./`, `../`, bare names, or `/root`) resolve from
// `basePath`'s directory first; explicit relative/rooted paths never fall back to basename
// search so `./missing.md` cannot open an unrelated file in another directory. A path that
// holds the whole of a file's own, as one under the repository's root does, still opens it.
// Without `basePath`, as in an agent's reply, every way of writing a file is looked up.
// A link's address (`link`) is read as `imageFile` reads an image's: `%20` for a space, and
// a space written as itself (`[a](<my notes.md>)`) is part of the name.
function fileNamed(written, basePath = null, { link = false } = {}) {
  if (!fileLinks) return null;

  let candidate = written;
  let anchor = null;
  const hash = written.indexOf("#");
  if (hash > 0 && !/^#L\d+(?:-L?\d+)?$/.test(written.slice(hash))) {
    candidate = written.slice(0, hash);
    anchor = written.slice(hash + 1) || null;
  }

  const target = fileTarget(candidate, { spaces: link });
  if (!target) return null;

  // Decoded only once the line is read off, so `%3A` and `%23` are part of the name, never
  // a line number.
  let name = target.path;
  if (link) {
    try {
      name = decodeURIComponent(name);
    } catch {
      // Not percent-encoded after all: the name as written.
    }
  }

  const path = pathNamed(name, basePath);

  return path ? { path, line: target.line, anchor } : null;
}

// The repository's path for `written`, a path alone, as `fileNamed` finds it; or null.
function pathNamed(written, basePath) {
  if (basePath) {
    const rel = resolveRelativePath(basePath, written);
    if (rel && fileLinks.resolve(rel) === rel) return rel;
  }

  const found = fileLinks.resolve(written);
  const explicit = /^(?:\.{1,2}\/|\/)/.test(written);
  const whole = written.startsWith("/") && found && written.endsWith(`/${found}`);

  return !basePath || !explicit || whole ? found : null;
}

// A button that reads as part of the text and opens `file` in the code pane.
function fileButton(file) {
  const button = plainButton("md-file");
  button.title = file.line
    ? `Open ${file.path} at line ${file.line}`
    : file.anchor
      ? `Open ${file.path}#${file.anchor}`
      : `Open ${file.path}`;
  button.addEventListener("click", (event) => {
    event?.stopPropagation?.();
    if (file.anchor) fileLinks?.open(file.path, file.line, file.anchor);
    else fileLinks?.open(file.path, file.line);
  });

  return button;
}

// A button that jumps to an in-document heading anchor (`#section`).
function anchorButton(rawHref, ctx, title = `Jump to ${rawHref}`) {
  const anchor = rawHref.slice(1);
  const button = plainButton("md-file md-anchor");
  button.title = title;
  button.setAttribute("data-md-href", rawHref);
  button.addEventListener("click", (event) => {
    event?.stopPropagation?.();
    if (ctx.onAnchor) ctx.onAnchor(anchor);
    else scrollToMarkdownAnchor(ctx.view, anchor);
  });

  return button;
}

// The image files the page draws, by how their names end: those `GET /api/image` serves
// (src/site/image_routes.rs).
const IMAGE_FILE = /\.(?:png|jpe?g|gif|webp|avif|svg)$/i;

// The image file of the repository the address `href` of a file's image names, or null. The
// address is one as GitHub takes them: `%20` for a space, and a `?query` or `#fragment` that
// is no part of the file's name (`pic.png?raw=true`, `logo.png#gh-dark-mode-only`). An
// address with a scheme or a host names no file, and neither does one the repository's
// index does not know.
function imageFile(href, basePath) {
  let written = href.replace(/[?#].*$/s, "");
  try {
    written = decodeURIComponent(written);
  } catch {
    // Not percent-encoded after all: the name as written.
  }

  if (!written || /^(?:[a-z][a-z0-9+.-]*:|\/\/)/i.test(written)) return null;

  const path = pathNamed(written, basePath);

  return path && IMAGE_FILE.test(path) ? path : null;
}

// An image a Markdown file shows (`part`, an `image` of ui/markdown.js): the file of the
// repository its address names, found as a link's file is, drawn from `GET /api/image`.
// One that names no image file here, and one the app will not serve (missing, too large,
// not an image by its bytes), is its label, as an image of any other address is; so is
// every image of a view that draws no files (`ctx.images`).
function imageNode(part, ctx, links) {
  const label = () => {
    const parts = [{ type: "text", text: part.alt || "image" }];
    const holder = appendInline(el("span"), [{ type: "ref", href: part.href, parts }], ctx, links);
    return holder.childNodes[0];
  };
  const path = ctx.images && fileLinks ? imageFile(part.href, ctx.basePath) : null;
  if (!path) return label();

  const image = el("img", "md-image");
  image.alt = part.alt;
  image.loading = "lazy";
  image.decoding = "async";
  // Not to be dragged out of the page as a file, or onto its own text.
  image.draggable = false;
  if (part.width) image.width = part.width;
  if (part.height) image.height = part.height;
  image.addEventListener("error", () => image.replaceWith(label()), { once: true });
  image.src = `api/image?path=${encodeURIComponent(path)}`;

  return image;
}

// ---- Code blocks ---------------------------------------------------------------------------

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
function codeNode(block, reuse) {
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

// ---- Blocks and inline parts ---------------------------------------------------------------

function tableBlock(block, reuse) {
  const wrap = el("div", "md-table-wrap");
  const table = el("table", "md-table");
  const cell = (tag, parts, col) => {
    const node = appendInline(el(tag), parts, reuse);
    if (block.align[col]) node.style.textAlign = block.align[col];
    return node;
  };
  const thead = el("thead");
  const headRow = el("tr");
  block.header.forEach((parts, col) => headRow.append(cell("th", parts, col)));
  thead.append(headRow);
  table.append(thead);
  if (block.rows.length > 0) {
    const tbody = el("tbody");
    for (const row of block.rows) {
      const tr = el("tr");
      row.forEach((parts, col) => tr.append(cell("td", parts, col)));
      tbody.append(tr);
    }
    table.append(tbody);
  }

  wrap.append(table);

  return wrap;
}

// A list, each item with the blocks it holds: its text, then its code, its quotes and the
// lists inside it. A tight list's items carry their text bare, with no paragraph around it.
function listBlock(block, reuse) {
  const list = el(block.ordered ? "ol" : "ul", block.loose ? "md-loose" : "");
  if (block.ordered && block.start !== 1) list.setAttribute("start", String(block.start));
  for (const item of block.items) {
    const li = el("li");
    let body = li;
    if (item.task !== null) {
      li.className = item.task ? "md-task checked" : "md-task";
      const box = el("span", "md-task-box", item.task ? "✓" : "");
      box.setAttribute("aria-hidden", "true");
      body = el("div", "md-task-body");
      li.append(box, body);
    }

    const [first, ...others] = item.blocks;
    if (!block.loose && first?.type === "paragraph") {
      appendInline(body, first.inline, reuse);
      appendBlocks(body, others, reuse);
    } else {
      appendBlocks(body, item.blocks, reuse);
    }

    list.append(li);
  }

  return list;
}

// The front matter a Markdown file starts with, as GitHub shows it: a small table of its
// keys and values, or its text as written when it holds more than such lines.
function frontMatterBlock(block) {
  if (block.text !== undefined) return el("pre", "md-frontmatter md-frontmatter-text", block.text);

  const table = el("table", "md-frontmatter");
  const body = el("tbody");
  for (const [key, value] of block.entries) {
    const row = el("tr");
    const name = el("th", "", key);
    name.setAttribute("scope", "row");
    row.append(name, el("td", "", value));
    body.append(row);
  }

  table.append(body);

  return table;
}

// The places a file's footnotes jump between, as `data-md-anchor` names: note `number`, and
// its `ref`th citation in the text. A heading's name holds no colon (markdown-targets.js,
// `headingSlug`), so none is ever one of these.
const noteAnchor = (number) => `fn:${number}`;
const citeAnchor = (number, ref) => (ref === 1 ? `fnref:${number}` : `fnref:${number}:${ref}`);

// A footnote cited in the text: its number, raised, which jumps to the note. In a link's
// label (`links` false) it is the number alone, as the link is what a click follows there.
function footnoteRef(part, ctx, links) {
  const mark = el("sup", "md-footnote-ref");
  mark.setAttribute("data-md-anchor", citeAnchor(part.number, part.ref));
  if (!links) {
    mark.textContent = String(part.number);

    return mark;
  }

  const jump = anchorButton(`#${noteAnchor(part.number)}`, ctx, `Footnote ${part.number}`);
  jump.textContent = String(part.number);
  mark.append(jump);

  return mark;
}

// A file's footnotes, numbered as the text cites them, under a rule at its end. After each
// comes a way back to every place that cites it.
function footnotesBlock(block, reuse) {
  const section = el("section", "md-footnotes");
  section.setAttribute("aria-label", "Footnotes");
  const list = el("ol");
  block.notes.forEach((note, index) => {
    const number = index + 1;
    const item = el("li");
    item.setAttribute("data-md-anchor", noteAnchor(number));
    appendBlocks(item, note.blocks, reuse);

    // At the end of the note's last line, when it ends in one.
    const inLine = note.blocks.at(-1)?.type === "paragraph";
    const ends = inLine ? item.childNodes[item.childNodes.length - 1] : item;
    for (let ref = 1; ref <= note.refs; ref += 1) {
      const back = anchorButton(`#${citeAnchor(number, ref)}`, reuse, "Back to the text");
      back.className = "md-file md-anchor md-footnote-back";
      // With the selector that keeps the arrow text where a font would draw a picture.
      back.textContent = ref === 1 ? "↩\uFE0E" : `↩\uFE0E${ref}`;
      back.setAttribute("aria-label", `Back to citation ${ref} of footnote ${number}`);
      ends.append(" ", back);
    }

    list.append(item);
  });
  section.append(list);

  return section;
}

function appendBlocks(view, blocks, reuse) {
  for (const block of blocks) {
    if (block.type === "code") {
      view.append(codeNode(block, reuse));
    } else if (block.type === "table") {
      view.append(tableBlock(block, reuse));
    } else if (block.type === "hr") {
      view.append(el("hr", "md-hr"));
    } else if (block.type === "quote") {
      const cls = block.alert ? `md-quote md-alert md-alert-${block.alert}` : "md-quote";
      const bq = el("blockquote", cls);
      if (block.alert) {
        bq.append(el("div", "md-alert-title", ALERT_TITLES[block.alert] ?? block.alert));
      }

      appendBlocks(bq, block.blocks, reuse);
      view.append(bq);
    } else if (block.type === "details") {
      const details = el("details", "md-details");
      if (block.open) details.open = true;
      const summary = appendInline(el("summary", "md-details-summary"), block.summary, reuse);
      const body = el("div", "md-details-body");
      appendBlocks(body, block.blocks, reuse);
      details.append(summary, body);
      view.append(details);
    } else if (block.type === "list") {
      view.append(listBlock(block, reuse));
    } else if (block.type === "frontmatter") {
      view.append(frontMatterBlock(block));
    } else if (block.type === "footnotes") {
      view.append(footnotesBlock(block, reuse));
    } else if (block.type === "heading") {
      if (reuse.isDocument) {
        const tag = `h${Math.max(1, Math.min(block.level, 6))}`;
        const heading = appendInline(el(tag), block.inline, reuse);
        const slug = headingSlug(inlinePlainText(block.inline), reuse.headingSlugs);
        if (slug) heading.setAttribute("data-md-anchor", slug);
        view.append(heading);
      } else {
        // A reply's title is a section of the view it is shown in, so it starts at h2.
        const tag = `h${Math.min(block.level + 1, 5)}`;
        view.append(appendInline(el(tag), block.inline, reuse));
      }
    } else {
      view.append(appendInline(el("p"), block.inline, reuse));
    }
  }
}

// Appends `parts` (markdown-inline.js, `inline`) to `node`, and returns it. With `files`, a path
// that names a file of the repository is a button that opens it; without, it is text: in
// another repository's text, and inside a link's label, where the link is what a click
// follows.
function appendInline(node, parts, context, links = true) {
  const ctx =
    typeof context === "object" && context !== null
      ? context
      : {
          files: Boolean(context),
          images: false,
          isDocument: false,
          basePath: null,
          onAnchor: null,
          view: null,
        };
  const files = Boolean(ctx.files);
  const plainCtx = { ...ctx, files: false };
  for (const part of parts) {
    if (part.type === "text") {
      node.append(part.text);
    } else if (part.type === "br") {
      node.append(el("br"));
    } else if (part.type === "code") {
      const code = el("code", "", part.text);
      // A name alone (`main`, `test`) is a word of the text far more often than a file.
      const file = files && /[./]/.test(part.text) ? fileNamed(part.text, ctx.basePath) : null;
      if (file) {
        const button = fileButton(file);
        button.append(code);
        node.append(button);
      } else {
        node.append(code);
      }
    } else if (part.type === "link") {
      if (links) {
        const a = appendInline(el("a", "md-link"), part.parts, plainCtx, false);
        a.href = part.href;
        a.rel = "noopener noreferrer";
        a.title = part.href;
        node.append(a);
      } else {
        node.append(appendInline(el("span", "md-ref"), part.parts, plainCtx, false));
      }
    } else if (part.type === "ref") {
      // An in-document `#anchor` link in document mode scrolls to the matching heading.
      if (links && ctx.isDocument && part.href.startsWith("#") && part.href.length > 1) {
        node.append(appendInline(anchorButton(part.href, ctx), part.parts, plainCtx, false));
        continue;
      }
      // An address the window does not open (`http://`, `javascript:`, a path that is no
      // file here): its label. A file of the repository opens in the code pane.
      const file = files ? fileNamed(part.href, ctx.basePath, { link: true }) : null;
      if (file) {
        node.append(appendInline(fileButton(file), part.parts, plainCtx, false));
      } else {
        const ref = appendInline(el("span", "md-ref"), part.parts, plainCtx, false);
        if (part.href) ref.title = part.href;
        node.append(ref);
      }
    } else if (part.type === "image") {
      node.append(imageNode(part, ctx, links));
    } else if (part.type === "footnote") {
      node.append(footnoteRef(part, ctx, links));
    } else if (part.type === "span") {
      appendInline(node, part.parts, ctx, links);
    } else {
      // Safe inline formatting tags (`strong`, `em`, `del`, `u`, `ins`, `mark`, `sub`, `sup`,
      // `kbd`): their type is their HTML element name.
      node.append(appendInline(el(part.type), part.parts, ctx, links));
    }
  }

  return node;
}
