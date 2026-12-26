import assert from "node:assert/strict";
import { test } from "node:test";

import { isLongText, movedSays, verdictOf, wordsOf } from "./pr-brief.js";

test("a description loses what was written for programs, and nothing a reader was told", () => {
  const body =
    "Bumps tokio.\n\n<details>\n<summary>Notes</summary>\nFixed\n</details>\n<br />\n\n" +
    "Then [a link](https://o.r) # here\n[//]: # (dependabot-start)\n<!-- hidden\nlines -->";
  assert.equal(
    wordsOf(body),
    "Bumps tokio.\n\n<details>\n<summary>Notes</summary>\nFixed\n</details>\n\n" +
      "Then [a link](https://o.r) # here",
  );
  assert.equal(wordsOf(null), "");

  const example = "```html\n<!-- kept -->\n```";
  assert.equal(
    wordsOf(`<!-- gone -->\n${example}\n<!-- never closed`),
    `${example}\n<!-- never closed`,
  );
});

test("a description is folded for what it shows, not for what it folds itself", () => {
  const notes = `<details><summary>Notes</summary>${"a line\n".repeat(400)}</details>`;
  assert.equal(isLongText(`Bumps tokio.\n${notes}`), false);
  assert.equal(isLongText(`${"a line\n".repeat(30)}${notes}`), true);
});

test("a file says where it was before and which mode it had, when it moved or its mode changed", () => {
  assert.equal(movedSays({ from: "old name.txt", modes: null }), "Was old name.txt");
  assert.equal(
    movedSays({ from: "a.sh", modes: ["100644", "100755"] }),
    "Was a.sh · Mode 100644 → 100755",
  );
  assert.equal(movedSays({ from: null, modes: null }), null);
});

test("the brief's head says what is known, why it is not, and ends with a review", () => {
  const pull = { kind: "pullRequest", headOid: "abc" };
  const titles = (extra, reviewed) => {
    const { title, why } = verdictOf({ ...pull, ...extra }, reviewed);

    return [title, why];
  };
  const brief = { headOid: "abc", needsReview: true, reason: "Changes a workflow" };
  assert.deepEqual(titles({ brief }), ["Needs a review", "Changes a workflow"]);
  assert.deepEqual(titles({ brief }, true), ["Reviewed", ""]);
  assert.deepEqual(titles({ aiEvalError: "no agent" }), ["Not evaluated", "no agent"]);
  assert.equal(titles({ brief: { ...brief, headOid: "old" } })[0], "Not evaluated yet");
});
