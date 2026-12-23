import assert from "node:assert/strict";
import { test } from "node:test";

import { satisfies } from "../src/version.js";

test("exact versions and lower bounds", () => {
  assert.equal(satisfies("1.2.3", "1.2.3"), true);
  assert.equal(satisfies("1.2.4", "1.2.3"), false);
  assert.equal(satisfies("1.10.0", ">=1.9.9"), true);
  assert.equal(satisfies("1.2.2", ">=1.2.3"), false);
  assert.throws(() => satisfies("1.2.3", "latest"));
});
