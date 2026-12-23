import assert from "node:assert/strict";
import { test } from "node:test";

import { Lru } from "../src/lru.js";

test("a read leaves the expiry as it was", () => {
  let now = 0;
  const cache = new Lru(2, { ttl: 100, now: () => now });
  cache.set("a", 1);

  now = 60;
  assert.equal(cache.get("a"), 1);

  now = 120;
  assert.equal(cache.get("a"), undefined);
});
