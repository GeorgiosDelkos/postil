import assert from "node:assert/strict";
import test from "node:test";

import { hitText } from "./repo-search.js";

test("a match far into its line is shown from shortly before it", () => {
  const line = '    raise ValueError("a loan of this member cannot be renewed twice")';
  assert.equal(hitText(line, "Renewed"), '…ot be renewed twice")');
});

test("a match near the start keeps the whole line, without its indent", () => {
  assert.equal(hitText("    def renew(loan):", "renew"), "def renew(loan):");
  assert.equal(hitText("return late * FEE", "late"), "return late * FEE");
});

test("a line is cut at the match, whatever its letters, and never inside one", () => {
  assert.equal(hitText(`${"İ".repeat(30)}: needle`, "Needle"), "…İİİİ: needle");
  assert.equal(hitText("one two 📚 books here", "s here"), "…books here");
});
