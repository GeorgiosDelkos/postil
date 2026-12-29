import assert from "node:assert/strict";
import test from "node:test";

import {
  ancestors,
  buildTree,
  folderCounts,
  shouldReveal,
  visibleRows,
  whyNotShown,
} from "./tree.js";

const show = (rows) => rows.map((row) => `${"  ".repeat(row.depth)}${row.name}`);

test("a refresh of the open file leaves the tree alone; opening a file reveals it", () => {
  assert.equal(
    shouldReveal("src/a.rs", "src/a.rs", { keepView: true }),
    false,
    "the same file read again",
  );
  assert.equal(
    shouldReveal("src/a.rs", "src/a.rs", { keepView: false }),
    true,
    "the open file clicked again",
  );
  assert.equal(shouldReveal("src/a.rs", "src/b.rs", { keepView: false }), true, "another file");
  assert.equal(
    shouldReveal(undefined, "src/a.rs", { keepView: true }),
    true,
    "a file that failed to read before",
  );
});

test("folders come before files, names ignore case and sort digits by value", () => {
  const tree = buildTree(["b.rs", "src/z.rs", "A.rs", "file10.rs", "file2.rs", "Docs/x.md"]);
  assert.deepEqual(show(visibleRows(tree, new Set())), [
    "Docs",
    "src",
    "A.rs",
    "b.rs",
    "file2.rs",
    "file10.rs",
  ]);
});

test("only open folders show their contents, at one more level of depth", () => {
  const tree = buildTree(["src/acp/wire.rs", "src/main.rs", "README.md"]);

  assert.deepEqual(show(visibleRows(tree, new Set(["src"]))), [
    "src",
    "  acp",
    "  main.rs",
    "README.md",
  ]);
  assert.deepEqual(show(visibleRows(tree, new Set(["src", "src/acp"]))), [
    "src",
    "  acp",
    "    wire.rs",
    "  main.rs",
    "README.md",
  ]);
});

test("an open folder inside a closed one stays hidden and reopens as it was", () => {
  const tree = buildTree(["src/acp/wire.rs"]);
  assert.deepEqual(show(visibleRows(tree, new Set(["src/acp"]))), ["src"]);

  const rows = visibleRows(tree, new Set(["src", "src/acp"]));
  assert.deepEqual(
    rows.map(({ kind, path, open }) => [kind, path, open]),
    [
      ["folder", "src", true],
      ["folder", "src/acp", true],
      ["file", "src/acp/wire.rs", false],
    ],
  );
});

test("folders that share a name are told apart by their path", () => {
  const tree = buildTree(["a/src/x.rs", "b/src/y.rs"]);
  const rows = visibleRows(tree, new Set(["a", "b", "a/src"]));
  assert.deepEqual(show(rows), ["a", "  src", "    x.rs", "b", "  src"]);
});

test("names equal but for case keep one order whatever the input order", () => {
  const forward = show(visibleRows(buildTree(["readme", "README"]), new Set()));
  const backward = show(visibleRows(buildTree(["README", "readme"]), new Set()));
  assert.deepEqual(forward, backward);
});

test("ancestors are the folders to open, outermost first", () => {
  assert.deepEqual(ancestors("src/acp/wire.rs"), ["src", "src/acp"]);
  assert.deepEqual(ancestors("README.md"), []);
});

test("a folder's note count is its own notes and the notes on everything below it", () => {
  const counts = new Map([
    ["src/acp/wire.rs", 2],
    ["src/main.rs", 1],
    ["README.md", 4],
    // Notes on the folders themselves.
    ["src/acp", 5],
    ["docs", 1],
  ]);
  const totals = folderCounts(counts);
  assert.equal(totals.get("src"), 8);
  assert.equal(totals.get("src/acp"), 7);
  assert.equal(totals.get("docs"), 1);
  assert.equal(totals.get("README.md"), 4, "a file's total is its own count");
  assert.equal(totals.get("lib"), undefined);
});

test("natural sort handles leading zeros, unequal digit runs, and >53-bit numbers", () => {
  const names = ["a1b", "a001", "a1", "a01", "file9007199254740993a", "file9007199254740992b"];
  const collator = new Intl.Collator("en", { numeric: true, sensitivity: "base" });
  const expected = [...names].sort((a, b) => collator.compare(a, b) || (a < b ? -1 : 1));
  const actual = show(visibleRows(buildTree(names), new Set()));
  assert.deepEqual(actual, expected);
});

test("a file that cannot be shown is named by its place in the repository", () => {
  const where = { root: "/home/me/repo" };
  const gone = { status: 404, body: "cannot read /home/me/repo/a/b.sh as text: No such file" };
  assert.equal(whyNotShown("a/b.sh", gone, where), "a/b.sh is not there any more.");
  assert.equal(
    whyNotShown("a/b.sh", gone, { ...where, gitStatus: "D" }),
    "a/b.sh is deleted, and that is not committed yet.",
  );
  assert.equal(
    whyNotShown("a/b.sh", gone, { ...where, gitStatus: "U" }),
    "a/b.sh is deleted, and its conflict is not resolved yet.",
  );
  const binary = {
    status: 422,
    body: "cannot read /home/me/repo/pic.png as text: invalid utf-8 sequence of 1 bytes",
  };
  assert.equal(
    whyNotShown("pic.png", binary, where),
    "pic.png is not text: there is nothing to show.",
  );

  // Another reason is the server's own, without the folder the repository is in.
  const large = { status: 422, body: "/home/me/repo/big.bin is 30 MB, too large to show" };
  assert.equal(whyNotShown("big.bin", large, where), "big.bin is 30 MB, too large to show");
  const folder = { status: 422, body: "cannot read /home/me/repo/src as text: Is a directory" };
  assert.equal(whyNotShown("src", folder, where), "cannot read src as text: Is a directory");
  assert.equal(whyNotShown("x", { status: 500, body: "git failed" }, {}), "git failed");
  assert.equal(whyNotShown("x", { status: 500, body: "" }, where), "x cannot be shown.");
});
