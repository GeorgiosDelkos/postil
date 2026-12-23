import assert from "node:assert/strict";
import { test } from "node:test";

import { request } from "../src/request.js";

test("tries again when the connection fails", async () => {
  let sent = 0;
  const send = async () => {
    sent += 1;
    if (sent < 3) throw new Error("connection reset");

    return { status: 200 };
  };
  const answer = await request(send, {}, { retries: 2, delay: 1 });
  assert.equal(answer.status, 200);
});
