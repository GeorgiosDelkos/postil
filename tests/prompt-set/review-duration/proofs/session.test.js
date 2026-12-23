import assert from "node:assert/strict";
import { test } from "node:test";

import { isOpen, openSession } from "../src/session.js";

test("a session ends after its lifetime", () => {
  const session = openSession({ sessionLifetime: "2h" }, "ada", 0);
  assert.equal(isOpen(session, 7_199_999), true);
  assert.equal(isOpen(session, 7_200_000), false);
});
