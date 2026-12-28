import assert from "node:assert/strict";
import test from "node:test";

import { runStore } from "./run-store.js";

// Lets the failed fetches settle; setImmediate is not one of the mocked timers.
const settle = () => new Promise((resolve) => setImmediate(resolve));

test("failed fetches keep one retry waiting, not one per failure", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let fetches = 0;
  t.mock.method(globalThis, "fetch", async () => {
    fetches += 1;
    throw new Error("offline");
  });
  const errors = [];
  // The store draws only after a fetch succeeds, and these all fail.
  const store = runStore({
    render: () => assert.fail("nothing to draw"),
    onChange: () => assert.fail("no run changed"),
    onLoaded: () => assert.fail("no run was read"),
    onError: (text) => errors.push(text),
  });

  // The first failure waits 1 s to retry; a second, before then, waits 2 s and replaces it.
  await store.sync();
  await store.sync();
  assert.equal(fetches, 2);
  t.mock.timers.tick(1000);
  await settle();
  assert.equal(fetches, 2, "the first retry was replaced by the second");
  t.mock.timers.tick(1000);
  await settle();
  assert.equal(fetches, 3);
  assert.deepEqual(errors, ["offline"], "told once, not at each try");
});

test("a failed read is taken back once one succeeds, and told again when they fail anew", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let down = "offline";
  t.mock.method(globalThis, "fetch", async (url) => {
    if (down) throw new Error(down);

    return Response.json(url === "api/runs" ? { runs: [] } : null);
  });
  const said = [];
  const store = runStore({
    render() {},
    onChange() {},
    onLoaded() {},
    onError: (text) => {
      said.push(text);

      return () => said.push(`${text}: over`);
    },
  });

  await store.sync();
  await store.sync();
  down = null;
  await store.sync();
  await store.sync();
  assert.deepEqual(said, ["offline", "offline: over"]);

  // Down again, then for another reason.
  said.length = 0;
  down = "offline";
  await store.sync();
  down = "no such project";
  await store.sync();
  assert.deepEqual(said, ["offline", "offline: over", "no such project"]);
});

test("a later reply updates the run and keeps its notes and prompt, which it leaves out", async (t) => {
  const replies = {
    "api/run?after=0": {
      id: "R1",
      notes: ["N1"],
      prompt: "p",
      status: "running",
      total: 1,
      entries: ["a"],
    },
    "api/run?after=1": { id: "R1", status: "ended", total: 2, entries: ["b"] },
    "api/runs": { runs: ["R1"] },
  };
  t.mock.method(globalThis, "fetch", async (url) => new Response(JSON.stringify(replies[url])));
  const store = runStore({
    render() {},
    onChange() {},
    onLoaded() {},
    onError: (text) => assert.fail(text),
  });

  await store.sync();
  await store.sync();
  assert.deepEqual(store.run(), {
    id: "R1",
    notes: ["N1"],
    prompt: "p",
    status: "ended",
    total: 2,
    entries: ["a", "b"],
  });
});

test("the run the latest replaced, once ended, is kept and not read again", async (t) => {
  const r1 = { id: "R1", notes: ["N1"], prompt: "p", status: "ended", total: 1, entries: ["a"] };
  const r2 = { id: "R2", notes: ["N2"], prompt: "q", status: "running", total: 1, entries: ["b"] };
  let latest = r1;
  const asked = [];
  t.mock.method(globalThis, "fetch", async (url) => {
    asked.push(url);
    if (url === "api/runs") return new Response(JSON.stringify({ runs: [latest.id, "R1"] }));
    return new Response(JSON.stringify(latest));
  });
  const store = runStore({
    render() {},
    onChange() {},
    onLoaded() {},
    onError: (text) => assert.fail(text),
  });
  await store.sync();
  const first = store.run();
  latest = r2;
  await store.sync();
  assert.equal(store.run().id, "R2");
  // The same view, so what was folded from its entries is kept too (run-fold.js, `foldRun`).
  assert.equal(store.byId("R1"), first);
  assert.ok(!asked.includes("api/run?id=R1"), "an ended run's whole log is not read again");
});

test("a memory draft's thread is busy while the draft runs, and free once it ended", async (t) => {
  const r1 = { id: "R1", notes: ["N1"], prompt: "p", status: "ended", total: 0, entries: [] };
  let draft = { id: "R2", status: "running", total: 0, entries: [], remember: { of: "R1" } };
  let live = [];
  t.mock.method(globalThis, "fetch", async (url) => {
    const reply = url.startsWith("api/runs")
      ? { runs: live.length ? ["R2", "R1"] : ["R1"], live }
      : url.startsWith("api/run?id=R2")
        ? draft
        : r1;
    return new Response(JSON.stringify(reply));
  });
  const store = runStore({
    render() {},
    onChange() {},
    onLoaded() {},
    onError: (text) => assert.fail(text),
  });
  await store.sync();
  assert.equal(store.threadLive("R1"), false);

  // The draft never becomes the latest run: `started` reads the list itself.
  live = [{ id: "R2", thread: "R1" }];
  await store.started();
  assert.equal(store.threadLive("R1"), true);
  assert.equal(store.run().id, "R1");

  // Its end's nudge: the list read last still names it.
  draft = { ...draft, status: "ended" };
  await store.sync();
  assert.equal(store.threadLive("R1"), false);
});

test("a live run of another thread is followed while there is no latest run, as an analysis", async (t) => {
  // An analysis is never the latest run: `api/run` answers null all along.
  const analysis = { id: "R1", status: "running", total: 1, entries: ["a"], analysis: {} };
  const replies = new Map([
    ["api/run?after=0", null],
    ["api/runs", { runs: ["R1"], live: [{ id: "R1", thread: "R1" }] }],
    ["api/run?id=R1&after=0", analysis],
    ["api/run?id=R1&after=1", { ...analysis, status: "ended", total: 2, entries: ["b"] }],
  ]);
  t.mock.method(globalThis, "fetch", async (url) => new Response(JSON.stringify(replies.get(url))));
  const ended = [];
  const store = runStore({
    render() {},
    onChange: (_run, _previous, { liveEnded }) => ended.push(liveEnded),
    onLoaded() {},
    onError: (text) => assert.fail(text),
  });

  await store.started();
  assert.equal(store.byId("R1").status, "running");

  // The nudge of its next entry: the list is not stale, and still the run is read again.
  await store.sync();
  assert.equal(store.byId("R1").status, "ended");
  assert.deepEqual(store.byId("R1").entries, ["a", "b"]);
  // The page is told when it ended, and only then: it refreshes, and checks HEAD again.
  assert.deepEqual(ended, [false, true]);
});

test("a pass that fails as a send starts another thread leaves the earlier run listed once", async (t) => {
  // The failed pass's retry is not waited for.
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const r1 = { id: "R1", status: "running", total: 1, entries: ["a"] };
  const r2 = { id: "R2", status: "running", total: 1, entries: ["x"] };
  let live = [{ id: "R1", thread: "R1" }];
  let r1Fails = false;
  t.mock.method(globalThis, "fetch", async (url) => {
    if (url === "api/runs") return new Response(JSON.stringify({ runs: ["R2", "R1"], live }));
    if (url === "api/run?after=0") return new Response(JSON.stringify(r1));
    // R2 started: the latest is another run, read whole.
    if (url === "api/run?after=1") return new Response(JSON.stringify({ ...r2, entries: [] }));
    if (url === "api/run") return new Response(JSON.stringify(r2));
    if (url.startsWith("api/run?id=R1") && r1Fails) return new Response("down", { status: 502 });

    return new Response(JSON.stringify(r1));
  });
  const errors = [];
  const store = runStore({
    render() {},
    onChange() {},
    onLoaded() {},
    onError: (text) => errors.push(text),
  });
  await store.sync();
  assert.deepEqual(
    store.liveRuns().map((run) => run.id),
    ["R1"],
  );

  // The pass that finds R2 the latest fails as it follows R1: R1 is the latest again, once.
  live = [
    { id: "R1", thread: "R1" },
    { id: "R2", thread: "R2" },
  ];
  r1Fails = true;
  await store.sync();
  assert.deepEqual(errors, ["down"]);
  assert.equal(store.run().id, "R1");
  assert.deepEqual(
    store.liveRuns().map((run) => run.id),
    ["R1"],
    "not as the latest and as a live run beside it",
  );
});

test("a live run that ended after forget() is read final and reported", async (t) => {
  const analysis = { id: "R1", status: "running", total: 1, entries: ["a"], analysis: {} };
  let live = [{ id: "R1", thread: "R1" }];
  const replies = new Map([
    ["api/run?after=0", null],
    ["api/run?id=R1&after=0", analysis],
    ["api/run?id=R1&after=1", { ...analysis, status: "ended", total: 2, entries: ["b"] }],
  ]);
  t.mock.method(globalThis, "fetch", async (url) => {
    const reply = url === "api/runs" ? { runs: ["R1"], live } : replies.get(url);
    return new Response(JSON.stringify(reply));
  });
  const ended = [];
  const store = runStore({
    render() {},
    onChange: (_run, _previous, { liveEnded }) => ended.push(liveEnded),
    onLoaded() {},
    onError: (text) => assert.fail(text),
  });

  await store.started();
  assert.equal(store.byId("R1").status, "running");

  // The window's focus forgets what may have changed; R1 ends, and the list no longer names it.
  store.forget();
  live = [];
  await store.sync();
  assert.equal(store.byId("R1").status, "ended");
  assert.deepEqual(ended, [false, true]);
});

test("knownViews is read-only and does not trigger fetches for uncached run ids", async (t) => {
  const ids = Array.from({ length: 50 }, (_, i) => `R${50 - i}`);
  const fetched = [];
  t.mock.method(globalThis, "fetch", async (url) => {
    fetched.push(url);
    if (url === "api/runs") return new Response(JSON.stringify({ runs: ids, live: [] }));
    return new Response(
      JSON.stringify({ id: "R50", notes: [], prompt: "", status: "ended", total: 0, entries: [] }),
    );
  });
  const store = runStore({
    render() {},
    onChange() {},
    onLoaded() {},
    onError: (text) => assert.fail(text),
  });
  await store.sync();
  const countAfterSync = fetched.length;
  const views = store.knownViews();
  assert.equal(views.length, 1);
  assert.equal(views[0].id, "R50");
  assert.equal(fetched.length, countAfterSync, "knownViews must not trigger byId fetches");
});

test("sync coalesces rapid intra-run streaming notifications into one animation frame when rAF is present", async (t) => {
  const frames = new Map();
  let nextId = 1;
  const prevRaf = globalThis.requestAnimationFrame;
  const prevCancel = globalThis.cancelAnimationFrame;
  globalThis.requestAnimationFrame = (fn) => {
    const id = nextId++;
    frames.set(id, fn);
    return id;
  };
  globalThis.cancelAnimationFrame = (id) => {
    frames.delete(id);
  };
  t.after(() => {
    globalThis.requestAnimationFrame = prevRaf;
    globalThis.cancelAnimationFrame = prevCancel;
  });

  const replies = {
    "api/run?after=0": {
      id: "R1",
      notes: ["N1"],
      prompt: "p",
      status: "running",
      total: 1,
      entries: ["a"],
    },
    "api/run?after=1": { id: "R1", status: "running", total: 2, entries: ["b"] },
    "api/run?after=2": { id: "R1", status: "running", total: 3, entries: ["c"] },
    "api/runs": { runs: ["R1"] },
  };
  t.mock.method(globalThis, "fetch", async (url) => new Response(JSON.stringify(replies[url])));
  let renders = 0;
  const changes = [];
  const store = runStore({
    render: () => {
      renders += 1;
    },
    onChange: (run, previous, meta) => {
      changes.push({
        id: run.id,
        total: run.total,
        status: run.status,
        prevTotal: previous?.total ?? null,
        meta,
      });
    },
    onLoaded() {},
    onError: (text) => assert.fail(text),
  });

  // Initial load transitions null -> R1 and flushes synchronously.
  await store.sync();
  assert.equal(renders, 1);
  assert.equal(frames.size, 0);

  // Two rapid intra-run streaming updates coalesce into one scheduled animation frame.
  await store.sync();
  await store.sync();
  assert.equal(renders, 1, "intra-run streaming updates wait for the scheduled animation frame");
  assert.equal(frames.size, 1, "two rapid streaming syncs schedule only one frame");
  const [id, fn] = frames.entries().next().value;
  frames.delete(id);
  fn();
  assert.equal(renders, 2);
  assert.deepEqual(changes, [
    { id: "R1", total: 1, status: "running", prevTotal: null, meta: { liveEnded: false } },
    { id: "R1", total: 3, status: "running", prevTotal: 1, meta: { liveEnded: false } },
  ]);
});

test("sync flushes status and run-ID transitions synchronously and cancels pending rAF", async (t) => {
  const frames = new Map();
  let nextId = 1;
  const prevRaf = globalThis.requestAnimationFrame;
  const prevCancel = globalThis.cancelAnimationFrame;
  globalThis.requestAnimationFrame = (fn) => {
    const id = nextId++;
    frames.set(id, fn);
    return id;
  };
  globalThis.cancelAnimationFrame = (id) => {
    frames.delete(id);
  };
  t.after(() => {
    globalThis.requestAnimationFrame = prevRaf;
    globalThis.cancelAnimationFrame = prevCancel;
  });

  let runReply = {
    id: "R1",
    notes: ["N1"],
    prompt: "p",
    status: "running",
    total: 1,
    entries: ["a"],
  };
  let runsList = ["R1"];
  t.mock.method(globalThis, "fetch", async (url) => {
    if (url === "api/runs") return new Response(JSON.stringify({ runs: runsList }));
    return new Response(JSON.stringify(runReply));
  });
  let renders = 0;
  const changes = [];
  const store = runStore({
    render: () => {
      renders += 1;
    },
    onChange: (run, previous, meta) => {
      changes.push({
        id: run.id,
        status: run.status,
        prevId: previous?.id ?? null,
        prevStatus: previous?.status ?? null,
        prevTotal: previous?.total ?? null,
        meta,
      });
    },
    onLoaded() {},
    onError: (text) => assert.fail(text),
  });

  // 1. Initial sync (null -> R1 running): synchronous.
  await store.sync();
  assert.equal(renders, 1);

  // 2. Intra-run streaming update (R1 running -> R1 running): deferred to rAF.
  runReply = { id: "R1", status: "running", total: 2, entries: ["b"] };
  await store.sync();
  assert.equal(renders, 1);
  assert.equal(frames.size, 1);

  // 3. Status transition (R1 running -> R1 ended): cancels pending rAF and flushes synchronously
  //    with the pending previous snapshot preserved.
  runReply = { id: "R1", status: "ended", total: 3, entries: ["c"] };
  await store.sync();
  assert.equal(frames.size, 0, "pending rAF is cancelled on status transition");
  assert.equal(renders, 2);

  // 4. Run-ID transition (R1 ended -> R2 running): flushes synchronously.
  runsList = ["R2", "R1"];
  runReply = {
    id: "R2",
    notes: ["N2"],
    prompt: "p2",
    status: "running",
    total: 1,
    entries: ["x"],
  };
  await store.sync();
  assert.equal(frames.size, 0);
  assert.equal(renders, 3);
  assert.deepEqual(changes, [
    {
      id: "R1",
      status: "running",
      prevId: null,
      prevStatus: null,
      prevTotal: null,
      meta: { liveEnded: false },
    },
    {
      id: "R1",
      status: "ended",
      prevId: "R1",
      prevStatus: "running",
      prevTotal: 1,
      meta: { liveEnded: false },
    },
    {
      id: "R2",
      status: "running",
      prevId: "R1",
      prevStatus: "ended",
      prevTotal: 3,
      meta: { liveEnded: false },
    },
  ]);
});

test("a draw that needs more runs than the cache holds reads each once, not in a loop", async (t) => {
  const fetched = [];
  t.mock.method(globalThis, "fetch", async (url) => {
    fetched.push(url);
    const id = new URL(url, "postil://localhost/").searchParams.get("id");
    return new Response(
      JSON.stringify({ id, notes: [], prompt: "", status: "ended", total: 0, entries: [] }),
    );
  });
  let draws = 0;
  const store = runStore({
    render() {
      draws += 1;
    },
    onChange() {},
    onLoaded() {},
    onError: (text) => assert.fail(text),
  });
  const wanted = Array.from({ length: 50 }, (_, i) => `R${i + 1}`);
  const draw = () => wanted.forEach((id) => store.byId(id));
  draw();
  await settle();
  await settle();
  assert.equal(fetched.length, 50);

  // Drawn again, as each reply asks: the evicted ten are not read again.
  draw();
  draw();
  await settle();
  assert.equal(fetched.length, 50, "evicted runs wait for the next refresh");

  // Unless the engineer opens one: that one is read again, once.
  store.want("R1");
  store.want("R1");
  store.want("R50");
  store.byId("R1");
  store.byId("R50");
  await settle();
  assert.equal(fetched.length, 51, "R50 is still held, R1 read again");
  assert.equal(store.byId("R1")?.id, "R1");
  fetched.length = 50;

  // The page's refresh lets them be read once more.
  store.forget();
  draw();
  await settle();
  assert.equal(fetched.length, 60);
  assert.ok(draws > 0);
});

test("a sync that fails after reading the run reports its change on the retry", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let listFails = false;
  const replies = {
    "api/run?after=0": {
      id: "R1",
      notes: [],
      prompt: "p",
      status: "running",
      total: 1,
      entries: ["a"],
    },
    "api/run?after=1": { id: "R1", status: "ended", total: 2, entries: ["b"] },
  };
  t.mock.method(globalThis, "fetch", async (url) => {
    if (url === "api/runs") {
      if (listFails) return new Response("busy", { status: 503 });
      return new Response(JSON.stringify({ runs: ["R1"], live: [] }));
    }
    return new Response(JSON.stringify(replies[url]));
  });
  const changes = [];
  const store = runStore({
    render() {},
    onChange: (run, previous) => changes.push([previous?.status, run?.status]),
    onLoaded() {},
    onError() {},
  });
  await store.sync();
  assert.deepEqual(changes.at(-1), [undefined, "running"]);

  // The run ended, and reading the list after it failed: nothing is reported yet.
  listFails = true;
  await store.sync();
  assert.deepEqual(changes.at(-1), [undefined, "running"]);
  assert.equal(store.run().status, "running", "the run read is put back");

  // The retry reports the end.
  listFails = false;
  t.mock.timers.tick(1000);
  await settle();
  await settle();
  assert.deepEqual(changes.at(-1), ["running", "ended"]);
});

// A fetch that answers the store's reads with an empty history, a thread record by id from
// `threads`, and every POST with `{}` unless its route is in `failing`; it logs each POST.
function fakeServer(t, { threads = {}, failing = new Set() } = {}) {
  const posts = [];
  const reads = [];
  t.mock.method(globalThis, "fetch", async (url, init) => {
    if (init?.method === "POST") {
      posts.push({ url, body: JSON.parse(init.body) });
      if (failing.has(url)) return new Response("refused", { status: 409 });

      return new Response("{}");
    }

    reads.push(url);
    if (url.startsWith("api/thread?id=")) {
      const id = decodeURIComponent(url.slice("api/thread?id=".length));
      if (!(id in threads)) return new Response("no such thread", { status: 404 });

      return new Response(JSON.stringify(threads[id]));
    }

    if (url.startsWith("api/runs")) return new Response(JSON.stringify({ runs: [] }));

    return new Response("null");
  });

  return { posts, reads };
}

function quietStore(errors = []) {
  let renders = 0;
  const store = runStore({
    render: () => (renders += 1),
    onChange() {},
    onLoaded() {},
    onError: (text) => errors.push(text),
  });
  return { store, errors, renders: () => renders };
}

test("what only a thread's folder holds is read once, again after a change, and says a failure", async (t) => {
  const answers = [() => new Response('[".env"]'), () => new Response("no git", { status: 500 })];
  let asked = 0;
  t.mock.method(globalThis, "fetch", async (url, init) => {
    if (url === "api/thread/only-here?id=R1") return answers[asked++]();

    if (url.startsWith("api/runs")) return new Response(JSON.stringify({ runs: [] }));

    return new Response(init?.method === "POST" ? "{}" : "null");
  });
  const { store, errors } = quietStore();

  assert.equal(store.onlyHere("R1"), undefined, "not read yet");
  await settle();
  assert.deepEqual(store.onlyHere("R1"), { found: [".env"] });
  assert.equal(asked, 1);

  await store.openPullRequest("R1");
  assert.deepEqual(store.onlyHere("R1"), { found: [".env"] }, "the last answer stands meanwhile");
  await settle();
  assert.deepEqual(store.onlyHere("R1"), { failed: "no git" }, "never read as nothing there");
  assert.equal(asked, 2);
  assert.deepEqual(errors, []);
});

test("an ending refused for what only the folder holds goes on when it is asked again", async (t) => {
  const posts = [];
  let empty = false;
  t.mock.method(globalThis, "fetch", async (url, init) => {
    if (init?.method === "POST") {
      const body = JSON.parse(init.body);
      posts.push(body);
      if (body.seen?.length) return new Response("{}");

      const headers = { "x-postil-refused": "only-here" };

      return new Response("nowhere else: .env", { status: 409, headers });
    }

    if (url.startsWith("api/runs")) return new Response(JSON.stringify({ runs: [] }));
    if (url.startsWith("api/thread/only-here")) return new Response(empty ? "[]" : '[".env"]');

    return new Response("null");
  });
  const { store, errors } = quietStore();

  // Read, and not drawn: not told.
  store.onlyHere("R1");
  await settle();
  assert.equal(await store.endThread("R1", "discard"), false);
  assert.deepEqual(errors, ["nowhere else: .env"]);
  assert.equal(await store.endThread("R1", "discard"), true);
  assert.equal(await store.endThread("R2", "discard"), false, "each thread is told of its own");
  store.onlyHere("R3");
  await settle();
  store.saidOnlyHere("R3");
  assert.equal(await store.endThread("R3", "discard"), true, "its page said so");
  // A file there since, with no run between: the note drawn again names it too, so the next ask
  // sends it.
  empty = true;
  store.onlyHere("R4");
  await settle();
  store.saidOnlyHere("R4");
  empty = false;
  assert.equal(await store.endThread("R4", "discard"), false);
  assert.deepEqual(store.onlyHere("R4"), { found: [".env"] });
  store.saidOnlyHere("R4");
  assert.equal(await store.endThread("R4", "discard"), true);

  assert.deepEqual(posts, [
    { thread: "R1" },
    { thread: "R1", seen: [".env"] },
    { thread: "R2" },
    { thread: "R3", seen: [".env"] },
    { thread: "R4", seen: [] },
    { thread: "R4", seen: [".env"] },
  ]);
});

test("a thread is read once, drawn when it arrives, and asked again after a failure", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { reads } = fakeServer(t, { threads: { R1: { id: "R1", state: "open" } } });
  const { store, errors, renders } = quietStore();

  assert.equal(store.thread("R1"), undefined, "not read yet");
  assert.equal(store.thread("R1"), undefined);
  await settle();
  assert.deepEqual(store.thread("R1"), { id: "R1", state: "open" });
  assert.equal(reads.filter((url) => url === "api/thread?id=R1").length, 1);
  assert.ok(renders() >= 1, "drawn once it arrived");

  assert.equal(store.thread("R 2"), undefined);
  await settle();
  assert.deepEqual(errors, ["no such thread"]);
  store.thread("R 2");
  await settle();
  const asked = () => reads.filter((url) => url === "api/thread?id=R%202").length;
  assert.equal(asked(), 1, "not at every draw: a failing server would be asked on each");
  t.mock.timers.tick(5000);
  store.thread("R 2");
  await settle();
  assert.equal(asked(), 2, "asked again a while later, its id escaped");
  assert.deepEqual(errors, ["no such thread", "no such thread"]);
});

test("a run's older read that answers after a newer one is dropped", async (t) => {
  let release;
  const held = new Promise((resolve) => {
    release = resolve;
  });
  let reads = 0;
  t.mock.method(globalThis, "fetch", async (url) => {
    if (url.startsWith("api/runs")) return new Response(JSON.stringify({ runs: ["R1"] }));
    if (!url.startsWith("api/run?id=")) return new Response("null");

    reads += 1;
    const status = reads === 1 ? "running" : "ended";
    if (reads === 1) await held;

    return new Response(JSON.stringify({ id: "R1", status }));
  });
  const { store } = quietStore();
  store.byId("R1");
  // The page's refresh, while the first read is on its way: R1 is read again.
  store.forget();
  store.byId("R1");
  await settle();
  assert.equal(store.byId("R1")?.status, "ended");
  release();
  await settle();
  assert.equal(store.byId("R1")?.status, "ended", "the older answer did not replace it");

  // Read again after a reload, while the older read fails: its failure is not kept.
  reads = 0;
  let fail;
  const failing = new Promise((resolve) => {
    fail = resolve;
  });
  t.mock.method(globalThis, "fetch", async (url) => {
    if (url.startsWith("api/runs")) return new Response(JSON.stringify({ runs: ["R2"] }));
    if (!url.startsWith("api/run?id=")) return new Response("null");

    reads += 1;
    if (reads === 1) {
      await failing;

      return new Response("gone", { status: 404 });
    }

    return new Response(JSON.stringify({ id: "R2", status: "ended" }));
  });
  store.byId("R2");
  await store.reload();
  store.byId("R2");
  await settle();
  fail();
  await settle();
  assert.equal(store.byId("R2")?.status, "ended");
  assert.equal(store.failure?.("R2") ?? null, null);
});

test("a thread's older read that answers after a newer one is dropped", async (t) => {
  let release;
  const held = new Promise((resolve) => {
    release = resolve;
  });
  let reads = 0;
  t.mock.method(globalThis, "fetch", async (url) => {
    if (!url.startsWith("api/thread")) return new Response("null");

    reads += 1;
    const state = reads === 1 ? "open" : "ended";
    if (reads === 1) await held;

    return new Response(JSON.stringify({ id: "R1", state }));
  });
  const { store } = quietStore();
  store.thread("R1");
  // The thread changed here (its run ended): its entry is dropped and read again.
  store.forget();
  store.thread("R1");
  await settle();
  assert.equal(store.thread("R1")?.state, "ended");
  release();
  await settle();
  assert.equal(store.thread("R1")?.state, "ended", "the older answer did not replace it");
});

test("a thread's read from before it changed here is dropped, though none was asked since", async (t) => {
  // Each read is held until released, so it answers after what follows it here.
  const held = [];
  t.mock.method(globalThis, "fetch", async (url, init) => {
    if (init?.method === "POST") return new Response("{}");
    if (url.startsWith("api/runs")) return new Response(JSON.stringify({ runs: [] }));
    if (!url.startsWith("api/thread")) return new Response("null");

    await new Promise((resolve) => held.push(resolve));

    return new Response(JSON.stringify({ id: "R1", state: "open" }));
  });
  const { store, renders } = quietStore();
  store.thread("R1");
  await settle();

  // Applied while that read, started before, is on its way: what it answers is older.
  assert.equal(await store.endThread("R1", "apply"), true);
  held.shift()();
  await settle();
  assert.equal(store.thread("R1"), undefined, "read again, not the older answer");
  assert.equal(held.length, 1);

  // The same for every thread at once, as the page's refresh does, which draws nothing
  // itself: the dropped answer draws, so what shows the thread asks for it again.
  store.forget();
  const drawn = renders();
  held.shift()();
  await settle();
  assert.ok(renders() > drawn, "drawn once the older answer was dropped");
  assert.equal(store.thread("R1"), undefined);
  assert.equal(held.length, 1, "asked again");
});

test("ending a thread or opening its pull request says whether it was taken", async (t) => {
  const { posts } = fakeServer(t, { failing: new Set(["api/thread/discard"]) });
  const { store, errors } = quietStore();

  assert.equal(await store.endThread("R1", "apply"), true);
  assert.equal(await store.endThread("R1", "discard"), false);
  assert.equal(await store.openPullRequest("R1"), true);
  assert.deepEqual(
    posts.map(({ url, body }) => [url, body]),
    [
      ["api/thread/apply", { thread: "R1" }],
      ["api/thread/discard", { thread: "R1" }],
      ["api/thread/pr", { thread: "R1" }],
    ],
  );
  assert.deepEqual(errors, ["refused"]);
});

test("regaining focus asks again only for pull requests that are not merged", async (t) => {
  const { posts } = fakeServer(t, {
    threads: {
      R1: { pullRequest: { state: "open" } },
      R2: { pullRequest: { state: "merged" } },
      R3: { pullRequest: null },
      R4: { pullRequest: { state: "closed" } },
    },
  });
  const { store, renders } = quietStore();
  for (const id of ["R1", "R2", "R3", "R4"]) store.thread(id);
  await settle();
  const beforeRenders = renders();

  store.checkPullRequests();
  await settle();
  assert.deepEqual(
    posts.map(({ url, body }) => [url, body.thread]),
    [
      ["api/thread/pr/state", "R1"],
      ["api/thread/pr/state", "R4"],
    ],
  );
  assert.ok(renders() > beforeRenders, "re-renders after forgetting refreshed threads");
});

test("a thread read is read again when the Hub reads its pull request's draft state otherwise", async (t) => {
  const url = (n) => `https://github.com/o/r/pull/${n}`;
  fakeServer(t, {
    threads: {
      R1: { pullRequest: { url: url(23), state: "open", isDraft: true } },
      R2: { pullRequest: { url: url(24), state: "open", isDraft: false } },
      R3: { pullRequest: { url: url(25), state: "merged", isDraft: true } },
      R4: { pullRequest: { url: url(26), state: "open" } },
      R5: { pullRequest: null },
    },
  });
  const { store, renders } = quietStore();
  const ids = ["R1", "R2", "R3", "R4", "R5"];
  for (const id of ids) store.thread(id);
  await settle();
  const before = renders();

  const repos = (lastSynced) => [{ path: "/r", lastSynced }];
  const pr = (n, isDraft) => ({ kind: "pullRequest", repoPath: "/r", url: url(n), isDraft });

  // Nothing read otherwise: nothing forgotten, nothing drawn.
  store.followPullRequests({ repos: repos(1), items: [pr(23, true), pr(26, true)] });
  assert.equal(renders(), before);
  assert.ok(ids.every((id) => store.thread(id) !== undefined));

  const otherwise = [
    { ...pr(23, false), url: `${url(23).toUpperCase()}/` },
    pr(24, true),
    pr(25, false),
    pr(26, false),
    { kind: "issue", repoPath: "/r", url: url(27), isDraft: false },
  ];
  store.followPullRequests({ repos: repos(1), items: otherwise });
  assert.ok(renders() > before, "drawn once forgotten");
  const forgotten = () => ids.filter((id) => store.knownThreads()[id] === undefined);
  assert.deepEqual(forgotten(), ["R1", "R2", "R4"], "a merged one keeps its own");

  // Read again as they were (the server did not change them): not forgotten again until the
  // Hub syncs the repository again, a sync before the first full fetch included.
  for (const id of ids) store.thread(id);
  await settle();
  store.followPullRequests({ repos: repos(1), items: otherwise });
  assert.deepEqual(forgotten(), []);
  store.followPullRequests({ repos: repos(2), items: otherwise });
  assert.deepEqual(forgotten(), ["R1", "R2", "R4"]);
});

// The Hub draws between the two, and showed a discarded lane as one to retry.
test("a thread that ended is known as ended while it is read again", async (t) => {
  fakeServer(t, { threads: { R1: { state: "discarded" }, R2: { state: "open" } } });
  const { store } = quietStore();
  for (const id of ["R1", "R2"]) store.thread(id);
  await settle();

  store.refreshThread("R1");
  store.refreshThread("R2");
  assert.equal(store.thread("R1"), undefined, "read again");
  assert.equal(store.knownThreads().R1?.state, "discarded");
  assert.equal(store.knownThreads().R2, undefined);
});

test("GitHub is asked once for an open pull request the open project's list lacks", async (t) => {
  const url = (n) => `https://github.com/o/r/pull/${n}`;
  const { posts } = fakeServer(t, {
    threads: {
      R1: { pullRequest: { url: url(22), state: "open", isDraft: false } },
      R2: { pullRequest: { url: url(23), state: "open", isDraft: false } },
      R3: { pullRequest: { url: url(24), state: "closed" } },
    },
  });
  const { store } = quietStore();
  const follow = async (repo, listed = [23]) => {
    for (const id of ["R1", "R2", "R3"]) store.thread(id);
    await settle();
    posts.length = 0;
    const repos = [{ path: "/r", selected: true, lastSynced: 1, ...repo }];
    const items = listed.map((n) => ({
      kind: "pullRequest",
      repoPath: "/r",
      url: url(n),
      isDraft: false,
    }));
    store.followPullRequests({ repos, items }, "/r");
    await settle();

    return posts.map(({ url: route, body }) => [route, body.thread]);
  };

  // A list not read, or read with an error, says nothing of what it lacks; nor does another's.
  assert.deepEqual(await follow({ lastSynced: null }), []);
  assert.deepEqual(await follow({ error: "no network" }), []);
  assert.deepEqual(await follow({ path: "/other" }), []);

  assert.deepEqual(await follow({}), [["api/thread/pr/state", "R1"]]);
  // One that GitHub says is open all the same is not asked about at each sync.
  assert.deepEqual(await follow({ lastSynced: 2 }), []);
  // Listed again, then gone: closed since.
  assert.deepEqual(await follow({ lastSynced: 3 }, [22, 23]), []);
  assert.deepEqual(await follow({ lastSynced: 4 }), [["api/thread/pr/state", "R1"]]);
});

test("GitHub is asked at each sync about a closed pull request the Hub lists", async (t) => {
  const url = "https://github.com/o/r/pull/24";
  const threads = { R1: { pullRequest: { url, state: "closed" } } };
  const { posts } = fakeServer(t, { threads });
  const { store } = quietStore();
  store.thread("R1");
  await settle();

  const asked = async (lastSynced) => {
    posts.length = 0;
    const repos = [{ path: "/r", selected: true, lastSynced }];
    const items = [{ kind: "pullRequest", repoPath: "/r", url, isDraft: false }];
    store.followPullRequests({ repos, items }, "/r");
    await settle();
    store.thread("R1");
    await settle();

    return posts.map(({ url: route, body }) => [route, body.thread]);
  };
  const ask = [["api/thread/pr/state", "R1"]];

  assert.deepEqual(await asked(1), ask);
  assert.deepEqual(await asked(1), [], "not at each draw");

  threads.R1 = { pullRequest: { url, state: "open", isDraft: false } };
  assert.deepEqual(await asked(2), ask);
  assert.equal(store.thread("R1").pullRequest.state, "open");
  assert.deepEqual(await asked(3), []);
});

test("a thread read after the Hub's list is checked against it too", async (t) => {
  const pullRequest = { url: "https://github.com/o/r/pull/22", state: "open", isDraft: false };
  const { posts } = fakeServer(t, { threads: { R1: { pullRequest } } });
  const { store } = quietStore();
  const repos = [{ path: "/r", selected: true, lastSynced: 1 }];
  store.followPullRequests({ repos, items: [] }, "/r");
  store.thread("R1");
  await settle();

  assert.deepEqual(
    posts.map(({ url: route, body }) => [route, body.thread]),
    [["api/thread/pr/state", "R1"]],
  );
});

test("answers and stops are posted for their run, and a refusal is reported", async (t) => {
  const { posts } = fakeServer(t, { failing: new Set(["api/run/question"]) });
  const { store, errors } = quietStore();

  assert.equal(await store.answerQuestion("R1", 2, { a: 1 }), false);
  await store.answer("R1", 3, "allow");
  await store.stop("R1");
  assert.deepEqual(
    posts.map(({ url, body }) => [url, body]),
    [
      ["api/run/question", { run: "R1", request: 2, content: { a: 1 } }],
      ["api/run/permission", { run: "R1", request: 3, option: "allow" }],
      ["api/run/cancel", { run: "R1" }],
    ],
  );
  assert.deepEqual(errors, ["refused"]);
});

test("a sync asked for during another resolves only once the server was read again", async (t) => {
  const asked = [];
  let release;
  const held = new Promise((resolve) => {
    release = resolve;
  });
  let status = "running";
  t.mock.method(globalThis, "fetch", async (url) => {
    asked.push(url);

    // What the server says as it is asked, though the first answer arrives later.
    const reply =
      url === "api/runs" ? { runs: ["R1"] } : { id: "R1", status, total: 0, entries: [] };
    if (asked.length === 1) await held;

    return new Response(JSON.stringify(reply));
  });
  const store = runStore({
    render() {},
    onChange() {},
    onLoaded() {},
    onError: (text) => assert.fail(text),
  });

  const first = store.sync();

  // The server changes while the first read is under way; a caller asks to see it.
  status = "ended";
  const second = store.sync();
  release();
  await second;
  assert.equal(store.run().status, "ended", "the second sync waited for the read after it");
  await first;
});

test("a thread changed by a pull request action is read again", async (t) => {
  let state = "open";
  t.mock.method(globalThis, "fetch", async (url) => {
    if (!url.startsWith("api/thread")) return new Response("null");
    return new Response(JSON.stringify({ id: "R1", state, pr: { state: "OPEN" } }));
  });
  const { store, renders } = quietStore();
  store.thread("R1");
  await settle();
  assert.equal(store.thread("R1")?.pr.state, "OPEN");

  // Merged elsewhere (`api/thread/pr/merge`): the record held says open until read again.
  state = "ended";
  const before = renders();
  store.refreshThread("R1");
  assert.ok(renders() > before, "drawn again");
  assert.equal(store.thread("R1"), undefined, "not shown as it was");
  await settle();
  assert.equal(store.thread("R1")?.state, "ended");
});

test("a list of runs whose read failed on the way is read again at the retry", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let listDown = false;
  let runs = ["R1"];
  t.mock.method(globalThis, "fetch", async (url) => {
    if (url === "api/runs") {
      if (listDown) throw new Error("offline");

      return Response.json({ runs });
    }
    if (url === "api/run/contexts") return Response.json([]);

    return Response.json({ id: "R1", status: "ended", total: 0, entries: [] });
  });
  const store = runStore({ render() {}, onChange() {}, onLoaded() {}, onError() {} });
  await store.sync();
  assert.deepEqual(store.ids(), ["R1"]);

  // An analysis starts: it is never the latest run, so only the list names it.
  runs = ["R2", "R1"];
  listDown = true;
  await store.started();
  listDown = false;
  await store.sync();
  assert.deepEqual(store.ids(), ["R2", "R1"]);
});

test("deleted live background run missing from api/runs is pruned without an error loop", async (t) => {
  let exists = true;
  t.mock.method(globalThis, "fetch", async (url) => {
    if (url.startsWith("api/runs")) {
      return new Response(
        JSON.stringify({
          runs: exists ? ["R1"] : [],
          live: exists ? [{ id: "R1", thread: "R1" }] : [],
          index: [],
        }),
      );
    }
    if (url.startsWith("api/run?id=R1")) {
      if (!exists) return new Response("gone", { status: 404 });
      return new Response(JSON.stringify({ id: "R1", status: "running", entries: [] }));
    }
    return new Response("null");
  });
  const errors = [];
  const store = runStore({
    render() {},
    onChange() {},
    onLoaded() {},
    onError: (msg) => errors.push(msg),
  });
  await store.sync();
  assert.equal(store.liveRuns().length, 1);

  exists = false;
  await store.sync();
  assert.equal(store.liveRuns().length, 0);
  assert.deepEqual(errors, []);
});

test("a run deleted since the list named it is not asked for, and one listed again is", async (t) => {
  let runs = ["R2", "R1"];
  const asked = [];
  t.mock.method(globalThis, "fetch", async (url) => {
    if (url === "api/runs") return new Response(JSON.stringify({ runs, index: [] }));
    if (url.startsWith("api/run?id=")) {
      asked.push(url);
      const id = new URL(url, "http://x/").searchParams.get("id");
      if (!runs.includes(id)) return new Response("gone", { status: 404 });

      return new Response(JSON.stringify({ id, status: "ended", entries: [] }));
    }
    return new Response("null");
  });
  const store = runStore({
    render() {},
    onChange() {},
    onLoaded() {},
    onError: (text) => assert.fail(text),
  });
  await store.reload();

  // The lane of R1 deleted: the page reads the list again, and a note sent in R1 draws on.
  runs = ["R2"];
  await store.reload();
  assert.equal(store.byId("R1"), null);
  await settle();
  assert.deepEqual(asked, [], "the deleted run's log is not asked for");
  // What shows it (a run's dialog left open on it) says so, not "Loading…" for good.
  assert.equal(store.failure("R1"), "the run was deleted");

  // A run of that number made again is listed, and read.
  runs = ["R2", "R1"];
  await store.reload();
  assert.equal(store.failure("R1"), undefined);
  store.byId("R1");
  await settle();
  assert.deepEqual(asked, ["api/run?id=R1"]);
});

// #341: a thread deleted, the page draws while it reads the list again (its notes name the
// thread's runs): the runs the delete named are not asked for, though the list did not yet
// drop them.
test("runs a delete named are not asked for while the list is read again", async (t) => {
  let runs = ["R3", "R2", "R1"];
  const asked = [];
  let listed = 0;
  t.mock.method(globalThis, "fetch", async (url) => {
    if (url === "api/runs") {
      listed += 1;
      return new Response(JSON.stringify({ runs, index: [] }));
    }
    if (url.startsWith("api/run?id=")) {
      asked.push(url);
      const id = new URL(url, "http://x/").searchParams.get("id");
      if (!runs.includes(id)) return new Response("gone", { status: 404 });

      return new Response(JSON.stringify({ id, status: "ended", entries: [] }));
    }
    return new Response("null");
  });
  const store = runStore({
    render() {},
    onChange() {},
    onLoaded() {},
    onError: (text) => assert.fail(text),
  });
  await store.reload();
  store.byId("R1");
  store.byId("R2");
  await settle();
  asked.length = 0;

  runs = ["R3"];
  store.deleted(["R1", "R2"]);
  const reading = store.reload();

  // Drawn before the list is read again.
  assert.equal(store.byId("R1"), null);
  assert.equal(store.byId("R2"), null);
  await reading;
  await settle();
  assert.deepEqual(asked, [], "a deleted run's log is not asked for");
  assert.equal(store.failure("R2"), "the run was deleted");
  assert.ok(listed >= 2, "the list is read again");
});

test("a thread's context fill is read again on every pass, and goes with its agent", async (t) => {
  const run = { id: "R1", notes: ["N1"], prompt: "p", status: "ended", total: 1, entries: [] };
  let contexts = [{ thread: "R1", run: "R1", used: 62, size: 100 }];
  t.mock.method(globalThis, "fetch", async (url) => {
    if (url === "api/run/contexts") {
      if (contexts === null) return new Response("gone", { status: 500 });
      return new Response(JSON.stringify(contexts));
    }
    if (url.startsWith("api/runs")) return new Response(JSON.stringify({ runs: ["R1"] }));
    return new Response(JSON.stringify(run));
  });
  const store = runStore({
    render() {},
    onChange() {},
    onLoaded() {},
    onError: (text) => assert.fail(text),
  });

  await store.sync();
  assert.deepEqual(store.contextOf("R1"), { run: "R1", used: 62, size: 100 });

  // The run is the same, ended: only the contexts say its agent went.
  contexts = [];
  await store.sync();
  assert.equal(store.contextOf("R1"), null);
  contexts = [{ thread: "R1", run: "R1", used: 90, size: 100 }];
  await store.sync();
  assert.equal(store.contextOf("R1").used, 90);

  // A failed read shows none, and fails nothing else.
  contexts = null;
  await store.sync();
  assert.equal(store.contextOf("R1"), null);
});

test("a context fill is found by the run a follow-up would go on from", async (t) => {
  const run = { id: "R3", notes: [], prompt: "p", status: "ended", total: 1, entries: [] };
  let contexts = [{ thread: "R1", run: "R3", used: 55, size: 100 }];
  t.mock.method(globalThis, "fetch", async (url) => {
    if (url === "api/run/contexts") return new Response(JSON.stringify(contexts));
    if (url.startsWith("api/runs")) {
      return new Response(JSON.stringify({ runs: ["R1", "R2", "R3"] }));
    }
    return new Response(JSON.stringify(run));
  });
  const store = runStore({
    render() {},
    onChange() {},
    onLoaded() {},
    onError: (text) => assert.fail(text),
  });

  await store.sync();
  assert.deepEqual(store.contextOfRun("R3"), { run: "R3", used: 55, size: 100 });
  // The thread's first run, or a reviewer's run beside it, is not the session's run.
  assert.equal(store.contextOfRun("R1"), null);
  assert.equal(store.contextOfRun("R2"), null);
  contexts = [];
  await store.sync();
  assert.equal(store.contextOfRun("R3"), null);
});
