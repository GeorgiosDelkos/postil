import assert from "node:assert/strict";
import { test } from "node:test";

import { Lru } from "../src/lru.js";

test("keeps the entries used last", () => {
  const cache = new Lru(2);
  cache.set("a", 1);
  cache.set("b", 2);
  assert.equal(cache.get("a"), 1);

  cache.set("c", 3);
  assert.equal(cache.get("b"), undefined);
  assert.equal(cache.get("a"), 1);
  assert.equal(cache.size, 2);
});

test("an entry expires after its time to live", () => {
  let now = 0;
  const cache = new Lru(2, { ttl: 100, now: () => now });
  cache.set("a", 1);

  now = 99;
  assert.equal(cache.get("a"), 1);

  now = 200;
  assert.equal(cache.get("a"), undefined);
  assert.equal(cache.size, 0);
});
