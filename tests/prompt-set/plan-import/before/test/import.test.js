import assert from "node:assert/strict";
import { test } from "node:test";

import { importCategories } from "../src/import.js";
import { Store } from "../src/store.js";

test("imports categories", async () => {
  const saved = new Map();
  const db = { get: async (id) => saved.get(id), put: async (id, record) => saved.set(id, record) };
  const count = await importCategories(new Store(db), "1;Books;\n2;Novels;1\n");
  assert.equal(count, 2);
  assert.deepEqual(saved.get("2").path, ["1", "2"]);
});
