import assert from "node:assert/strict";
import { test } from "node:test";

import { isLongText, wordsOf } from "./markdown-view.js";
import { verdictOf } from "./pr-brief.js";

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

test("the brief's head says what is known, why it is not, and ends with a review", () => {
  const pull = { kind: "pullRequest", headOid: "abc" };
  const titles = (extra, reviewed, isContested) => {
    const { title, why } = verdictOf({ ...pull, ...extra }, reviewed, isContested);

    return [title, why];
  };
  const brief = { headOid: "abc", needsReview: true, reason: "Changes a workflow" };
  assert.deepEqual(titles({ brief }), ["Needs a review", "Changes a workflow"]);
  assert.deepEqual(titles({ brief }, true), ["Reviewed", ""]);
  assert.deepEqual(titles({ aiEvalError: "no agent" }), ["Not evaluated", "no agent"]);
  // An answer that could not be read says so, not where its text broke off.
  const broken = "invalid evaluation JSON: expected `,` at line 3 column 9";
  assert.deepEqual(titles({ aiEvalError: broken }), [
    "Not evaluated",
    "The agent's answer could not be read. Evaluate it again.",
  ]);
  const trivial = { ...brief, needsReview: false, reason: "One word" };
  assert.deepEqual(titles({ brief: trivial }), ["Trivial, no review needed", "One word"]);
  assert.deepEqual(titles({ brief: trivial }, false, true), ["Trivial", "One word"]);
  assert.deepEqual(titles({ brief: trivial, reviewAsked: true }), [
    "Trivial",
    "Your review is asked for · One word",
  ]);
  assert.equal(titles({ brief: { ...brief, headOid: "old" } })[0], "Not evaluated yet");
});
