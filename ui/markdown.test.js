import assert from "node:assert/strict";
import test from "node:test";

import { setFileLinks } from "./markdown-links.js";
import { fillInlineMarkdown, fillMarkdown } from "./markdown-view.js";
import { markdownBlocks } from "./markdown.js";
import { inline, inlinePlainText } from "./markdown-inline.js";
import { stableMarkdownBoundary } from "./markdown-stream.js";
import {
  fileIndex,
  fileTarget,
  headingSlug,
  isMarkdownPath,
  resolveRelativePath,
} from "./markdown-targets.js";

const text = (value) => ({ type: "text", text: value });
const paragraph = (...parts) => ({ type: "paragraph", inline: parts });
const types = (blocks) => blocks.map((block) => block.type);
// What `parts` say with their marks taken away.
const plainText = (parts) =>
  parts.map((part) => (part.type === "br" ? " " : (part.text ?? plainText(part.parts)))).join("");

test("markdown blocks: paragraphs, lists, headings and fenced code", () => {
  const blocks = markdownBlocks(
    "## Done\n\n- **N3**: `divide` returns *Option*.\n- N4 too\n\n1. first\n2. second\n\n" +
      "Text\n  wraps.  \n\n```rust\nlet x = a * b; // **not bold**\n```",
  );
  assert.deepEqual(types(blocks), ["heading", "list", "list", "paragraph", "code"]);
  assert.deepEqual(blocks[1].items[0], {
    task: null,
    blocks: [
      paragraph(
        { type: "strong", parts: [text("N3")] },
        text(": "),
        { type: "code", text: "divide" },
        text(" returns "),
        { type: "em", parts: [text("Option")] },
        text("."),
      ),
    ],
  });
  assert.equal(blocks[1].ordered, false);
  assert.equal(blocks[1].loose, false);
  assert.equal(blocks[2].ordered, true);
  assert.equal(blocks[2].start, 1);
  assert.equal(blocks[2].items.length, 2);
  assert.deepEqual(blocks[3].inline, [text("Text\nwraps.")], "a line's own indent is dropped");
  assert.equal(blocks[4].text, "let x = a * b; // **not bold**", "code is never parsed");
});

test("a numbered step keeps its code and its bullets, and the numbers carry on", () => {
  const blocks = markdownBlocks(
    "1. Run it:\n   ```sh\n   cargo test\n   ```\n   - fast\n   - quiet\n2. Read\nthe output\n" +
      "3. Done\n\nThen:\n\n4. Ship",
  );
  assert.deepEqual(types(blocks), ["list", "paragraph", "list"]);
  const [first, second, third] = blocks[0].items;
  assert.deepEqual(types(first.blocks), ["paragraph", "code", "list"]);
  assert.equal(first.blocks[1].text, "cargo test", "the item's indent is not the code's");
  assert.equal(first.blocks[2].ordered, false);
  assert.equal(first.blocks[2].items.length, 2);
  assert.deepEqual(second.blocks, [paragraph(text("Read\nthe output"))], "a line carried on");
  assert.deepEqual(third.blocks, [paragraph(text("Done"))]);
  assert.equal(blocks[2].start, 4, "a list split by a paragraph starts where it says");
});

test("lists: nesting by any indent, loose items, tasks, and what is no list", () => {
  const nested = markdownBlocks("- top\n  - nested\n    - deeper\n- next")[0];
  assert.equal(nested.items.length, 2);
  assert.equal(nested.items[0].blocks[1].items[0].blocks[1].items.length, 1);

  const loose = markdownBlocks("1. one\n\n   more of one\n\n2. two")[0];
  assert.equal(loose.loose, true);
  assert.deepEqual(types(loose.items[0].blocks), ["paragraph", "paragraph"]);

  const tasks = markdownBlocks("- [ ] open\n- [x] done\n- plain")[0];
  assert.deepEqual(
    tasks.items.map((item) => item.task),
    [false, true, null],
  );
  assert.deepEqual(tasks.items[1].blocks, [paragraph(text("done"))]);

  assert.deepEqual(types(markdownBlocks("It was\n1986. A good year.")), ["paragraph"]);
  assert.deepEqual(types(markdownBlocks("Steps:\n1. first")), ["paragraph", "list"]);
  assert.deepEqual(types(markdownBlocks("* * *\n- - -\n***")), ["hr", "hr", "hr"]);
  assert.deepEqual(types(markdownBlocks("- a\n\n1. b")), ["list", "list"]);
});

test("inline marks: code first, and unclosed or in-word marks stay text", () => {
  assert.deepEqual(inline("`a **b**` **c**"), [
    { type: "code", text: "a **b**" },
    text(" "),
    { type: "strong", parts: [text("c")] },
  ]);
  const plain = "2 * 3 and 2*3*4 and snake_case_name and __init__ and **open";
  assert.deepEqual(inline(plain), [text(plain)]);
  assert.deepEqual(
    inline("a my_var_ b"),
    [text("a my_var_ b")],
    "a mark that starts inside a word is text",
  );
  assert.deepEqual(inline("<b>bold</b> and <script>alert(1)</script>"), [
    { type: "strong", parts: [text("bold")] },
    text(" and <script>alert(1)</script>"),
  ]);
  assert.deepEqual(inline("`` a`b `` and ```"), [{ type: "code", text: "a`b" }, text(" and ```")]);
});

test("inline marks nest: code and links in bold, bold in italic", () => {
  assert.deepEqual(inline("**`run.js`: [docs](https://example.com)**"), [
    {
      type: "strong",
      parts: [
        { type: "code", text: "run.js" },
        text(": "),
        { type: "link", href: "https://example.com", parts: [text("docs")] },
      ],
    },
  ]);
  assert.deepEqual(inline("*a **b** c* and ***both*** and ~~no `x`~~"), [
    { type: "em", parts: [text("a "), { type: "strong", parts: [text("b")] }, text(" c")] },
    text(" and "),
    { type: "strong", parts: [{ type: "em", parts: [text("both")] }] },
    text(" and "),
    { type: "del", parts: [text("no "), { type: "code", text: "x" }] },
  ]);
  assert.deepEqual(inline("这是**粗体**文字"), [
    text("这是"),
    { type: "strong", parts: [text("粗体")] },
    text("文字"),
  ]);
});

test("links: only https addresses are followed, and the rest show their label", () => {
  assert.deepEqual(
    inline(
      "See [wiki](https://en.wikipedia.org/wiki/Rust_(lang)), ![shot](https://example.com/a.png), [http](http://example.com), [`f.rs:3`](src/f.rs#L3) and [bad](javascript:alert(1))",
    ),
    [
      text("See "),
      { type: "link", href: "https://en.wikipedia.org/wiki/Rust_(lang)", parts: [text("wiki")] },
      text(", "),
      { type: "link", href: "https://example.com/a.png", parts: [text("shot")] },
      text(", "),
      { type: "ref", href: "http://example.com", parts: [text("http")] },
      text(", "),
      { type: "ref", href: "src/f.rs#L3", parts: [{ type: "code", text: "f.rs:3" }] },
      text(" and "),
      { type: "ref", href: "javascript:alert(1)", parts: [text("bad")] },
    ],
  );
  const bare = (href) => ({ type: "link", href, parts: [text(href)] });
  assert.deepEqual(
    inline("Read https://example.com/a_(b). Or <https://example.com/c>, (https://d.io)"),
    [
      text("Read "),
      bare("https://example.com/a_(b)"),
      text(". Or "),
      bare("https://example.com/c"),
      text(", ("),
      bare("https://d.io"),
      text(")"),
    ],
  );
  assert.deepEqual(inline("xhttps://a.io [not a link] [nor](this one)"), [
    text("xhttps://a.io [not a link] [nor](this one)"),
  ]);
});

test("escapes, entities, breaks and comments", () => {
  assert.deepEqual(inline("\\*not\\* \\`code\\` C:\\dir"), [text("*not* `code` C:\\dir")]);
  assert.deepEqual(inline("a &amp; b &lt;T&gt; &#8594; &#x2014; &bogus; &"), [
    text("a & b <T> → — &bogus; &"),
  ]);
  assert.deepEqual(inline("one<br>two<BR />three"), [
    text("one"),
    { type: "br" },
    text("two"),
    { type: "br" },
    text("three"),
  ]);
  assert.deepEqual(inline("seen <!-- hidden --> too <!-- open"), [text("seen  too ")]);
  assert.deepEqual(
    markdownBlocks("<!-- a template's\n\n# hidden heading\n-->\nShown\n\n<!-- one --> also"),
    [paragraph(text("Shown")), paragraph(text("also"))],
  );
  assert.deepEqual(markdownBlocks("Shown\n\n<!-- still streaming\n\nnot shown"), [
    paragraph(text("Shown")),
  ]);
  assert.equal(plainText(inline("**`a`** [b](https://c.d)<br>e")), "a b e");
});

test("a link or a mark not yet closed, as a reply streams it, is read in no time", () => {
  // The URL's pattern once backtracked without end on this: 26 characters took 200 ms, and
  // each two more four times as long.
  const open = `see [docs](https://example.com/${"a".repeat(200)} and more`;
  const before = performance.now();
  assert.equal(plainText(inline(open)), open);
  const href = `https://example.com/${"a".repeat(200)}_(x)`;
  assert.deepEqual(inline(`[docs](${href})`), [{ type: "link", href, parts: [text("docs")] }]);
  // Marks nothing closes are each looked for once, not once for every one of them.
  for (const mark of ["*a ", "**a ", "~~a ", "[a](https://b ", "[a ", "[a [b] ", "_a "]) {
    const long = mark.repeat(20000);
    assert.equal(plainText(inline(long)), long);
  }

  markdownBlocks("> ".repeat(5000) + "deep");
  markdownBlocks(Array.from({ length: 400 }, (_, depth) => `${" ".repeat(depth)}- x`).join("\n"));
  assert.ok(performance.now() - before < 2000, "unclosed marks must not hang the page");
});

test("markdown blocks: heading levels, code lang, blockquotes, and rules", () => {
  const blocks = markdownBlocks(
    "## Why it matters ##\n\n> quoted note\n> line two\nand three\n\n---\n\n```sh title=x\necho hi\n```",
  );
  assert.deepEqual(types(blocks), ["heading", "quote", "hr", "code"]);
  assert.equal(blocks[0].level, 2);
  assert.deepEqual(blocks[0].inline, [text("Why it matters")]);
  assert.deepEqual(blocks[1].blocks, [paragraph(text("quoted note\nline two\nand three"))]);
  assert.equal(blocks[3].lang, "sh");
  assert.deepEqual(types(markdownBlocks("#hashtag and ```inline```")), ["paragraph"]);
});

test("a quote holds blocks of its own", () => {
  const [quote] = markdownBlocks("> Before:\n>\n> - one\n> - two\n>\n> ```js\n> a > b\n> ```");
  assert.deepEqual(types(quote.blocks), ["paragraph", "list", "code"]);
  assert.equal(quote.blocks[2].text, "a > b");
});

test("markdown blocks: GFM tables with alignment, inline code pipes, escapes, and <br>", () => {
  const blocks = markdownBlocks(
    "| File | Change | Lines |\n" +
      "| :--- | :---: | ---: |\n" +
      "| `a\\|b` | **Added** `x \\| y`<br>line 2 | ~~10~~ 12 |\n" +
      "| `ui/run.js` | Updated | 42 |",
  );
  assert.equal(blocks.length, 1);
  assert.equal(blocks[0].type, "table");
  assert.deepEqual(blocks[0].align, ["left", "center", "right"]);
  assert.equal(blocks[0].header.length, 3);
  assert.equal(blocks[0].rows.length, 2);
  assert.deepEqual(blocks[0].rows[0][0], [{ type: "code", text: "a\\|b" }]);
  assert.deepEqual(blocks[0].rows[0][1], [
    { type: "strong", parts: [text("Added")] },
    text(" "),
    { type: "code", text: "x \\| y" },
    { type: "br" },
    text("line 2"),
  ]);
  assert.deepEqual(blocks[0].rows[0][2], [{ type: "del", parts: [text("10")] }, text(" 12")]);
});

test("markdown blocks: GitHub alerts, <details>, and tilde fences", () => {
  const blocks = markdownBlocks(
    "> [!WARNING]\n> Watch out for **races**.\n\n" +
      "> [!INFO]\n> Extra context here.\n\n" +
      "<details>\n<summary>Metrics</summary>\n\n| K | V |\n| - | - |\n| a | 1 |\n\n</details>\n\n" +
      "~~~mermaid\nflowchart LR\n  A --> B\n~~~",
  );
  assert.deepEqual(types(blocks), ["quote", "quote", "details", "code"]);
  assert.equal(blocks[0].alert, "warning");
  assert.deepEqual(types(blocks[0].blocks), ["paragraph"]);
  assert.equal(blocks[1].alert, "info");
  assert.deepEqual(types(blocks[1].blocks), ["paragraph"]);
  assert.equal(blocks[2].open, false);
  assert.deepEqual(blocks[2].summary, [text("Metrics")]);
  assert.equal(blocks[2].blocks[0].type, "table");
  assert.equal(blocks[3].lang, "mermaid");
  assert.equal(blocks[3].text, "flowchart LR\n  A --> B");
});

test("markdown blocks: <details> ignores </details> inside fenced code blocks", () => {
  const blocks = markdownBlocks(
    "<details>\n<summary>\nHTML sample\n</summary>\n\n```html\n</details>\n```\n\n</details>",
  );
  assert.equal(blocks.length, 1);
  assert.equal(blocks[0].type, "details");
  assert.deepEqual(blocks[0].summary, [text("HTML sample")]);
  assert.equal(blocks[0].blocks[0].type, "code");
  assert.equal(blocks[0].blocks[0].text, "</details>");
});

test("stableMarkdownBoundary does not split what later text can still change", () => {
  assert.equal(stableMarkdownBoundary("1. first\n\n2"), 0);
  assert.equal(stableMarkdownBoundary("1. first\n\n2. second\n"), 0);
  assert.equal(stableMarkdownBoundary("1. first\n\n2) second\n"), 0);
  assert.equal(stableMarkdownBoundary("1. first\n\n   more of it\n"), 0, "an item's own text");
  assert.equal(
    stableMarkdownBoundary("<details>\n<summary>More</summary>\n\nBody\n\nStill inside\n"),
    0,
  );
  assert.equal(stableMarkdownBoundary("<!-- open\n\nStill a comment\n"), 0);
  const settled = "Intro\n\nSecond paragraph\n\nPartial";
  assert.equal(settled.slice(0, stableMarkdownBoundary(settled)), "Intro\n\n");
});

test("a place in a file as agents write it, and the file of the repository it names", () => {
  assert.deepEqual(fileTarget("src/a.rs"), { path: "src/a.rs", line: null });
  for (const written of ["src/a.rs:12", "src/a.rs:12-20", "src/a.rs:12:5", "src/a.rs#L12-L20"]) {
    assert.deepEqual(fileTarget(written), { path: "src/a.rs", line: 12 }, written);
  }

  for (const written of ["https://a.io", "mailto:a@b.io", "#top", "two words.rs", "a.rs:x", ""]) {
    assert.equal(fileTarget(written), null, written);
  }

  // A link's address may hold a space; a line break still ends it.
  assert.deepEqual(fileTarget("my notes.md:4", { spaces: true }), { path: "my notes.md", line: 4 });
  assert.equal(fileTarget("my\nnotes.md", { spaces: true }), null);

  const named = fileIndex(["ui/a.js", "src/a.js", "ui/dialog-parts.js", "Makefile"], "/repo");
  assert.equal(named("ui/a.js"), "ui/a.js");
  assert.equal(named("./ui/a.js"), "ui/a.js");
  assert.equal(named("/repo/src/a.js"), "src/a.js", "the repository's own folder is taken off");
  assert.equal(named("dialog-parts.js"), "ui/dialog-parts.js", "the one file that ends so");
  assert.equal(named("a.js"), null, "two files end so");
  assert.equal(named("parts.js"), null, "a whole name, not the end of one");
  assert.equal(named("/etc/passwd"), null);
  assert.equal(named("../ui/a.js"), null);
});

// ---- Drawing -------------------------------------------------------------------------------

class FakeNode {
  constructor(tag, textContent = "") {
    this.tag = tag;
    this.textContent = textContent;
    this.className = "";
    this.attrs = {};
    this.style = {};
    this.childNodes = [];
    this.parentNode = null;
  }
  setAttribute(name, value) {
    this.attrs[name] = String(value);
  }
  // As the DOM's: whether it is under a node of the page (`onPage`), which a node removed,
  // or replaced as its view was drawn again, no longer is.
  get isConnected() {
    let top = this;
    while (top.parentNode) top = top.parentNode;
    return top.onPage === true;
  }
  addEventListener(type, listener) {
    (this.listeners ??= {})[type] = listener;
  }
  append(...nodes) {
    for (const n of nodes) {
      const node = typeof n === "string" ? new FakeNode("#text", n) : n;
      node.parentNode = this;
      this.childNodes.push(node);
    }
  }
  replaceChildren(...nodes) {
    for (const c of this.childNodes) c.parentNode = null;
    this.childNodes = [];
    this.append(...nodes);
  }
  replaceWith(node) {
    const siblings = this.parentNode.childNodes;
    siblings[siblings.indexOf(this)] = node;
    node.parentNode = this.parentNode;
    this.parentNode = null;
  }
  remove() {
    if (!this.parentNode) return;

    const idx = this.parentNode.childNodes.indexOf(this);
    if (idx >= 0) this.parentNode.childNodes.splice(idx, 1);
    this.parentNode = null;
  }
}

const serialize = (node) =>
  node.tag === "#text"
    ? node.textContent
    : {
        tag: node.tag,
        cls: node.className,
        attrs: node.attrs,
        href: node.href,
        text: node.childNodes.length ? undefined : node.textContent,
        children: node.childNodes.length ? node.childNodes.map(serialize) : undefined,
      };

// A node as nested tags and text: `ul(li(a strong(b)))`.
const outline = (node) =>
  node.tag === "#text"
    ? node.textContent
    : `${node.tag}${node.className ? `.${node.className.replaceAll(" ", ".")}` : ""}(${
        node.childNodes.length ? node.childNodes.map(outline).join("") : node.textContent
      })`;

function withDocument(run) {
  const previous = globalThis.document;
  globalThis.document = { createElement: (tag) => new FakeNode(tag) };
  try {
    run();
  } finally {
    globalThis.document = previous;
  }
}

test("fillMarkdown chunked streaming matches a single full render", () =>
  withDocument(() => {
    const whole =
      "Intro paragraph.\n\n1. First item\n\n   ```sh\n   ls\n   ```\n\n2. Second item\n\n" +
      "3) Third item\n\n<details>\n<summary>Notes</summary>\n\nLine A\n\nLine B\n</details>\n\n" +
      "> quoted\n\n<!-- a comment\n\nover a blank line -->\n\n- a\n\n  under a\n\nDone **now**.";
    const full = new FakeNode("div");
    fillMarkdown(full, whole);
    for (const size of [1, 7, 23]) {
      const streamed = new FakeNode("div");
      for (let end = size; end < whole.length + size; end += size) {
        fillMarkdown(streamed, whole.slice(0, end));
      }
      assert.deepEqual(serialize(streamed), serialize(full), `in chunks of ${size}`);
    }
  }));

test("fillMarkdown draws nested lists, tasks, quotes and code as elements", () =>
  withDocument(() => {
    const view = new FakeNode("div");
    fillMarkdown(
      view,
      "# Title\n\n3. **Bold `code`**\n   - [x] done\n\n> [!TIP]\n> Try [it](https://a.io)\n\n" +
        "```diff\n--- a/f\n-old\n+new\n```\n\n[`f.rs`](src/f.rs)",
    );
    assert.deepEqual(view.childNodes.map(outline), [
      "h2(Title)",
      "ol(li(strong(Bold code(code))ul(li.md-task.checked(span.md-task-box(✓)div.md-task-body(done)))))",
      "blockquote.md-quote.md-alert.md-alert-tip(div.md-alert-title(Tip)p(Try a.md-link(it)))",
      "div.md-code-wrap.md-code-named(div.md-code-bar(span.md-code-lang(diff)button.button.small.md-code-copy(Copy))" +
        "pre.run-code(--- a/f\nspan.md-diff-del(-old)\nspan.md-diff-add(+new)))",
      "p(span.md-ref(code(f.rs)))",
    ]);
    assert.equal(view.childNodes[1].attrs.start, "3");
    const link = view.childNodes[2].childNodes[1].childNodes[1];
    assert.equal(link.href, "https://a.io");
    assert.equal(view.childNodes[4].childNodes[0].href, undefined, "a path is not followed");
  }));

test("fillInlineMarkdown draws one line's marks and no blocks", () =>
  withDocument(() => {
    const row = new FakeNode("div");
    fillInlineMarkdown(row, "# use `Option` **here**");
    assert.equal(outline(row), "div.md-inline(# use code(Option) strong(here))");
    fillInlineMarkdown(row, "plain");
    assert.equal(outline(row), "div.md-inline(plain)");
  }));

test("a file of the repository named in the text is a button that opens it", () =>
  withDocument(() => {
    const opened = [];
    const named = fileIndex(["src/math.rs", "ui/run.js"]);
    setFileLinks({ resolve: named, open: (path, line) => opened.push([path, line]) });
    try {
      const view = new FakeNode("div");
      fillMarkdown(
        view,
        "See [the fix](src/math.rs#L12), `run.js:40`, `gone.rs`, `src` and [docs](docs/x.md).",
      );
      assert.equal(
        outline(view.childNodes[0]),
        "p(See button.md-file(the fix), button.md-file(code(run.js:40)), code(gone.rs), " +
          "code(src) and span.md-ref(docs).)",
      );
      const [, link, , code] = view.childNodes[0].childNodes;
      assert.equal(link.title, "Open src/math.rs at line 12");
      link.listeners.click();
      code.listeners.click();
      assert.deepEqual(opened, [
        ["src/math.rs", 12],
        ["ui/run.js", 40],
      ]);
    } finally {
      setFileLinks(null);
    }
  }));

test("a reply's file written from here or from the repository's root is a button too", () =>
  withDocument(() => {
    const opened = [];
    const named = fileIndex(["src/math.rs", "docs/math.rs"], "/Users/me/repo");
    setFileLinks({ resolve: named, open: (path, line) => opened.push([path, line]) });
    try {
      const view = new FakeNode("div");
      fillMarkdown(
        view,
        "See `./src/math.rs`, `/Users/me/repo/src/math.rs:3`, [x](./src/math.rs) and `/etc/math.rs`.",
      );
      assert.equal(
        outline(view.childNodes[0]),
        "p(See button.md-file(code(./src/math.rs)), " +
          "button.md-file(code(/Users/me/repo/src/math.rs:3)), button.md-file(x) and " +
          "code(/etc/math.rs).)",
      );
      for (const index of [1, 3, 5]) view.childNodes[0].childNodes[index].listeners.click();
      assert.deepEqual(opened, [
        ["src/math.rs", null],
        ["src/math.rs", 3],
        ["src/math.rs", null],
      ]);

      // In a file, a path from the root opens its file, and one from here only a file there.
      const page = new FakeNode("div");
      fillMarkdown(page, "[abs](/Users/me/repo/src/math.rs) and [gone](./src/math.rs).", {
        document: true,
        basePath: "docs/guide.md",
      });
      assert.equal(outline(page.childNodes[0]), "p(button.md-file(abs) and span.md-ref(gone).)");
    } finally {
      setFileLinks(null);
    }
  }));

test("a link to a file with a space or an encoded character in its name is a button", () =>
  withDocument(() => {
    const opened = [];
    setFileLinks({
      resolve: fileIndex(["README.md", "docs/new file ü.md", "docs/notes with spaces & ü.md"]),
      open: (path, line) => opened.push([path, line]),
    });
    try {
      const view = new FakeNode("div");
      fillMarkdown(
        view,
        "[a](docs/new%20file%20%C3%BC.md) [b](<docs/notes with spaces & ü.md>) " +
          "[c](docs/new%20file%20%C3%BC.md#L2) [d](docs/missing%20file.md) [e](%E0%A4%A.md) " +
          "[f](docs/new%20file%20%C3%BC.md%3A2) `docs/new file ü.md`",
        { document: true, basePath: "README.md" },
      );
      assert.equal(
        outline(view.childNodes[0]),
        "p(button.md-file(a) button.md-file(b) button.md-file(c) span.md-ref(d) " +
          "span.md-ref(e) span.md-ref(f) code(docs/new file ü.md))",
      );
      for (const index of [0, 2, 4]) view.childNodes[0].childNodes[index].listeners.click();
      assert.deepEqual(opened, [
        ["docs/new file ü.md", null],
        ["docs/notes with spaces & ü.md", null],
        ["docs/new file ü.md", 2],
      ]);
    } finally {
      setFileLinks(null);
    }
  }));

test("a list drawn again as it streams keeps the code blocks it already held", () =>
  withDocument(() => {
    const view = new FakeNode("div");
    const codeOf = () => view.childNodes[0].childNodes[0].childNodes.at(-1);
    fillMarkdown(view, "1. Run:\n   ```sh\n   ls\n   ```\n2. Th");
    const code = codeOf();
    assert.equal(code.className, "md-code-wrap md-code-named");
    fillMarkdown(view, "1. Run:\n   ```sh\n   ls\n   ```\n2. Then read");
    assert.equal(codeOf(), code, "the list is new, its code block is not");
    fillMarkdown(view, "1. Run:\n   ```sh\n   ls -l\n   ```\n2. Then read");
    assert.notEqual(codeOf(), code, "other code is another block");
  }));

test("a code block is colored once it has settled, and at once the next time", async () => {
  const asked = [];
  const previous = { fetch: globalThis.fetch, document: globalThis.document };
  globalThis.document = { createElement: (tag) => new FakeNode(tag) };
  globalThis.fetch = async (route, { body }) => {
    asked.push(`${route} ${body}`);
    return {
      ok: true,
      json: async () => ({
        lines: [
          [
            ["k", "fn"],
            ["", " a"],
          ],
        ],
      }),
    };
  };
  try {
    const first = new FakeNode("div");
    const second = new FakeNode("div");
    first.onPage = true;
    second.onPage = true;
    fillMarkdown(first, "```rust\nfn a\n```\n\n```\nplain\n```\n\n```text\nplain\n```");
    fillMarkdown(second, "```rust\nfn a\n```");
    const pre = (view) => view.childNodes[0].childNodes[1];
    assert.equal(outline(pre(first)), "pre.run-code(fn a)", "plain until it settles");
    // A busy machine runs the timer late: waited for by what it does, not by the clock alone.
    const late = performance.now() + 10_000;
    do await new Promise((resolve) => setTimeout(resolve, 50));
    while (outline(pre(second)) === "pre.run-code(fn a)" && performance.now() < late);
    assert.deepEqual(asked, ['api/highlight {"language":"rust","text":"fn a"}'], "asked once");
    assert.equal(outline(pre(first)), "pre.run-code(span.k(fn) a)");
    assert.equal(outline(pre(second)), "pre.run-code(span.k(fn) a)");

    // A block drawn and replaced before it settled (a reply still streaming) is not asked for.
    const streaming = new FakeNode("div");
    streaming.onPage = true;
    fillMarkdown(streaming, "```go\nfunc");
    fillMarkdown(streaming, "```go\nfunc a() {}\n```");
    fillMarkdown(streaming, "done");
    await new Promise((resolve) => setTimeout(resolve, 400));
    assert.equal(asked.length, 1);
    const again = new FakeNode("div");
    fillMarkdown(again, "```rust\nfn a\n```");
    assert.equal(outline(pre(again)), "pre.run-code(span.k(fn) a)", "no wait, no request");
    assert.equal(asked.length, 1);
  } finally {
    globalThis.fetch = previous.fetch;
    globalThis.document = previous.document;
  }
});

test("review of PR #143: indented code, empty items, what follows an item's code", () => {
  // Four spaces with no paragraph above: code, its own indentation kept.
  assert.deepEqual(
    markdownBlocks("Example:\n\n    def f():\n        return 1\n\n    f()\n\nDone"),
    [
      paragraph(text("Example:")),
      { type: "code", lang: "", text: "def f():\n    return 1\n\nf()" },
      paragraph(text("Done")),
    ],
  );
  assert.deepEqual(markdownBlocks("a line\n    carried on"), [
    paragraph(text("a line\ncarried on")),
  ]);
  assert.deepEqual(types(markdownBlocks("    - an item, indented")), ["list"]);

  // A marker whose text is yet to come is an item, not a line of the one above.
  const streaming = markdownBlocks("1. one\n2.")[0];
  assert.equal(streaming.items.length, 2);
  assert.deepEqual(streaming.items[1].blocks, []);
  assert.equal(markdownBlocks("- a\n- \n- b")[0].items.length, 3);
  assert.deepEqual(types(markdownBlocks("It was in\n2024.")), ["paragraph"]);
  assert.deepEqual(markdownBlocks("- released in\n2024.")[0].items[0].blocks, [
    paragraph(text("released in\n2024.")),
  ]);

  // A line after an item's code block is not the item's: the list ends there.
  const blocks = markdownBlocks("1. Run it:\n   ```sh\n   cargo test\n   ```\nThen read.");
  assert.deepEqual(types(blocks), ["list", "paragraph"]);
  assert.equal(blocks[0].loose, false);
});

test("review of PR #143: an address before many brackets is read in no time", () => {
  const before = performance.now();
  const parts = inline(`https://a.io/x_(y)${")".repeat(50000)}`);
  assert.equal(parts[0].href, "https://a.io/x_(y)");
  assert.ok(performance.now() - before < 1000);
});

test("review of PR #143: a link's label holds no button, and other repositories no files", () =>
  withDocument(() => {
    setFileLinks({ resolve: fileIndex(["src/math.rs"]), open() {} });
    try {
      const view = new FakeNode("div");
      const text =
        "[`src/math.rs:12`](src/math.rs#L12) and [`src/math.rs`](https://a.io) and `src/math.rs`";
      fillMarkdown(view, text);
      assert.equal(
        outline(view.childNodes[0]),
        "p(button.md-file(code(src/math.rs:12)) and a.md-link(code(src/math.rs)) and " +
          "button.md-file(code(src/math.rs)))",
      );
      const hub = new FakeNode("div");
      fillMarkdown(hub, text, { files: false });
      assert.equal(
        outline(hub.childNodes[0]),
        "p(span.md-ref(code(src/math.rs:12)) and a.md-link(code(src/math.rs)) and code(src/math.rs))",
      );

      // The repository's files changed: the same text is drawn again, for the files there are.
      setFileLinks({ resolve: () => null, open() {} });
      fillMarkdown(view, text);
      assert.equal(
        outline(view.childNodes[0]),
        "p(span.md-ref(code(src/math.rs:12)) and a.md-link(code(src/math.rs)) and code(src/math.rs))",
      );
    } finally {
      setFileLinks(null);
    }
  }));

test("review of PR #143: in a diff, a removed line that starts with dashes is a removed line", () =>
  withDocument(() => {
    const view = new FakeNode("div");
    fillMarkdown(
      view,
      "```diff\n--- a/q.sql\n+++ b/q.sql\n@@ -1 +1 @@\n--- old index\n+++ new\n same\n```",
    );
    assert.equal(
      outline(view.childNodes[0].childNodes[1]),
      "pre.run-code(--- a/q.sql\n+++ b/q.sql\nspan.md-diff-hunk(@@ -1 +1 @@)\n" +
        "span.md-diff-del(--- old index)\nspan.md-diff-add(+++ new)\n same)",
    );
  }));

test("safe HTML inline & block elements parse cleanly while dangerous tags and generics stay text", () => {
  assert.deepEqual(
    inline(
      'Press <kbd>⌘K</kbd>, see <a href="https://example.com">docs</a>, <code>src/a.rs</code>, ' +
        "<em>hi</em>, <mark>note</mark>, H<sub>2</sub>O, x<sup>2</sup>, " +
        '<img src="https://example.com/a.png" alt="diagram" />, ' +
        'Vec<String>, <a href="javascript:alert(1)">bad</a>',
    ),
    [
      text("Press "),
      { type: "kbd", parts: [text("⌘K")] },
      text(", see "),
      { type: "link", href: "https://example.com", parts: [text("docs")] },
      text(", "),
      { type: "code", text: "src/a.rs" },
      text(", "),
      { type: "em", parts: [text("hi")] },
      text(", "),
      { type: "mark", parts: [text("note")] },
      text(", H"),
      { type: "sub", parts: [text("2")] },
      text("O, x"),
      { type: "sup", parts: [text("2")] },
      text(", "),
      { type: "link", href: "https://example.com/a.png", parts: [text("diagram")] },
      text(", Vec<String>, "),
      { type: "ref", href: "javascript:alert(1)", parts: [text("bad")] },
    ],
  );

  const blocks = markdownBlocks(
    "<h2>Overview</h2>\n" +
      '<p align="center"><strong>Centered</strong> text</p>\n' +
      "<hr/>\n" +
      '<pre><code class="language-rust">let x = &lt;u8&gt;;</code></pre>\n' +
      "<ul><li>first</li><li>second</li></ul>\n" +
      '<table><tr><th>K</th><th align="right">V</th></tr><tr><td>a</td><td>1</td></tr></table>\n' +
      "<blockquote><p>Quoted</p></blockquote>",
  );
  assert.deepEqual(types(blocks), ["heading", "paragraph", "hr", "code", "list", "table", "quote"]);
  assert.equal(blocks[0].level, 2);
  assert.equal(blocks[3].lang, "rust");
  assert.equal(blocks[3].text, "let x = <u8>;");
  assert.equal(blocks[4].items.length, 2);
  assert.deepEqual(blocks[5].align, [null, "right"]);
  assert.equal(blocks[5].rows.length, 1);
});

test("inline caps deep HTML recursion, avoids nested links, and boundary respects HTML blocks", () => {
  // Deeply nested inline HTML must not overflow the call stack.
  const deep = "<b>".repeat(200) + "leaf" + "</b>".repeat(200);
  const deepParts = inline(deep);
  assert.ok(deepParts.length > 0);

  // Empty <a> and URLs inside <a> labels must not produce nested link nodes.
  const emptyA = inline('<a href="https://example.com"></a>');
  assert.deepEqual(emptyA, [
    {
      type: "link",
      href: "https://example.com",
      parts: [{ type: "text", text: "https://example.com" }],
    },
  ]);
  const nestedUrl = inline('<a href="https://a.com">see https://b.com</a>');
  assert.equal(nestedUrl.length, 1);
  assert.equal(nestedUrl[0].type, "link");
  assert.ok(nestedUrl[0].parts.every((p) => p.type !== "link"));

  // Multi-line HTML container with a blank line must not yield a streaming boundary inside it.
  const midHtml = "<blockquote>\n<p>One</p>\n\n<p>Two</p>\n</blockquote>\n\nAfter\n";
  const boundary = stableMarkdownBoundary(midHtml);
  assert.ok(boundary >= midHtml.indexOf("</blockquote>"), `boundary was ${boundary}`);

  // Sibling HTML blocks on one line parse in sequence without looping or dropping trailing tags.
  const sameLine = markdownBlocks(
    "<h3>Details</h3><table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td><b>2</b></td></tr></table><script>window.__xss=1</script>",
  );
  assert.deepEqual(types(sameLine), ["heading", "table", "paragraph"]);
  assert.equal(sameLine[0].level, 3);
  assert.equal(sameLine[1].rows.length, 1);

  const manyHeadings = markdownBlocks("<h3>x</h3>".repeat(15));
  assert.equal(manyHeadings.length, 15);
  assert.ok(manyHeadings.every((b) => b.type === "heading" && b.level === 3));

  // Self-closing nested tag does not break outer HTML container balancing, and <figure>
  // participates in streaming boundaries.
  const selfClosing = markdownBlocks("<div><div />hello</div>");
  assert.equal(selfClosing.length, 1);
  const midFigure = "<figure>\n<p>One</p>\n\n<p>Two</p>\n</figure>\n\nAfter\n";
  assert.ok(stableMarkdownBoundary(midFigure) >= midFigure.indexOf("</figure>"));

  // An earlier unclosed block tag must not suppress a later balanced block of the same tag.
  const laterBalanced = markdownBlocks('<div>stray\n\n<div align="center">\n\n**ok**\n\n</div>');
  assert.equal(laterBalanced.length, 2);
  assert.deepEqual(laterBalanced[1].inline, [
    { type: "strong", parts: [{ type: "text", text: "ok" }] },
  ]);
});

test("markdown document helpers: path detection, heading slugs, and relative paths", () => {
  assert.equal(isMarkdownPath("README.md"), true);
  assert.equal(isMarkdownPath("docs/GUIDE.MD"), true);
  assert.equal(isMarkdownPath("notes.markdown"), true);
  assert.equal(isMarkdownPath("src/main.rs"), false);
  assert.equal(isMarkdownPath("README"), false);
  assert.equal(isMarkdownPath(null), false);

  assert.equal(inlinePlainText(inline("Hello **world** `code`<br>here")), "Hello world code here");

  const seen = new Map();
  assert.equal(headingSlug("Getting Started (v2)!", seen), "getting-started-v2");
  assert.equal(headingSlug("Overview", seen), "overview");
  assert.equal(headingSlug("Overview", seen), "overview-1");
  assert.equal(headingSlug("Overview", seen), "overview-2");

  // Avoid colliding with a literal heading whose slug already took `-1`.
  const collide = new Map();
  assert.equal(headingSlug("Setup 1", collide), "setup-1");
  assert.equal(headingSlug("Setup", collide), "setup");
  assert.equal(headingSlug("Setup", collide), "setup-2");

  assert.equal(resolveRelativePath("docs/guide.md", "./sibling.md"), "docs/sibling.md");
  assert.equal(resolveRelativePath("docs/guide.md", "../README.md"), "README.md");
  assert.equal(resolveRelativePath("docs/a/b.md", "sub/c.md"), "docs/a/sub/c.md");
  assert.equal(resolveRelativePath("docs/a/b.md", "/src/main.rs"), "src/main.rs");
  assert.equal(resolveRelativePath("README.md", "./docs/design.md"), "docs/design.md");
  assert.equal(resolveRelativePath("docs/guide.md", "../../etc/passwd"), null);
});

test("all five GitHub standard alerts and Postil's INFO extension parse and render", () =>
  withDocument(() => {
    const githubAlerts = [
      ["NOTE", "note", "Note"],
      ["TIP", "tip", "Tip"],
      ["IMPORTANT", "important", "Important"],
      ["WARNING", "warning", "Warning"],
      ["CAUTION", "caution", "Caution"],
    ];
    const allAlerts = [...githubAlerts, ["INFO", "info", "Info"]];
    const md = allAlerts.map(([tag]) => `> [!${tag}]\n> Body for ${tag}.`).join("\n\n");
    const blocks = markdownBlocks(md);
    assert.deepEqual(
      blocks.map((block) => block.alert),
      allAlerts.map(([, kind]) => kind),
    );
    const view = new FakeNode("div");
    fillMarkdown(view, md, { document: true });
    assert.equal(view.childNodes.length, allAlerts.length);
    allAlerts.forEach(([, kind, title], index) => {
      const node = view.childNodes[index];
      assert.equal(node.tag, "blockquote");
      assert.equal(node.className, `md-quote md-alert md-alert-${kind}`);
      assert.equal(outline(node.childNodes[0]), `div.md-alert-title(${title})`);
    });
  }));

test("fillMarkdown document mode: real h1-h6 levels, anchors, relative links, and images as links", () =>
  withDocument(() => {
    const opened = [];
    const jumped = [];
    const named = fileIndex([
      "README.md",
      "docs/guide.md",
      "docs/sibling.md",
      "other/missing.md",
      "src/a.rs",
    ]);
    setFileLinks({
      resolve: named,
      open: (path, line, anchor) => opened.push([path, line, anchor ?? null]),
    });
    try {
      const md = [
        "# Top",
        "## Section",
        "### Deep",
        "#### Four",
        "##### Five",
        "###### Six",
        "## Section",
        "",
        "Jump [here](#section-1), open [sibling](./sibling.md), [anchored](./sibling.md#notes), " +
          "[code](../src/a.rs#L12), [root](/README.md), [nope](./missing.md), " +
          "[escape](../../etc/passwd), and ![shot](https://example.com/a.png).",
      ].join("\n");
      const view = new FakeNode("div");
      // First render in embedded mode to verify mode-switch invalidates the cache.
      fillMarkdown(view, "# Top");
      assert.equal(view.childNodes[0].tag, "h2");

      fillMarkdown(view, md, {
        document: true,
        basePath: "docs/guide.md",
        onAnchor: (anchor) => jumped.push(anchor),
      });
      assert.deepEqual(
        view.childNodes.slice(0, 7).map((n) => [n.tag, n.attrs["data-md-anchor"]]),
        [
          ["h1", "top"],
          ["h2", "section"],
          ["h3", "deep"],
          ["h4", "four"],
          ["h5", "five"],
          ["h6", "six"],
          ["h2", "section-1"],
        ],
      );
      const para = view.childNodes[7];
      assert.equal(
        outline(para),
        "p(Jump button.md-file.md-anchor(here), open button.md-file(sibling), " +
          "button.md-file(anchored), button.md-file(code), button.md-file(root), " +
          "span.md-ref(nope), span.md-ref(escape), and a.md-link(shot).)",
      );
      const buttons = para.childNodes.filter((n) => n.tag === "button");
      for (const button of buttons) button.listeners.click();
      assert.deepEqual(jumped, ["section-1"]);
      assert.deepEqual(opened, [
        ["docs/sibling.md", null, null],
        ["docs/sibling.md", null, "notes"],
        ["src/a.rs", 12, null],
        ["README.md", null, null],
      ]);

      // Images stay external links and never emit <img> tags.
      const imageLink = para.childNodes.find((n) => n.tag === "a");
      assert.equal(imageLink.href, "https://example.com/a.png");
      assert.equal(
        para.childNodes.some((n) => n.tag === "img"),
        false,
      );
    } finally {
      setFileLinks(null);
    }
  }));

const fileBlocks = (source) => markdownBlocks(source, { document: true });

test("a file's paragraph is one line, broken only by two spaces or a backslash", () => {
  const source =
    "A paragraph that is wrapped\nover two lines,  \nbroken by spaces\\\nand by a backslash.  ";
  assert.deepEqual(fileBlocks(source), [
    paragraph(
      text("A paragraph that is wrapped over two lines,"),
      { type: "br" },
      text("broken by spaces"),
      { type: "br" },
      text("and by a backslash."),
    ),
  ]);
  // A reply keeps its lines as its agent wrote them.
  assert.deepEqual(markdownBlocks(source), [
    paragraph(
      text("A paragraph that is wrapped\nover two lines,\nbroken by spaces\nand by a backslash."),
    ),
  ]);
  // An escaped backslash at a line's end is a backslash, and the line goes on.
  assert.deepEqual(fileBlocks("a \\\\\nb"), [paragraph(text("a \\ b"))]);
  // A link's label and a code span may wrap.
  assert.deepEqual(fileBlocks("see [the\nguide](https://a.example) and `a\nb`"), [
    paragraph(
      text("see "),
      { type: "link", href: "https://a.example", parts: [text("the guide")] },
      text(" and "),
      { type: "code", text: "a b" },
    ),
  ]);
});

test("a file's list items, quotes and alerts join their wrapped lines too", () => {
  const blocks = fileBlocks(
    "- item one\n  goes on\nand on  \n  then breaks\n\n> quoted\n> text\nstill quoted\n\n" +
      "> [!NOTE]\n> an alert\n> on two lines",
  );
  assert.deepEqual(types(blocks), ["list", "quote", "quote"]);
  assert.deepEqual(blocks[0].items[0].blocks, [
    paragraph(text("item one goes on and on"), { type: "br" }, text("then breaks")),
  ]);
  assert.deepEqual(blocks[1].blocks, [paragraph(text("quoted text still quoted"))]);
  assert.equal(blocks[2].alert, "note");
  assert.deepEqual(blocks[2].blocks, [paragraph(text("an alert on two lines"))]);
});

test("a file's front matter is a table of its keys, and its text when it is more than that", () => {
  assert.deepEqual(fileBlocks('---\ntitle: Guide\n# a comment\n\nowner: "docs"\n---\n# Guide'), [
    {
      type: "frontmatter",
      entries: [
        ["title", "Guide"],
        ["owner", "docs"],
      ],
    },
    { type: "heading", level: 1, inline: [text("Guide")] },
  ]);
  // A list, a nested map or a block of text is shown as it is written.
  for (const yaml of ["tags:\n  - a\n  - b", "title: Guide\nnote: |\n  two\n  lines"]) {
    assert.deepEqual(fileBlocks(`---\n${yaml}\n...\nText`), [
      { type: "frontmatter", text: yaml },
      paragraph(text("Text")),
    ]);
  }

  // A file that is only front matter, and one whose front matter is empty.
  assert.deepEqual(fileBlocks("---\ntitle: Guide\n---"), [
    { type: "frontmatter", entries: [["title", "Guide"]] },
  ]);
  assert.deepEqual(
    fileBlocks("---\ntitle: Guide\n```\n---\n```\n---\nText").map((block) => block.type),
    ["frontmatter", "paragraph"],
  );
  // A document that starts with a rule keeps its text: a blank line under the first `---`,
  // or no line that names a key, and it is no front matter.
  assert.deepEqual(types(fileBlocks("---\n\nIntro para\n\n---\n\nSecond")), [
    "hr",
    "paragraph",
    "hr",
    "paragraph",
  ]);
  assert.deepEqual(types(fileBlocks("---\n\ntitle: Guide\n---")), ["hr", "heading"]);
  assert.deepEqual(types(fileBlocks("---\n- a\n- b\n---\nText")), [
    "hr",
    "list",
    "hr",
    "paragraph",
  ]);
  assert.deepEqual(types(fileBlocks("---\n---\nText")), ["hr", "hr", "paragraph"]);
  // Only what the file starts with, closed, is front matter: anything else is a rule.
  assert.deepEqual(types(fileBlocks("---\ntitle: Guide\n\nnever closed")), [
    "hr",
    "paragraph",
    "paragraph",
  ]);
  assert.deepEqual(types(fileBlocks("Intro\n\n---\ntitle: Guide\n\n---")), [
    "paragraph",
    "hr",
    "paragraph",
    "hr",
  ]);
  // A reply has none.
  assert.deepEqual(types(markdownBlocks("---\ntitle: Guide\n---")), ["hr", "paragraph", "hr"]);
});

test("fillMarkdown draws front matter as text, never as elements of its own", () =>
  withDocument(() => {
    const view = new FakeNode("div");
    fillMarkdown(view, "---\ntitle: <img src=x onerror=alert(1)>\n---\n\nBody", { document: true });
    assert.equal(
      outline(view),
      "div(table.md-frontmatter(tbody(tr(th(title)td(<img src=x onerror=alert(1)>))))p(Body))",
    );
    assert.equal(view.childNodes[0].childNodes[0].childNodes[0].childNodes[0].attrs.scope, "row");
    fillMarkdown(view, "---\na:\n  - b\n---", { document: true });
    assert.equal(outline(view), "div(pre.md-frontmatter.md-frontmatter-text(a:\n  - b))");

    // A blank line before it: no front matter.
    fillMarkdown(view, "\n---\ntitle: Guide\n---", { document: true });
    assert.equal(view.childNodes[0].tag, "hr");
  }));

test("<details> over several blocks: tags on the text's lines, Markdown inside, another inside", () => {
  const source =
    "<details><summary>More <b>here</b></summary>\n\nHidden text.\n\n- one\n- two\n\n" +
    "```sh\nls </details>\n```\n\n<details open>\n<summary>Inner</summary>\n\n## Deep\n\n</details>\n\n" +
    "</details>\n\nAfter.";
  for (const blocks of [markdownBlocks(source), fileBlocks(source)]) {
    assert.deepEqual(types(blocks), ["details", "paragraph"]);
    const [details] = blocks;
    assert.equal(details.open, false);
    assert.deepEqual(details.summary, [text("More "), { type: "strong", parts: [text("here")] }]);
    assert.deepEqual(types(details.blocks), ["paragraph", "list", "code", "details"]);
    assert.equal(details.blocks[2].text, "ls </details>");
    assert.equal(details.blocks[3].open, true);
    assert.deepEqual(details.blocks[3].summary, [text("Inner")]);
    assert.deepEqual(types(details.blocks[3].blocks), ["heading"]);
  }

  // All of it on one line.
  assert.deepEqual(markdownBlocks("<details><summary>One</summary>line</details>"), [
    { type: "details", open: false, summary: [text("One")], blocks: [paragraph(text("line"))] },
  ]);
  // With no summary it is named as the browser would name it.
  assert.deepEqual(markdownBlocks("<details>\n\nBody\n\n</details>")[0].summary, [text("Details")]);
});

test("<details> never closed, or written to do harm, is read as text", () =>
  withDocument(() => {
    const unclosed = "<details><summary>More</summary>\n\nnever closed\n\n<details>\n\n# Title";
    for (const blocks of [markdownBlocks(unclosed), fileBlocks(unclosed)]) {
      assert.deepEqual(types(blocks), ["paragraph", "paragraph", "paragraph", "heading"]);
      assert.deepEqual(blocks[0], paragraph(text("<details><summary>More</summary>")));
    }

    // Attributes are read for `open` alone, and none is put on an element.
    const hostile =
      '<details open ontoggle="alert(1)" onclick=alert(2) style="position:fixed" id=app>\n' +
      '<summary onclick="alert(3)" class="x"><img src=x onerror=alert(4)>Sum<script>x</script></summary>\n\n' +
      "<script>alert(5)</script>\n\n</details>";
    for (const document of [false, true]) {
      const view = new FakeNode("div");
      fillMarkdown(view, hostile, { document });
      const [details] = view.childNodes;

      // The `<img>` names no image of the repository: its tag in a reply, its label in a file.
      const image = document ? "span.md-ref(image)" : "<img src=x onerror=alert(4)>";
      assert.equal(
        outline(view),
        `div(details.md-details(summary.md-details-summary(${image}` +
          "Sum<script>x</script>)div.md-details-body(p(<script>alert(5)</script>))))",
      );
      assert.equal(details.open, true);
      for (const node of [details, ...details.childNodes]) {
        assert.deepEqual(node.attrs, {});
        assert.equal(node.listeners, undefined);
        assert.deepEqual(node.style, {});
      }
    }

    // Many that open and none that closes: read once, not once for each.
    const started = Date.now();
    markdownBlocks("<details>\n".repeat(20_000));
    assert.ok(Date.now() - started < 2000);
  }));

test("a file's images: one of the repository is drawn, and any other is its label", () =>
  withDocument(() => {
    const opened = [];
    setFileLinks({
      resolve: fileIndex(["docs/guide.md", "docs/pic.png", "docs/notes.txt", "art/logo.SVG"]),
      open: (path) => opened.push(path),
    });
    try {
      const draw = (source, options = { document: true, basePath: "docs/guide.md" }) => {
        const view = new FakeNode("div");
        fillMarkdown(view, source, options);
        return view.childNodes[0];
      };
      const para = draw('![A pic](pic.png) and ![](../art/logo.SVG "a title")');
      assert.equal(outline(para), "p(img.md-image() and img.md-image())");
      const [pic, , logo] = para.childNodes;
      assert.equal(pic.src, "api/image?path=docs%2Fpic.png");
      assert.equal(pic.alt, "A pic");
      assert.equal(pic.loading, "lazy");
      assert.deepEqual(pic.attrs, {});
      assert.equal(pic.width, undefined);
      assert.equal(logo.src, "api/image?path=art%2Flogo.SVG");
      assert.equal(logo.alt, "");

      // One the app will not serve becomes the label it would have been, which opens the file.
      pic.listeners.error();
      assert.equal(outline(para), "p(button.md-file(A pic) and img.md-image())");
      para.childNodes[0].listeners.click();
      assert.deepEqual(opened, ["docs/pic.png"]);

      // No image of the repository: out of it, missing, no image by its name, at a line, or
      // an address with a scheme. Remote images stay the links they were.
      for (const [written, drawn] of [
        ["![x](../../etc/passwd.png)", "span.md-ref(x)"],
        ["![x](../../docs/pic.png)", "span.md-ref(x)"],
        ["![x](/etc/pic.png)", "span.md-ref(x)"],
        ["![x](./missing.png)", "span.md-ref(x)"],
        ["![x](notes.txt)", "button.md-file(x)"],
        ["![x](javascript:alert(1))", "span.md-ref(x)"],
        ["![x](data:image/png;base64,iVBORw0KGgo=)", "span.md-ref(x)"],
        ["![x](http://a.example/pic.png)", "span.md-ref(x)"],
        ["![x](//a.example/pic.png)", "span.md-ref(x)"],
        ["![x](file:///etc/pic.png)", "span.md-ref(x)"],
        ["![](./missing.png)", "span.md-ref(image)"],
        ["![x](https://a.example/pic.png)", "a.md-link(x)"],
      ]) {
        assert.equal(outline(draw(written)), `p(${drawn})`, written);
      }

      // `<img>` as HTML: its size when it is a number, and nothing else it says.
      const html = draw(
        '<img src="pic.png" alt="Shot" width="120" height=80 onerror="alert(1)" ' +
          'style="position:fixed" srcset="https://a.example/x.png 2x" id="app">',
      ).childNodes[0];
      assert.equal(html.tag, "img");
      assert.equal(html.src, "api/image?path=docs%2Fpic.png");
      assert.deepEqual([html.alt, html.width, html.height], ["Shot", 120, 80]);
      assert.deepEqual(html.attrs, {});
      assert.deepEqual(html.style, {});
      assert.deepEqual(Object.keys(html.listeners), ["error"]);
      const sized = draw('<img src="pic.png" width="100%" height="-1">').childNodes[0];
      assert.deepEqual([sized.width, sized.height], [undefined, undefined]);
      assert.equal(outline(draw('<img src="javascript:alert(1)">')), "p(span.md-ref(image))");
      assert.equal(
        outline(draw('<p align="center"><img src="pic.png" width="64"></p>')),
        "p(img.md-image())",
      );

      // In a link's label the image is drawn, and the link is what a click follows.
      assert.equal(
        outline(
          draw(
            "[![Pic](pic.png)](https://a.example) [![CI](https://a.example/ci.svg)](https://a.example)",
          ),
        ),
        "p(a.md-link(img.md-image()) a.md-link(CI))",
      );

      // A reply draws none: its images are their labels, as before, and a badge its words.
      const reply = draw('![A pic](docs/pic.png) <img src="docs/pic.png">', {});
      assert.equal(outline(reply), 'p(button.md-file(A pic) <img src="docs/pic.png">)');
      assert.deepEqual(
        inline("[![CI](https://a.example/ci.svg)](https://a.example) ![x](pic.png)"),
        [
          { type: "link", href: "https://a.example", parts: [text("CI")] },
          text(" "),
          { type: "ref", href: "pic.png", parts: [text("x")] },
        ],
      );
    } finally {
      setFileLinks(null);
    }

    // With no project there is no file to draw.
    const view = new FakeNode("div");
    fillMarkdown(view, "![x](pic.png)", { document: true, basePath: "docs/guide.md" });
    assert.equal(outline(view), "div(p(span.md-ref(x)))");
  }));

test("a file's footnotes: cited by number in the order of the text, and listed at its end", () => {
  const source =
    "Text[^one] and[^Big] again[^ONE], unknown[^nope], escaped\\[^one] and `[^one]`.\n\n" +
    "[^one]: The note\ncarries on.\n\n    More of it[^big].\n\n" +
    "[^big]: A *big* one.\n[^one]: A second of its label is dropped.\n[^unused]: Never cited.\n\n" +
    "```\n[^code]: defines nothing\n```\nEnd.";
  const blocks = fileBlocks(source);
  const cite = (number, ref) => ({ type: "footnote", number, ref });
  assert.deepEqual(blocks, [
    paragraph(
      text("Text"),
      cite(1, 1),
      text(" and"),
      cite(2, 1),
      text(" again"),
      cite(1, 2),
      text(", unknown[^nope], escaped[^one] and "),
      { type: "code", text: "[^one]" },
      text("."),
    ),
    { type: "code", lang: "", text: "[^code]: defines nothing" },
    paragraph(text("End.")),
    {
      type: "footnotes",
      notes: [
        {
          refs: 2,
          blocks: [
            paragraph(text("The note carries on.")),
            paragraph(text("More of it"), cite(2, 2), text(".")),
          ],
        },
        {
          refs: 2,
          blocks: [paragraph(text("A "), { type: "em", parts: [text("big")] }, text(" one."))],
        },
      ],
    },
  ]);
  // A note only another note cites is listed after it; one no text cites is not listed.
  assert.deepEqual(fileBlocks("A[^a]\n\n[^a]: See[^b].\n[^b]: Last.\n[^c]: None.").at(-1), {
    type: "footnotes",
    notes: [
      { refs: 1, blocks: [paragraph(text("See"), cite(2, 1), text("."))] },
      { refs: 1, blocks: [paragraph(text("Last."))] },
    ],
  });

  // A note holds blocks of its own, and what follows it unindented is the text's.
  const held = fileBlocks(
    "A[^a]\n\n[^a]: First.\n\n    - item\n\n    ```sh\n    ls\n    ```\n\nAfter.",
  );
  assert.deepEqual(types(held), ["paragraph", "paragraph", "footnotes"]);
  assert.deepEqual(types(held[2].notes[0].blocks), ["paragraph", "list", "code"]);
  // With no definition nothing is a footnote, and a reply has none at all.
  assert.deepEqual(fileBlocks("A[^a] and [^b]"), [paragraph(text("A[^a] and [^b]"))]);
  assert.deepEqual(markdownBlocks("A[^a]\n\n[^a]: Note."), [
    paragraph(text("A[^a]")),
    paragraph(text("[^a]: Note.")),
  ]);

  // A label is only a name: markup in one is never read, and a name of the object's own
  // names no note.
  const marked = fileBlocks("A[^<b>x</b>] B[^__proto__] C[^constructor]\n\n[^<b>x</b>]: Note.");
  assert.deepEqual(
    marked[0],
    paragraph(text("A"), cite(1, 1), text(" B[^__proto__] C[^constructor]")),
  );
  assert.deepEqual(marked[1].notes, [{ refs: 1, blocks: [paragraph(text("Note."))] }]);
});

test("fillMarkdown draws footnotes as jumps between the text and the notes, with no id", () =>
  withDocument(() => {
    const jumped = [];
    const view = new FakeNode("div");
    fillMarkdown(
      view,
      "# fn 1\n\nText[^a] again[^a].\n\n[^a]: The *note*.\n\n    ```sh\n    ls\n    ```\n[^b]: Other[^b].",
      {
        document: true,
        onAnchor: (anchor) => jumped.push(anchor),
      },
    );
    const [heading, para, notes] = view.childNodes;
    // A heading's name is never a footnote's.
    assert.equal(heading.attrs["data-md-anchor"], "fn-1");
    assert.equal(
      outline(para),
      "p(Textsup.md-footnote-ref(button.md-file.md-anchor(1)) " +
        "againsup.md-footnote-ref(button.md-file.md-anchor(1)).)",
    );
    const cites = para.childNodes.filter((node) => node.tag === "sup");
    assert.deepEqual(
      cites.map((node) => node.attrs["data-md-anchor"]),
      ["fnref:1", "fnref:1:2"],
    );
    assert.equal(notes.tag, "section");
    assert.equal(notes.className, "md-footnotes");
    const [list] = notes.childNodes;
    assert.equal(list.tag, "ol");
    assert.equal(list.childNodes.length, 1);
    const [item] = list.childNodes;
    assert.equal(item.attrs["data-md-anchor"], "fn:1");
    // The note ends in code, so the ways back come after it.
    assert.deepEqual(
      item.childNodes.map((node) => node.tag),
      ["p", "div", "#text", "button", "#text", "button"],
    );
    const backs = item.childNodes.filter((node) => node.tag === "button");
    assert.deepEqual(
      backs.map((node) => [node.textContent, node.className]),
      [
        ["↩\uFE0E", "md-file md-anchor md-footnote-back"],
        ["↩\uFE0E2", "md-file md-anchor md-footnote-back"],
      ],
    );
    cites[0].childNodes[0].listeners.click();
    cites[1].childNodes[0].listeners.click();
    for (const back of backs) back.listeners.click();
    assert.deepEqual(jumped, ["fn:1", "fn:1", "fnref:1", "fnref:1:2"]);
    const all = (node) => [node, ...node.childNodes.flatMap(all)];
    assert.equal(
      all(view).some((node) => node.id !== undefined || "id" in node.attrs),
      false,
    );

    // A note that ends in text has its way back at the end of that line.
    fillMarkdown(view, "T[^a]\n\n[^a]: Note.", { document: true });
    assert.equal(
      outline(view.childNodes[1]),
      "section.md-footnotes(ol(li(p(Note. button.md-file.md-anchor.md-footnote-back(↩\uFE0E)))))",
    );
  }));

test("a sentence about <details> is a sentence: only GitHub's forms of the tags fold", () =>
  withDocument(() => {
    const about =
      "<details> blocks are now parsed in block form.\n\nImportant finding: X is broken.\n\n" +
      "The closing `</details>` tag may share a line.\n\nAfter.";
    const told = [
      paragraph(text("<details> blocks are now parsed in block form.")),
      paragraph(text("Important finding: X is broken.")),
      paragraph(
        text("The closing "),
        { type: "code", text: "</details>" },
        text(" tag may share a line."),
      ),
      paragraph(text("After.")),
    ];
    const oneLine = "<details> is an HTML tag. Close with </details> always.";
    for (const read of [markdownBlocks, fileBlocks]) {
      assert.deepEqual(read(about), told);
      assert.deepEqual(read(oneLine), [paragraph(text(oneLine))]);
      // Text after a closing tag, a closing tag that only ends a later line, and a closing
      // tag in code on the line that opens: none closes anything.
      for (const source of [
        "<details><summary>One</summary>line</details> then",
        "<details>\n<summary>One</summary>\n\nBody ends in </details>\n\nAfter.",
        "<details><summary>One</summary> see `</details>`",
      ]) {
        assert.equal(types(read(source)).includes("details"), false, source);
      }

      // A `</summary>` in code does not end the summary, on its line or over several.
      for (const source of [
        "<details><summary>The `</summary>` tag</summary>\n\nBody `</details>` here.\n\n</details>",
        "<details>\n<summary>\nThe `</summary>`\ntag\n</summary>\n\nBody `</details>` here.\n\n</details>",
      ]) {
        assert.deepEqual(read(source), [
          {
            type: "details",
            open: false,
            summary: [text("The "), { type: "code", text: "</summary>" }, text(" tag")],
            blocks: [
              paragraph(text("Body "), { type: "code", text: "</details>" }, text(" here.")),
            ],
          },
        ]);
      }

      // A summary never closed is no summary: all of it is the body.
      const [unsummed] = read("<details>\n<summary>Never closed\n\nBody\n</details>");
      assert.deepEqual(unsummed.summary, [text("Details")]);
      assert.deepEqual(types(unsummed.blocks), ["paragraph", "paragraph"]);
    }

    // As a reply streams, the sentence stays paragraphs, also once a later line holds the
    // closing tag in its prose.
    const stream = `${about}\n\nClose with </details> always.\n\n</details> is the tag.`;
    const whole = new FakeNode("div");
    fillMarkdown(whole, stream);
    const streamed = new FakeNode("div");
    for (let end = 9; end < stream.length + 9; end += 9) {
      fillMarkdown(streamed, stream.slice(0, end));
      const drawn = JSON.stringify(serialize(streamed));
      assert.equal(drawn.includes('"details"'), false, stream.slice(0, end));
    }

    assert.deepEqual(serialize(streamed), serialize(whole));
    assert.equal(whole.childNodes.length, 6);
  }));

test("<details> that never close, or close out of step, are read in no time", () => {
  const timed = (source) => {
    const started = performance.now();
    const blocks = markdownBlocks(source);
    return [performance.now() - started, blocks];
  };
  // Ten times the text that took a second or more when each opening searched the lines
  // after it: read in one pass it takes a few dozen milliseconds, and the bounds leave room
  // for a machine busy with other tests.
  for (const source of [
    `${"<details>x\n".repeat(40_000)}</details>`,
    "<details> a </details> <details>\n".repeat(30_000),
    "<details>\n".repeat(40_000),
    `${"<details>\n".repeat(40_000)}</details>`,
    "<details><summary>a</summary>\n".repeat(40_000),
  ]) {
    const [took] = timed(source);
    assert.ok(took < 5000, `${took} ms for ${source.slice(0, 40)}`);
  }

  // Two open and one closes, sixty thousand times: each inner one folds, and each outer
  // one, which nothing closes, is text.
  const [took, blocks] = timed("<details>\n<details>\nx\n</details>\n".repeat(60_000));
  assert.ok(took < 10_000, `${took} ms`);
  assert.equal(blocks.filter((block) => block.type === "details").length, 60_000);
  assert.equal(blocks.filter((block) => block.type === "paragraph").length, 60_000);

  // What a block's closing tag left on its line is a line of its own, and the pairs found
  // before it still hold for the lines after it.
  const mixed = markdownBlocks(
    "<details>\n\nA\n\n</details>\n<div>x</div> <details>\n<details>\n\nB\n\n</details>",
  );
  assert.deepEqual(types(mixed), ["details", "paragraph", "paragraph", "details"]);
  assert.deepEqual(mixed[3].blocks, [paragraph(text("B"))]);
  // One put back before any was looked for is a line like the others, and may open one.
  assert.deepEqual(types(markdownBlocks("<div>x</div> <details>\n\nC\n\n</details>")), [
    "paragraph",
    "details",
  ]);
});

test("a file's code spans, setext headings and rules", () => {
  // A line that ends inside code ends in a space, whatever it ended with.
  assert.deepEqual(fileBlocks("x `a  \nb` y  \nz **b**  \nq `c\\\nd`"), [
    paragraph(
      text("x "),
      { type: "code", text: "a b" },
      text(" y"),
      { type: "br" },
      text("z "),
      { type: "strong", parts: [text("b")] },
      { type: "br" },
      text("q "),
      { type: "code", text: "c\\ d" },
    ),
  ]);
  const heading = (level, ...parts) => ({ type: "heading", level, inline: parts });
  assert.deepEqual(
    fileBlocks("Title\n=====\n\nSub\ntitle\n---\n\n---\n\n- a\n---\n\n===\ntext\n\nEnd\n- - -"),
    [
      heading(1, text("Title")),
      heading(2, text("Sub title")),
      { type: "hr" },
      {
        type: "list",
        ordered: false,
        loose: false,
        items: [{ task: null, blocks: [paragraph(text("a"))] }],
      },
      { type: "hr" },
      paragraph(text("=== text")),
      paragraph(text("End")),
      { type: "hr" },
    ],
  );
  // A reply has no such headings: a line of dashes under its text is the rule it was.
  assert.deepEqual(markdownBlocks("Title\n=====\n\nSub\n---"), [
    paragraph(text("Title\n=====")),
    paragraph(text("Sub")),
    { type: "hr" },
  ]);
});

test("a file's footnotes: where a note ends, tables in reading order, and a link's label", () =>
  withDocument(() => {
    const cite = (number, ref) => ({ type: "footnote", number, ref });

    // What is not indented after a note's indented block is the text's, with no blank line
    // between them either.
    const ended = fileBlocks(
      "A[^a]\n\n[^a]: First\ngoes on.\n\n    More.\nNot the note's.\n\nAfter.",
    );
    assert.deepEqual(ended, [
      paragraph(text("A"), cite(1, 1)),
      paragraph(text("Not the note's.")),
      paragraph(text("After.")),
      {
        type: "footnotes",
        notes: [{ refs: 1, blocks: [paragraph(text("First goes on.")), paragraph(text("More."))] }],
      },
    ]);

    // A table's header is read before its rows.
    const table = fileBlocks("| h[^b] | x |\n|---|---|\n| r[^a] | r[^b] |\n\n[^a]: A\n[^b]: B");
    assert.deepEqual(table[0].header[0], [text("h"), cite(1, 1)]);
    assert.deepEqual(table[0].rows[0], [
      [text("r"), cite(2, 1)],
      [text("r"), cite(1, 2)],
    ]);
    assert.deepEqual(table[1].notes, [
      { refs: 2, blocks: [paragraph(text("B"))] },
      { refs: 1, blocks: [paragraph(text("A"))] },
    ]);

    // Cited in a link's label, the note is listed, and its number there is no button.
    const view = new FakeNode("div");
    fillMarkdown(view, "[see[^a]](https://a.example)\n\n[^a]: A", { document: true });
    assert.equal(
      outline(view),
      "div(p(a.md-link(seesup.md-footnote-ref(1)))" +
        "section.md-footnotes(ol(li(p(A button.md-file.md-anchor.md-footnote-back(↩\uFE0E))))))",
    );
    const mark = view.childNodes[0].childNodes[0].childNodes[1];
    assert.equal(mark.attrs["data-md-anchor"], "fnref:1");
    assert.equal(mark.childNodes.length, 0);
  }));

test("a file's images as they are commonly written, and none in a view that draws no files", () =>
  withDocument(() => {
    setFileLinks({
      resolve: fileIndex(["docs/guide.md", "docs/my pic.png", "docs/pic.png", "art/a#b.png"]),
      open: () => {},
    });
    try {
      const draw = (source, options = {}) => {
        const view = new FakeNode("div");
        fillMarkdown(view, source, { document: true, basePath: "docs/guide.md", ...options });
        return view.childNodes[0].childNodes[0];
      };
      for (const [written, path] of [
        ["![x](my%20pic.png)", "docs%2Fmy%20pic.png"],
        ["![x](<my pic.png>)", "docs%2Fmy%20pic.png"],
        ["![x](pic.png?raw=true)", "docs%2Fpic.png"],
        ["![x](pic.png#gh-dark-mode-only)", "docs%2Fpic.png"],
        ["![x](./pic.png?raw=true#L3)", "docs%2Fpic.png"],
        ["![x](../art/a%23b.png)", "art%2Fa%23b.png"],
        ['<img src="my%20pic.png?raw=true">', "docs%2Fmy%20pic.png"],
      ]) {
        const image = draw(written);
        assert.equal(image.tag, "img", written);
        assert.equal(image.src, `api/image?path=${path}`, written);
        assert.equal(image.draggable, false);
      }

      // Still only a file the repository's index knows, by a path that stays inside it.
      for (const written of [
        "![x](%2e%2e/%2e%2e/etc/pic.png)",
        "![x](..%2F..%2Fdocs%2Fpic.png)",
        "![x](missing%20pic.png)",
        "![x](%E0%A4%A.png)",
        "![x](?raw=true)",
        "![x](javascript%3Aalert(1).png)",
        "![x](JAVASCRIPT:alert(1)//pic.png)",
        "![x](//a.example/pic.png?x=docs/pic.png)",
        "![x](https%3A//a.example/pic.png)",
      ]) {
        assert.notEqual(draw(written).tag, "img", written);
      }

      // A view told to draw no files asks for none.
      const off = draw('![x](pic.png) <img src="pic.png">', { files: false });
      assert.equal(outline(off.parentNode), "p(span.md-ref(x) span.md-ref(image))");
    } finally {
      setFileLinks(null);
    }
  }));

test("a file's footnote definitions: none inside a comment or <pre>, and blocks stay apart", () => {
  // A definition inside a comment is the comment's: it neither takes the line that closes
  // the comment nor leaves it open over the rest of the file.
  const commented = fileBlocks(
    "# Doc\n\nIntro.\n\n<!--\n[^old]: a retired note\n-->\n\n## Section\n\nBody text.",
  );
  assert.deepEqual(types(commented), ["heading", "paragraph", "heading", "paragraph"]);
  assert.deepEqual(commented[3], paragraph(text("Body text.")));
  const pre = fileBlocks("<pre>\n[^1]: in pre\n</pre>\n\nafter");
  assert.deepEqual(types(pre), ["code", "paragraph"]);
  assert.equal(pre[0].text, "[^1]: in pre");

  // Nor does a note's paragraph go on over a line that closes a comment or a tag.
  const closing = fileBlocks("A[^n]\n\n[^n]: note\n-->\n</div>");
  assert.deepEqual(closing.at(-1).notes[0].blocks, [paragraph(text("note"))]);
  // What was above a definition and what is below it are two blocks, as they were.
  assert.deepEqual(types(fileBlocks("Para\n[^1]: n\n---")), ["paragraph", "hr"]);
  const lists = fileBlocks("- a\n- b\n\n[^1]: x\n- c");
  assert.deepEqual(types(lists), ["list", "list"]);
  assert.deepEqual(
    lists.map((list) => list.items.length),
    [2, 1],
  );
  assert.deepEqual(types(fileBlocks("> quote\n[^1]: n\n> more")), ["quote", "quote"]);

  // Cited, each note is still listed.
  const cited = fileBlocks("Para[^1]\n[^1]: n\n---");
  assert.deepEqual(types(cited), ["paragraph", "hr", "footnotes"]);
});

test("a <details> whose tag follows another block's closing tag folds, as on main", () => {
  const source =
    "<details>\na\n</details>\n<div>x</div><details>\n<summary>S</summary>\nbody\n</details>";
  for (const blocks of [markdownBlocks(source), fileBlocks(source)]) {
    assert.deepEqual(types(blocks), ["details", "paragraph", "details"]);
    assert.deepEqual(blocks[2].summary, [text("S")]);
    assert.deepEqual(blocks[2].blocks, [paragraph(text("body"))]);
  }
  // Many of them, each closed or none closed, are still read in one pass.
  for (const many of [
    `${"<div>x</div><details>\n".repeat(20_000)}${"</details>\n".repeat(20_000)}`,
    "<div>x</div> <details>\n<details>\nx\n</details>\n".repeat(10_000),
  ]) {
    const started = performance.now();
    markdownBlocks(many);
    const took = performance.now() - started;
    assert.ok(took < 5000, `${took} ms`);
  }
});

test("footnotes cited in an HTML block right under a paragraph are numbered after its own", () => {
  const notes = "\n\n[^a]: A\n[^b]: B";
  for (const block of [
    "<div>x[^b]</div>",
    "<h2>x[^b]</h2>",
    "<ul><li>x[^b]</li></ul>",
    "<table><tr><td>x[^b]</td></tr></table>",
  ]) {
    const listed = fileBlocks(`Text[^a]\n${block}${notes}`).at(-1).notes;
    assert.deepEqual(
      listed.map((note) => note.blocks),
      [[paragraph(text("A"))], [paragraph(text("B"))]],
      block,
    );
  }

  // A list or table with nothing in it is no block: its line stays the paragraph's.
  assert.deepEqual(types(markdownBlocks("Text\n<ul></ul>\nmore")), ["paragraph"]);
});

test("many tags nested, or closed on one line, are read in time", () => {
  for (const many of [
    `${"<b>".repeat(16_000)}x${"</b>".repeat(16_000)}`,
    "<div>x</div>".repeat(8_000),
  ]) {
    const started = performance.now();
    markdownBlocks(many);
    const took = performance.now() - started;
    assert.ok(took < 1000, `${took} ms`);
  }
});
