import assert from "node:assert/strict";
import test from "node:test";

import { answerWith, decisionChoices } from "./decision-options.js";

test("an option keeps the tradeoffs the implementer gave", () => {
  const decision = {
    options: [
      { option: "One shared token from an env var", tradeoffs: "Smallest server change" },
      { option: "Per-member tokens file" },
    ],
  };
  assert.deepEqual(decisionChoices(decision), [
    { option: "One shared token from an env var", tradeoffs: "Smallest server change" },
    { option: "Per-member tokens file", tradeoffs: null },
  ]);
});

test("a decision saved with plain string options still lists them", () => {
  assert.deepEqual(decisionChoices({ options: ["400", " 422 "] }), [
    { option: "400", tradeoffs: null },
    { option: "422", tradeoffs: null },
  ]);
});

test("blank or malformed options are left out", () => {
  const decision = { options: ["  ", null, { tradeoffs: "x" }, { option: "A", tradeoffs: " " }] };
  assert.deepEqual(decisionChoices(decision), [{ option: "A", tradeoffs: null }]);
  assert.deepEqual(decisionChoices(null), []);
  assert.deepEqual(decisionChoices({}), []);
});

test("a picked option is the answer, and keeps what the engineer wrote", () => {
  const decision = { options: ["By year", { option: "By member" }] };
  const first = answerWith(decision, "By year");
  assert.equal(first, "Go with: By year");
  assert.equal(answerWith(decision, "By member", first), "Go with: By member");
  assert.equal(
    answerWith(decision, "By member", "Round it up. "),
    "Round it up.\nGo with: By member",
  );

  // Another pick replaces the one before it, and nothing else.
  const own = "Round it up.\nGo with: By year, from May";
  assert.equal(
    answerWith(decision, "By member", own),
    "Round it up.\nGo with: By member, from May",
  );
  assert.equal(answerWith(decision, "By year", own), own);
  const alike = { options: ["Cap", "Cap and round"] };
  assert.equal(answerWith(alike, "Cap", "Go with: Cap and round"), "Go with: Cap");
});
