import assert from "node:assert/strict";
import { test } from "node:test";

import { saidSince } from "./gate-comments.js";

test("what was said after a plan's comments were read is told, the newest first", () => {
  const at = Date.parse("2026-12-28T10:00:00Z") / 1000;
  const said = (createdAt, body) => ({ createdAt: `2026-12-28T${createdAt}Z`, body });
  const comments = [
    said("09:59:59", "before"),
    said("10:00:00", "as it was read"),
    said("10:05:00", "<!-- postil-plan:P1 -->\nThe plan"),
    said("10:06:00", "<!-- a bot's note to itself -->"),
    said("11:00:00", "Use a map"),
  ];
  assert.deepEqual(
    saidSince(comments, at).map(({ body }) => body),
    ["Use a map", "as it was read"],
  );
  // Never read for the plan, all of them are news.
  assert.equal(saidSince(comments, 0).length, 3);
});
