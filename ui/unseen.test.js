import assert from "node:assert/strict";
import { test } from "node:test";

import { hasUnseen, written } from "./unseen.js";

test("what is not drawn is written out, whatever hides it", () => {
  const hidden = {
    "a\u202eb": "a[U+202E]b",
    "a\u200db": "a[U+200D]b",
    "1\ufe0f": "1[U+FE0F]",
    "a\u3164b\u034fc": "a[U+3164]b[U+034F]c",
    "\u001b[2K": "[U+001B][2K",
    "\u{e0041}": "[U+E0041]",
  };

  for (const [text, says] of Object.entries(hidden)) assert.equal(written(text), says);
});

test("code, other scripts and emoji are left as they are", () => {
  for (const text of ["\tif (é) {\r", "你好 שלום", "👩🏽\u200d💻 ❤\ufe0f 1\ufe0f\u20e3", ""]) {
    assert.equal(written(text), text);
    assert.equal(hasUnseen(text), false);
  }
});
