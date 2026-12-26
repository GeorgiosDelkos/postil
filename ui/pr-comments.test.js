import assert from "node:assert/strict";
import { test } from "node:test";

import { awaitedNames, conversationsOf, reviewSays } from "./pr-comments.js";

test("comments are read by conversation, the last written in first", () => {
  const at = (id, day, extra = {}) => ({
    id,
    body: "Hm.",
    createdAt: `2026-12-${day}T10:00:00Z`,
    ...extra,
  });
  const { open, resolved } = conversationsOf([
    at("a", "01"),
    at("b", "02"),
    at("done", "03", { resolved: true }),
    at("a2", "04", { replyTo: "a" }),
    at("done2", "05", { replyTo: "done", resolved: true }),
    at("bot", "07", { body: "<!-- state: 1 -->" }),
    // Its first comment was deleted: it stands on its own.
    at("orphan", "06", { replyTo: "gone" }),
  ]);
  const ids = (talks) => talks.map((talk) => talk.map(({ id }) => id));

  assert.deepEqual(ids(open), [["orphan"], ["a", "a2"], ["b"]]);
  assert.deepEqual(ids(resolved), [["done", "done2"]]);
});

test("an approval of an earlier commit is told apart from one of what is there now", () => {
  const tone = (state, outdated) => reviewSays({ state, outdated }).tone;

  assert.equal(tone("APPROVED", false), "done");
  assert.equal(tone("APPROVED", true), "rest");
  assert.equal(tone("CHANGES_REQUESTED", true), "attention");
});

test("those whose review is awaited are named, the rest counted", () => {
  assert.equal(awaitedNames([], 0), "");
  assert.equal(awaitedNames(["ann", "leo"], 1), "@ann, @leo, 1 other");
  assert.equal(awaitedNames([], 2), "2 teams");
});
