import test from "node:test";
import assert from "node:assert/strict";

import { eventDotTone, eventIsAlert, repoSays } from "./hub-sheets.js";

test("an agent that waits for the engineer, or was stopped for want of an answer, is an alert", () => {
  for (const eventKind of ["agentWaits", "agentStopped", "prCiFailed"]) {
    assert.equal(eventIsAlert({ eventKind, priority: "P2" }), true, eventKind);
  }
  assert.equal(eventIsAlert({ eventKind: "prUpdated", priority: "P2" }), false);
});

// #364: an entry's words and dot are red for what it says, never for its item's priority.
test("an issue opened or updated is no alert, and its dot is not red, even of a P0 item", () => {
  for (const eventKind of ["issueOpened", "issueUpdated", "prUpdated"]) {
    const event = { eventKind, priority: "P0", read: false };
    assert.equal(eventIsAlert(event), false, eventKind);
    assert.equal(eventDotTone(event), "work", eventKind);
    assert.equal(eventDotTone({ ...event, priority: "P2" }), "work", eventKind);
    assert.equal(eventDotTone({ ...event, read: true }), "rest", eventKind);
  }
  assert.equal(eventDotTone({ eventKind: "agentWaits", priority: "P3", read: false }), "fail");
});

test("an agent that ran a gated call without asking is an alert, read or not", () => {
  const entry = {
    eventKind: "agentUnasked",
    priority: "P3",
    read: false,
    summary: "An agent ran \u201cgit push origin HEAD\u201d without asking Postil",
  };
  assert.equal(eventIsAlert(entry), true);
  assert.equal(eventIsAlert({ ...entry, read: true }), true);
});

test("a repository with more open items than one read gives says that there are more", () => {
  const items = (count) =>
    Array.from({ length: count }, (_, at) => ({ kind: "issue", number: at + 1 }));
  const repo = { selected: true };

  assert.equal(repoSays(repo, items(100)), "100");
  assert.equal(repoSays(repo, items(101)), "101+");
  // One created here since is not of GitHub's list.
  assert.equal(repoSays(repo, [...items(100), { kind: "issue", createdHere: true }]), "101");
});
