import assert from "node:assert/strict";
import { test } from "node:test";

import { satisfies } from "../src/version.js";

const cases = [
  ["1.2.3", "^1.2.3", true],
  ["1.9.0", "^1.2.3", true],
  ["1.2.2", "^1.2.3", false],
  ["2.0.0", "^1.2.3", false],
  ["10.0.0", "^1.2.3", false],
  ["0.2.9", "^0.2.3", true],
  ["0.2.2", "^0.2.3", false],
  ["0.3.0", "^0.2.3", false],
  ["1.2.3", "^0.2.3", false],
  ["0.0.3", "^0.0.3", true],
  ["0.0.4", "^0.0.3", false],
  ["0.1.3", "^0.0.3", false],
  ["1.0.5", "^1.0.0", true],
  ["0.0.0", "^0.0.0", true],
];

for (const [version, range, expected] of cases) {
  test(`${version} in ${range}`, () => assert.equal(satisfies(version, range), expected));
}

test("an unknown range throws", () => {
  assert.throws(() => satisfies("1.2.3", "~1.2.3"));
  assert.throws(() => satisfies("1.2.3", "^1.2"));
});
