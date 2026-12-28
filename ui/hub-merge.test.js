import assert from "node:assert/strict";
import test from "node:test";

import { stageMerges } from "./hub-merge.js";

const PULL = {
  number: 23,
  url: "https://github.com/o/r/pull/23",
  headOid: "abc",
  isDraft: false,
  updatedAt: "2026-01-01T00:00:00Z",
};

const pullItem = (extra = {}) => ({
  id: "pr:/repo::23",
  kind: "pr",
  repoPath: "/repo",
  isActiveRepo: true,
  hubItem: PULL,
  ...extra,
});

// The Merge stage's merges over `threads`, each request answered by `answer`; `log` holds what
// was asked of the server and which loads of the Hub it led to.
function mergesOver(t, { threads = {}, answer = () => new Response("{}") } = {}) {
  const log = [];
  const ui = { mergeRefusedByItem: new Map(), elsewhereThreads: new Map() };
  t.mock.method(globalThis, "fetch", (route, init) => {
    log.push([route, JSON.parse(init.body)]);

    return Promise.resolve(answer());
  });
  const { stageMerge, tellEnded, tellGone, endOf, awaitMerge } = stageMerges({
    ui,
    getActiveRepoPath: () => "/repo",
    getThreads: () => threads,
    getRunsMain: () => ({ mergeThread: (id) => log.push(["thread", id]) }),
    load: (how) => {
      log.push(["load", how]);

      return Promise.resolve();
    },
    refreshInBackground: () => {},
    render: () => {},
    say: (text) => log.push(["say", text]),
  });

  return { ui, stageMerge, tellEnded, tellGone, endOf, awaitMerge, log };
}

test("a pull request no thread merges is merged once by its number, at the head drawn, in its own repository", async (t) => {
  const { stageMerge, log } = mergesOver(t);
  const item = pullItem({ repoPath: "/other", isActiveRepo: false });
  const merge = stageMerge(item, null);
  const first = merge.run();

  // Under way, on whatever is drawn of it since: another click asks for nothing.
  assert.equal(stageMerge(item, null).record.pullRequestWork.kind, "merging");
  await stageMerge(item, null).run();
  await first;

  assert.deepEqual(log, [
    ["api/pr/merge?repo=%2Fother", { number: 23, head: "abc", method: "merge" }],
    ["load", { background: true }],
  ]);
  assert.equal(stageMerge(item, null).record, null);
});

test("a merge by number that is refused says why until the pull request moves on, and can be asked again", async (t) => {
  const answer = () => new Response("the base branch policy prohibits the merge", { status: 502 });
  const { stageMerge, log } = mergesOver(t, { answer });
  await stageMerge(pullItem(), null).run();
  const refused = stageMerge(pullItem(), null);
  assert.equal(refused.failure, "the base branch policy prohibits the merge");
  assert.equal(refused.record, null);

  // GitHub is read again: it may hold other commits, or have merged it all the same.
  assert.deepEqual(log.at(-1), ["load", { sync: true }]);

  const moved = pullItem({ hubItem: { ...PULL, headOid: "def" } });
  assert.equal(stageMerge(moved, null).failure, "");
  assert.equal(stageMerge(moved, null).head, "def");
});

test("a refused merge whose pull request left the Hub meanwhile is told, once", async (t) => {
  const answer = () => new Response("Pull request is closed", { status: 502 });
  const { stageMerge, tellEnded, log } = mergesOver(t, { answer });
  const pull = { ...PULL, repoPath: "/repo" };
  await stageMerge(pullItem({ hubItem: pull }), null).run();
  const told = () => log.filter(([what]) => what === "say").map(([, text]) => text);

  // Listed still, or its repository taken off the Hub: nothing says that it ended.
  tellEnded({ repos: [{ path: "/repo", selected: true }], items: [pull] });
  tellEnded({ repos: [{ path: "/repo", selected: false }], items: [] });
  assert.deepEqual(told(), []);

  tellEnded({ repos: [{ path: "/repo", selected: true }], items: [] });
  tellEnded({ repos: [{ path: "/repo", selected: true }], items: [] });
  assert.deepEqual(told(), [
    "PR #23 is no longer open. The merge asked for here: Pull request is closed",
  ]);
});

test("a merge asked for here is told once the Hub holds it as done, and never one that only left", (t) => {
  const { tellEnded, awaitMerge, log } = mergesOver(t);
  const pull = { ...PULL, repoPath: "/repo", repoName: "repo", title: "Bump serde" };
  const other = { ...pull, number: 24, url: "https://github.com/o/r/pull/24" };
  const told = () => log.filter(([what]) => what === "say").map(([, text]) => text);
  const read = (items, mergedHere = []) =>
    tellEnded({ repos: [{ path: "/repo", selected: true, mergedHere }], items });
  awaitMerge(pull);
  read([pull]);
  assert.deepEqual(told(), []);
  read([], [23]);
  read([], [23]);
  assert.deepEqual(told(), ["PR #23 is merged: Bump serde"]);

  // Closed on GitHub meanwhile, or merged there later, it ended in its own way.
  awaitMerge(other);
  read([]);
  read([], [24]);
  assert.equal(told().length, 1);

  // Two at once are one signal, as the second would hide the first.
  awaitMerge(pull);
  awaitMerge(other);
  read([], [23, 24]);
  assert.deepEqual(told().slice(1), ["Merged: repo #23, repo #24"]);
});

test("an item whose page is open is told of as it ends elsewhere, not as a merge made here ends it", (t) => {
  const { ui, tellEnded, tellGone, endOf, awaitMerge, log } = mergesOver(t);
  const pull = {
    ...PULL,
    kind: "pullRequest",
    repoPath: "/repo",
    repoName: "web",
    title: "Bump serde",
  };
  const issue = { ...pull, kind: "issue", number: 5, url: "https://github.com/o/r/issues/5" };
  const says = (item, { repo = {}, events = [], items = [] } = {}) => {
    log.length = 0;
    ui.data = { repos: [{ path: "/repo", selected: true, ...repo }], items, events };
    tellEnded(ui.data);
    tellGone(item);

    return log.map(([, text]) => text);
  };
  const event = (eventKind, number, timestamp, summary) => ({
    eventKind,
    number,
    timestamp,
    summary,
    repoPath: "/repo",
  });

  const now = Date.parse(PULL.updatedAt) / 1000;
  const events = [
    event("prClosedOrMerged", 23, now + 1, "PR closed without merging"),
    event("prClosedOrMerged", 23, now + 2, "PR merged"),
    event("prClosedOrMerged", 24, now + 3, "PR closed or merged"),
    event("issueClosed", 5, now + 3, "Issue closed"),
  ];
  assert.deepEqual(says(pull, { events }), ["PR merged · web #23: Bump serde"]);
  assert.deepEqual(says(issue, { events }), ["Issue closed · web #5: Bump serde"]);

  // A merge Postil found on GitHub has no event, but its record.
  const closes = { ...issue, linkedPr: { number: 23 } };
  const repo = { mergedHere: [23] };
  assert.deepEqual(says(pull, { repo }), ["PR merged · web #23: Bump serde"]);
  assert.deepEqual(says(closes, { repo }), ["Issue closed · web #5: Bump serde"]);

  // No end known of it (past the end of a long list), listed still, or its repository taken off.
  assert.deepEqual(says(pull), []);
  assert.deepEqual(says(pull, { events, items: [pull] }), []);
  assert.deepEqual(says(pull, { events, repo: { selected: false } }), []);

  // A merge asked for here says so itself, once, whatever it ended.
  awaitMerge(pull);
  assert.deepEqual(says(issue, { events, repo }), ["PR #23 is merged: Bump serde"]);
  assert.deepEqual(says(pull, { events, repo }), []);
  assert.deepEqual(says(closes, { events, repo }), []);
  assert.equal(endOf(pull), "PR merged");

  // Opened again and changed since: how it ended before is not why it is gone now.
  ui.data = { ...ui.data, repos: [{ path: "/repo" }], events };
  const before = { ...pull, updatedAt: new Date((now + 60) * 1000).toISOString() };
  assert.equal(endOf(before), "");
  assert.equal(endOf(pull), "PR merged");
});

test("a refusal is not told of a pull request merged since, from any item that shows it", async (t) => {
  t.mock.timers.enable({ apis: ["Date"] });
  let status = 502;
  const answer = () => new Response("refused", { status });
  const { stageMerge, tellEnded, log } = mergesOver(t, { answer });
  const pull = { ...PULL, repoPath: "/repo", title: "Close the reader" };
  const issue = pullItem({ id: "issue:/repo::5", kind: "issue", linkedPrItem: pull });
  const left = { repos: [{ path: "/repo", selected: true }], items: [] };
  await stageMerge(issue, null).run();
  status = 200;
  await stageMerge(pullItem({ hubItem: pull }), null).run();
  tellEnded({ ...left, repos: [{ ...left.repos[0], mergedHere: [23] }] });
  const told = () => log.filter(([what]) => what === "say").map(([, text]) => text);
  assert.deepEqual(told(), ["PR #23 is merged: Close the reader"]);

  // Refused long ago, it was merged or closed by someone else.
  status = 502;
  await stageMerge(issue, null).run();
  t.mock.timers.tick(61_000);
  tellEnded(left);
  assert.equal(told().length, 1);
});

test("the thread that opened the pull request merges it, never one that holds another or none", async (t) => {
  const pullOf = (number) => ({ url: `https://github.com/o/r/pull/${number}`, state: "open" });
  const threads = {
    R1: { id: "R1", state: "open", pullRequest: pullOf(23) },
    R2: { id: "R2", state: "open", pullRequest: pullOf(24) },
    R3: { id: "R3", state: "discarded", pullRequest: null },
  };
  const { stageMerge, log } = mergesOver(t, { threads });
  const issue = pullItem({ kind: "issue", hubItem: { number: 5 }, linkedPrItem: PULL });
  assert.equal(stageMerge(issue, "pipeline:R1").id, "R1");
  await stageMerge(issue, "pipeline:R1").run();
  assert.deepEqual(log, [["thread", "R1"]]);

  assert.equal(stageMerge(issue, "pipeline:R2").id, "#23");
  assert.equal(stageMerge(issue, "thread:R3").id, "#23");
});

test("a pull request the Hub does not list, or with no head known, has no merge by its number", (t) => {
  const { stageMerge } = mergesOver(t);
  assert.equal(stageMerge(pullItem({ hubItem: null }), null), null);
  assert.equal(stageMerge(pullItem({ hubItem: { ...PULL, headOid: null } }), null), null);
});
