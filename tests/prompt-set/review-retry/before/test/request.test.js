import assert from "node:assert/strict";
import { test } from "node:test";

import { request } from "../src/request.js";

test("gives the answer", async () => {
  const answer = await request(async () => ({ status: 200, body: "ok" }), {});
  assert.equal(answer.body, "ok");
});
