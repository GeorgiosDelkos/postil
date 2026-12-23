import assert from "node:assert/strict";
import { test } from "node:test";

import { isOpen, openSession } from "../src/session.js";

test("a session is open right after it was opened", () => {
  const session = openSession({ sessionLifetime: "2h" }, "ada", 0);
  assert.equal(isOpen(session, 1), true);
});
