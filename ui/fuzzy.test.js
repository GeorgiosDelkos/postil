// Run with `node --test 'ui/*.test.js'` (Node's built-in runner: the page has no npm packages).
// `cargo test` runs it too, through tests/page_logic.rs.

import assert from "node:assert/strict";
import { test } from "node:test";

import { lowerAligned, preparePaths, rank, splitLine } from "./fuzzy.js";

const paths = (results) => results.map((result) => result.path);

test("only paths that contain the query's characters in order match", () => {
  const files = ["src/shell.rs", "src/repo.rs", "docs/design.md"];

  assert.deepEqual(paths(rank("shl", files, 10)), ["src/shell.rs"]);
  assert.deepEqual(paths(rank("lhs", files, 10)), []);
  assert.deepEqual(paths(rank("zzz", files, 10)), []);
});

test("an empty or blank query matches nothing", () => {
  assert.deepEqual(rank("", ["a.rs"], 10), []);
  assert.deepEqual(rank("   ", ["a.rs"], 10), []);
});

test("matching ignores case and spaces in the query", () => {
  assert.deepEqual(paths(rank("READ me", ["README.md"], 10)), ["README.md"]);
  assert.deepEqual(paths(rank("readme", ["README.md"], 10)), ["README.md"]);
});

test("a match in the file name outranks a match in the directories", () => {
  const files = ["shell/notes/a.txt", "src/shell.rs"];

  assert.deepEqual(paths(rank("shell", files, 10)), ["src/shell.rs", "shell/notes/a.txt"]);
});

test("adjacent characters outrank the same characters scattered", () => {
  const files = ["src/a_b_c.rs", "src/abc.rs"];

  assert.deepEqual(paths(rank("abc", files, 10)), ["src/abc.rs", "src/a_b_c.rs"]);
});

test("the start of a word outranks its middle", () => {
  const files = ["src/preview.rs", "src/view.rs"];

  assert.deepEqual(paths(rank("view", files, 10)), ["src/view.rs", "src/preview.rs"]);
});

test("the shorter of two equal matches comes first", () => {
  const files = ["src/deeply/nested/main.rs", "src/main.rs"];

  assert.deepEqual(paths(rank("main", files, 10)), ["src/main.rs", "src/deeply/nested/main.rs"]);
});

test("the limit caps the results after ranking", () => {
  const files = ["a/x1.rs", "a/x2.rs", "x.rs"];

  assert.deepEqual(paths(rank("x", files, 1)), ["x.rs"]);
});

test("positions index the matched characters, in order", () => {
  const files = ["src/acp/connection.rs", "tests/fakeAgent.rs", "Cargo.toml", "ui/app.css"];

  for (const query of ["conn", "fa", "car", "ac", "s", "rs"]) {
    const matches = rank(query, files, 10);
    // Every query matches at least one file, so the checks below cannot pass by not running.
    assert.ok(matches.length > 0, query);
    for (const { path, positions } of matches) {
      const marked = positions.map((index) => path[index].toLowerCase()).join("");
      assert.equal(marked, query, `${query} in ${path}`);
      const increasing = positions.every((index, i) => i === 0 || index > positions[i - 1]);
      assert.ok(increasing, `${query} in ${path}: ${positions}`);
    }
  }
});

test("a path whose lowercase is longer still marks the characters typed", () => {
  // "İ".toLowerCase() is two code units; positions index the path itself.
  const [found] = rank("ab", ["İİ/xab.js"], 5);
  assert.equal(found.path, "İİ/xab.js");
  assert.deepEqual(
    found.positions.map((at) => found.path[at]),
    ["a", "b"],
  );
  assert.equal(lowerAligned("İA/b").length, "İA/b".length);
  assert.equal(lowerAligned("ABC"), "abc");
  const [prepared] = rank("ab", preparePaths(["İİ/xab.js"]), 5);
  assert.deepEqual(prepared.positions, found.positions);
});

test("a trailing `:N` is a line, split off the text to find", () => {
  assert.deepEqual(splitLine(" fees.py:22 "), { text: "fees.py", line: 22 });
  assert.deepEqual(splitLine("a:1:2"), { text: "a:1", line: 2 });
  assert.deepEqual(splitLine("fees.py"), { text: "fees.py", line: null });
  assert.deepEqual(splitLine(":22"), { text: ":22", line: null });
  assert.deepEqual(splitLine("fees.py:"), { text: "fees.py:", line: null });
});
