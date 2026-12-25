import assert from "node:assert/strict";
import test from "node:test";

import { hitText } from "./repo-search.js";

test("a match far into its line is shown from shortly before it", () => {
  const line = '    raise ValueError("a loan of this member cannot be renewed twice")';
  assert.equal(hitText(line, "Renewed"), '…ember cannot be renewed twice")');
});

test("a match near the start keeps the whole line, without its indent", () => {
  assert.equal(hitText("    def renew(loan):", "renew"), "def renew(loan):");
});
