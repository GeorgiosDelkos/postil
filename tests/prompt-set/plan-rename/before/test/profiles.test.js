import assert from "node:assert/strict";
import { mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { loadProfile, saveProfile } from "../src/profiles.js";

test("a saved profile reads back", async () => {
  const folder = await mkdtemp(join(tmpdir(), "profiles-"));
  await saveProfile(folder, { id: "ada", name: "Ada" });
  assert.deepEqual(await loadProfile(folder, "ada"), { id: "ada", name: "Ada", bio: "" });
});
