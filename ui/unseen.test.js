import assert from "node:assert/strict";
import { test } from "node:test";

import { hasUnseen, seenParts, written } from "./unseen.js";

test("what is not drawn is written out, whatever hides it", () => {
  const hidden = {
    "a\u202eb": "a[U+202E]b",
    "a\u200db": "a[U+200D]b",
    "1\ufe0f": "1[U+FE0F]",
    "a\u3164b\u034fc": "a[U+3164]b[U+034F]c",
    "\u001b[2K": "[U+001B][2K",
    "\u{e0041}": "[U+E0041]",
    "// ok\u2028steal()": "// ok[U+2028]steal()",
    "# ok\rsteal()": "# ok[U+000D]steal()",
  };

  for (const [text, says] of Object.entries(hidden)) assert.equal(written(text), says);
});

test("code, other scripts and emoji are left as they are", () => {
  const plain = [
    "\tif (é) {\r",
    "one\r\ntwo\n",
    "你好 שלום",
    "می\u200cخواهم \u06dd",
    "क्\u200dष",
    "葛\u{e0100}",
    "👩🏽\u200d💻 ❤\ufe0f ☎\ufe0e 1\ufe0f\u20e3",
    "",
  ];
  for (const text of plain) {
    assert.equal(written(text), text);
    assert.equal(hasUnseen(text), false);
  }
});

test("a mark alone in prose is left as it is, and a row of them is written out", () => {
  const left = [
    "@\u200brenovate-bot",
    "\ufeff| a |",
    "co\u00adoperate",
    "a\u200b\r\nb",
    "❤\ufe0f\u200b ok",
    "שלום!\u200f",
  ];
  for (const text of left) {
    assert.equal(written(text, true), text);
    assert.equal(hasUnseen(text), true);
  }

  assert.equal(written("ok\u200b\u200c\u200b", true), "ok[U+200B][U+200C][U+200B]");
  assert.equal(written("Limit \u200f10 - 20", true), "Limit [U+200F]10 - 20");
  assert.equal(written("a\u202eb \u{e0041}", true), "a[U+202E]b [U+E0041]");
});

test("a carriage return ends a line only where nothing follows on it", () => {
  assert.deepEqual(seenParts("// ok\r"), ["// ok\r"]);
  assert.deepEqual(seenParts("// ok\r", true), ["// ok", { char: "\r", code: "U+000D" }]);
});
