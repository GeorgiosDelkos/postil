import assert from "node:assert/strict";
import test from "node:test";

import { pushedText, repoNameFor } from "./publish-sheet.js";

test("a folder's name is offered as one GitHub takes", () => {
  assert.equal(repoNameFor("my-tool_2.rs"), "my-tool_2.rs");
  assert.equal(repoNameFor("My Tool (new)"), "My-Tool-new");
  assert.equal(repoNameFor(".dotfiles"), "dotfiles");
  assert.equal(repoNameFor("日本"), "");
});

test("the sheet says what is pushed, and that uncommitted work is not", () => {
  const repo = { branch: "main", localOnly: { hasCommits: true }, fileStatus: {} };
  assert.match(pushedText(repo), /^Branch main is pushed/);
  assert.doesNotMatch(pushedText(repo), /not committed/);
  assert.match(pushedText({ ...repo, fileStatus: { "a.rs": "M" } }), /not committed stay/);
  assert.match(pushedText({ ...repo, branch: "" }), /starts empty/);
  assert.match(pushedText({ ...repo, localOnly: { hasCommits: false } }), /Nothing is committed/);
});
