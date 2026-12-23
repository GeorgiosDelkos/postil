import assert from "node:assert/strict";
import { test } from "node:test";

import { Lru } from "../src/lru.js";

test("setting a key again keeps the others", () => {
  const cache = new Lru(2);
  cache.set("a", 1);
  cache.set("b", 2);
  cache.set("b", 3);
  assert.equal(cache.get("a"), 1);
  assert.equal(cache.get("b"), 3);
});
