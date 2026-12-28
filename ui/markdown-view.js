// What an agent, a teammate or GitHub wrote, drawn from its Markdown: every view that shows
// such text draws it through here. ui/markdown.js reads the text into blocks, and this builds
// their elements node by node: the text is never parsed as HTML. ui/styles/ styles them under
// `.run-message` and `.hub-prose`, and a single line's marks under `.md-inline`.

import { appendSeen, el, seenCode } from "./dom.js";
import { streamTail } from "./motion.js";
import { codeNode } from "./markdown-code.js";
import { inline, inlinePlainText } from "./markdown-inline.js";
import {
  anchorButton,
  fileButton,
  fileLinksVersion,
  fileNamed,
  imageNode,
} from "./markdown-links.js";
import { stableMarkdownBoundary } from "./markdown-stream.js";
import { headingSlug } from "./markdown-targets.js";
import { markdownBlocks } from "./markdown.js";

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

// A text longer than this, what it folds itself aside, is folded where it is shown.
const LONG_TEXT = { chars: 1400, lines: 22 };

// What `fillMarkdown` drew last in each view: `{ text, drawn, frozenLen, frozen }`. `drawn`
// holds each block's `{ key, node, built }`; the first `frozen` of them are the blocks of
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
    prev.drawn.every((block) => block.node.parentNode === view);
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
    stale.node.remove();
    for (const [source, nodes] of stale.built) spare.set(source, nodes);
  }

  const drawn = before.slice(0, frozen + same);
  const headingSlugs = isDocument ? new Map() : null;
  for (let index = same; index < blocks.length; index += 1) {
    const built = new Map();
    const node = blockNode(blocks[index], {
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
    view.append(node);
    drawn.push({ key: keys[index], node, built });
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

// The text `body` of a pull request or a comment without what its writer left for programs:
// Dependabot's comments, which Markdown spells as links to nowhere, HTML comments outside of
// code, and the line breaks after a folded part.
export function wordsOf(body) {
  const text = body ?? "";
  // Up to the last comment's end, so that each that opens here closes too: a text of comments
  // never closed is not read to its end once for each.
  const at = text.lastIndexOf("-->") + 1;
  const end = at === 0 ? 0 : at + 2;
  const uncommented = text
    .slice(0, end)
    .replace(/^(```|~~~)[^]*?(?:^\1|(?![^]))|<!--[^]*?-->/gm, (part, fence) => (fence ? part : ""));

  return (uncommented + text.slice(end))
    .replace(/^\[\/\/\]: # .*$/gm, "")
    .replace(/<\/details>\s*(?:<br\s*\/?>\s*)+/gi, "</details>\n\n")
    .trim();
}

// Whether `text` is folded at first. What stands in `<details>` is folded as it is, and does not
// count.
export function isLongText(text, { chars, lines } = LONG_TEXT) {
  const shown = text.replace(/<details\b[\s\S]*?<\/details>/gi, "");

  return shown.length > chars || shown.split("\n").length > lines;
}

// `text` an agent wrote, as Markdown under the small `label` that says what it is (a
// finding's "Proposed fix"): the label is ours and the text is theirs, so they are not joined
// into one string, which a list or a code block at the text's start would not survive.
export function labeledMarkdown(label, text, className = "", options = {}) {
  const part = el("div", "md-labeled");
  part.append(el("div", "md-label", label), markdownView(text, className, options));
  return part;
}

// Fills `node` with one line an agent wrote, its inline Markdown drawn (`code`, bold, links)
// and nothing else: a row or a caption stays the one line it is, and keeps its own style.
export function fillInlineMarkdown(node, text, { files = true, links = true } = {}) {
  node.replaceChildren();
  const classes = node.className.split(" ").filter(Boolean);
  if (!classes.includes("md-inline")) node.className = [...classes, "md-inline"].join(" ");
  appendInline(node, inline(text), { files }, links);

  return node;
}

// What to call whenever the text `view` shows may have changed while it streams: `read()` is
// the text now, or null when there is none to show, and `shown` what the view was filled
// with. It is drawn once a frame at most, and only while the view is on the page.
export function markdownStream(view, shown, read) {
  let frame = null;
  const tail = streamTail(view);

  return () => {
    const now = read();
    if (now === null || now === shown) return;

    shown = now;
    if (frame !== null) return;

    frame = requestAnimationFrame(() => {
      frame = null;
      if (!view.isConnected) return;

      fillMarkdown(view, shown);
      tail();
    });
  };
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
  const row = (tag, cells) => {
    const node = el("tr");
    cells.forEach((parts, col) => node.append(cell(tag, parts, col)));

    return node;
  };
  const head = el("thead");
  head.append(row("th", block.header));
  table.append(head);
  if (block.rows.length > 0) {
    const body = el("tbody");
    for (const cells of block.rows) body.append(row("td", cells));
    table.append(body);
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
  for (const block of blocks) view.append(blockNode(block, reuse));
}

function blockNode(block, reuse) {
  switch (block.type) {
    case "code":
      return codeNode(block, reuse);
    case "table":
      return tableBlock(block, reuse);
    case "hr":
      return el("hr", "md-hr");
    case "quote":
      return quoteBlock(block, reuse);
    case "details":
      return detailsBlock(block, reuse);
    case "list":
      return listBlock(block, reuse);
    case "frontmatter":
      return frontMatterBlock(block);
    case "footnotes":
      return footnotesBlock(block, reuse);
    case "heading":
      return headingBlock(block, reuse);
    default:
      return appendInline(el("p"), block.inline, reuse);
  }
}

function quoteBlock(block, reuse) {
  const alertClass = block.alert ? ` md-alert md-alert-${block.alert}` : "";
  const quote = el("blockquote", `md-quote${alertClass}`);
  if (block.alert) quote.append(el("div", "md-alert-title", ALERT_TITLES[block.alert]));
  appendBlocks(quote, block.blocks, reuse);

  return quote;
}

function detailsBlock(block, reuse) {
  const details = el("details", "md-details");
  if (block.open) details.open = true;
  const summary = appendInline(el("summary", "md-details-summary"), block.summary, reuse);
  const body = el("div", "md-details-body");
  appendBlocks(body, block.blocks, reuse);
  details.append(summary, body);

  return details;
}

function headingBlock(block, reuse) {
  // A reply's title is a section of the view it is shown in, so it starts at h2.
  const level = reuse.isDocument ? block.level : Math.min(block.level + 1, 5);
  const heading = appendInline(el(`h${level}`), block.inline, reuse);
  if (reuse.isDocument) {
    const slug = headingSlug(inlinePlainText(block.inline), reuse.headingSlugs);
    if (slug) heading.setAttribute("data-md-anchor", slug);
  }

  return heading;
}

// An image's label: what it says, as a link to it is drawn.
function imageLabel(part, ctx, links) {
  const parts = [{ type: "text", text: part.alt || "image" }];
  const holder = appendInline(el("span"), [{ type: "ref", href: part.href, parts }], ctx, links);
  return holder.childNodes[0];
}

// Appends `parts` (markdown-inline.js, `inline`) to `node`, and returns it. `ctx` is what
// `fillMarkdown` gives its blocks, of which one line alone has only `files`: with it, a path
// that names a file of the repository is a button that opens it; without, it is text: in
// another repository's text, and inside a link's label, where the link is what a click follows
// (`links` false).
function appendInline(node, parts, ctx, links = true) {
  for (const part of parts) {
    if (part.type === "span") appendInline(node, part.parts, ctx, links);
    else if (part.type === "text") appendSeen(node, part.text, false, true);
    else node.append(inlineNode(part, ctx, links));
  }

  return node;
}

function inlineNode(part, ctx, links) {
  switch (part.type) {
    case "br":
      return el("br");
    case "code":
      return codePart(part, ctx);
    case "link":
    case "ref":
      return appendInline(
        linkHolder(part, ctx, links),
        part.parts,
        { ...ctx, files: false },
        false,
      );
    case "image":
      return imageNode(part, ctx, () => imageLabel(part, ctx, links));
    case "footnote":
      return footnoteRef(part, ctx, links);
    default:
      // Safe inline formatting tags (`strong`, `em`, `del`, `u`, `ins`, `mark`, `sub`, `sup`,
      // `kbd`): their type is their HTML element name.
      return appendInline(el(part.type), part.parts, ctx, links);
  }
}

function codePart(part, ctx) {
  const code = seenCode("code", "", part.text);
  // A name alone (`main`, `test`) is a word of the text far more often than a file.
  const file = ctx.files && /[./]/.test(part.text) ? fileNamed(part.text, ctx.basePath) : null;
  if (!file) return code;

  const button = fileButton(file);
  button.append(code);

  return button;
}

// The element a link's label goes in: the link, a button, or a plain span.
function linkHolder(part, ctx, links) {
  if (part.type === "link") {
    if (!links) return el("span", "md-ref");

    const link = el("a", "md-link");
    link.href = part.href;
    link.rel = "noopener noreferrer";
    link.title = part.href;

    return link;
  }

  // An in-document `#anchor` link in document mode scrolls to the matching heading.
  if (links && ctx.isDocument && part.href.startsWith("#") && part.href.length > 1) {
    return anchorButton(part.href, ctx);
  }

  // A file of the repository opens in the code pane. An address the window does not open
  // (`http://`, `javascript:`, a path that is no file here) is its label.
  const file = ctx.files ? fileNamed(part.href, ctx.basePath, { link: true }) : null;
  if (file) return fileButton(file);

  const label = el("span", "md-ref");
  if (part.href) label.title = part.href;

  return label;
}
