import assert from "node:assert/strict";
import { test } from "node:test";

import { parseCsv } from "../src/csv.js";

test("keeps commas, line breaks and spaces of a quoted field", () => {
  assert.deepEqual(parseCsv('"a, b",c\n"x\ny"," z "\n'), [
    ["a, b", "c"],
    ["x\ny", " z "],
  ]);
  assert.deepEqual(parseCsv('"x\r\ny",1\r\n'), [["x\r\ny", "1"]]);
});

test("reads doubled quotes as one", () => {
  assert.deepEqual(parseCsv('"say ""hi""",""'), [['say "hi"', ""]]);
  assert.deepEqual(parseCsv('""""'), [['"']]);
});

test("reads both line ends, and adds no row at the end", () => {
  assert.deepEqual(parseCsv("a,b\r\n1,2\r\n"), [
    ["a", "b"],
    ["1", "2"],
  ]);
  assert.deepEqual(parseCsv('a\n"b"\n'), [["a"], ["b"]]);
});

test("keeps empty fields and empty lines", () => {
  assert.deepEqual(parseCsv("a,\n,b"), [
    ["a", ""],
    ["", "b"],
  ]);
  assert.deepEqual(parseCsv("a\n\nb"), [["a"], [""], ["b"]]);
});

test("refuses a quoted field that is never closed", () => {
  assert.throws(() => parseCsv('a,"b\nc'), Error);
});
