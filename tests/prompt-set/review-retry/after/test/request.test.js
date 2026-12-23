import assert from "node:assert/strict";
import { test } from "node:test";

import { request } from "../src/request.js";

const quick = { retries: 2, delay: 1 };

test("gives the answer", async () => {
  const answer = await request(async () => ({ status: 200, body: "ok" }), {});
  assert.equal(answer.body, "ok");
});

test("tries again when the server is briefly away", async () => {
  const statuses = [503, 502, 200];
  const answer = await request(async () => ({ status: statuses.shift() }), {}, quick);
  assert.equal(answer.status, 200);
});

test("passes on the last failure", async () => {
  let sent = 0;
  const send = async () => {
    sent += 1;

    return { status: 503 };
  };
  assert.equal((await request(send, {}, quick)).status, 503);
  assert.equal(sent, 3);
});

test("does not repeat a request that was answered", async () => {
  let sent = 0;
  const send = async () => {
    sent += 1;

    return { status: 404 };
  };
  assert.equal((await request(send, {}, quick)).status, 404);
  assert.equal(sent, 1);
});
