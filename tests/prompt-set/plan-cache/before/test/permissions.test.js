import assert from "node:assert/strict";
import { test } from "node:test";

import { can } from "../src/permissions.js";

test("an editor writes and does not delete", async () => {
  const db = { query: async () => [{ role: "editor" }] };
  assert.equal(await can(db, "ada", "write"), true);
  assert.equal(await can(db, "ada", "delete"), false);
});
