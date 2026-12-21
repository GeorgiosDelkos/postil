import assert from "node:assert/strict";
import test from "node:test";

import { blockerOf } from "./blocked.js";
import { buildUnifiedHubModel } from "./hub-model.js";
import { lanesOf, orderLanes } from "./line-model.js";

const api4 = {
  source: "reference",
  reference: "postil-playground-api#4",
  url: "https://github.com/GeorgiosDelkos/postil-playground-api/issues/4",
};

test("what blocks an issue is said by its first blocking issue, linked, and in full in its title", () => {
  assert.equal(blockerOf(null), null);
  assert.equal(blockerOf({ kind: "issue", blockedBy: [] }), null);
  assert.equal(blockerOf({ kind: "pullRequest", blockedBy: [api4] }), null, "issues only");
  assert.deepEqual(blockerOf({ kind: "issue", blockedBy: [api4] }), {
    text: "Blocked by postil-playground-api#4",
    url: api4.url,
    title: "Blocked by postil-playground-api#4",
  });
  const label = { source: "label", reference: "blocked" };
  const native = { source: "dependency", reference: "#7", url: "https://github.com/o/r/issues/7" };
  const secret = {
    source: "reference",
    reference: "secret#1",
    url: "https://github.com/GeorgiosDelkos/secret/issues/1",
    unknown: true,
  };
  assert.deepEqual(blockerOf({ kind: "issue", blockedBy: [label] }), {
    text: "Blocked",
    url: null,
    title: "Blocked by the label “blocked”",
  });
  const all = blockerOf({ kind: "issue", blockedBy: [label, secret, native] });
  assert.equal(all.text, "Blocked by secret#1 (unknown) +1");
  assert.equal(all.url, secret.url);
  assert.equal(
    all.title,
    "Blocked by the label “blocked”, secret#1 (Postil cannot read it, so it counts as open), " +
      "#7 (a GitHub dependency)",
  );

  // A new issue whose dependencies no query read is held, with no page to link.
  const unread = {
    source: "dependency",
    reference: "GitHub's issue dependencies, not read",
    unknown: true,
  };
  assert.deepEqual(blockerOf({ kind: "issue", blockedBy: [unread] }), {
    text: "Blocked by GitHub's issue dependencies, not read",
    url: null,
    title: "Blocked by GitHub's issue dependencies, not read (so it is held)",
  });
});

// postil-playground-web#6, blocked on postil-playground-api#4: Up next says so, linked, and
// stands after what is ready to start, whatever its priority.
test("a blocked issue in Up next says what blocks it and stands after what is ready", () => {
  const issue = (number, extra = {}) => ({
    repoPath: "/web",
    repoName: "web",
    kind: "issue",
    number,
    title: `Issue ${number}`,
    url: `https://github.com/o/web/issues/${number}`,
    priority: "P1",
    priorityScore: number === 6 ? 90 : 10,
    recommendedLane: "easy",
    createdAt: "2026-12-01T00:00:00Z",
    ...extra,
  });
  const model = buildUnifiedHubModel({
    hubView: {
      repos: [{ path: "/web", name: "web", selected: true }],
      items: [issue(6, { blockedBy: [api4] }), issue(2)],
    },
    activeRepoPath: "/web",
  });
  const lanes = orderLanes(lanesOf(model, { nowMs: Date.parse("2026-12-02T00:00:00Z") }));
  assert.deepEqual(
    lanes.map((lane) => [lane.number, lane.group]),
    [
      [2, "next"],
      [6, "next"],
    ],
  );
  const [ready, blocked] = lanes;
  assert.equal(ready.blocked, null);
  assert.equal(blocked.blocked.text, "Blocked by postil-playground-api#4");
  assert.equal(blocked.blocked.url, api4.url);
  assert.equal(blocked.why, "Blocked by postil-playground-api#4");
  const triage = model.byId.get("issue:/web::6").timeline.stages.find((s) => s.id === "triage");
  assert.equal(triage.actionHint, "Start anyway →");
  assert.ok(triage.chips.some((chip) => chip.label === "Blocked"));

  // Once work on it began, it no longer says so in Up next.
  const started = buildUnifiedHubModel({
    hubView: {
      repos: [{ path: "/web", name: "web", selected: true }],
      items: [issue(6, { blockedBy: [api4], linkedPr: { number: 9, url: "u", isDraft: true } })],
    },
    activeRepoPath: "/web",
  });
  assert.equal(lanesOf(started)[0].blocked, null);
});
