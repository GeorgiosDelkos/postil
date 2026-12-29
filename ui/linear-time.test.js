import assert from "node:assert/strict";
import test from "node:test";

import { assertLinear } from "../tests/e2e/linear-time.js";

test("work that grows with the square of the text is told from work that grows with it", () => {
  let steps = 0;
  const once = (text) => {
    for (let at = 0; at < text.length * 200; at += 1) steps += at % 3;
  };
  const eachForEach = (text) => {
    for (let at = 0; at < text.length; at += 1) {
      for (let other = 0; other < text.length; other += 1) steps += other % 3;
    }
  };
  const make = (n) => "x".repeat(n);

  assertLinear(once, make, 8000);
  assert.throws(() => assertLinear(eachForEach, make, 8000), /4 times the text took/);
  assert.ok(steps > 0);
});
