import assert from "node:assert/strict";
import { mock, test } from "node:test";

import {
  MEMORY_BODY_LIMIT,
  MEMORY_POLL_MS,
  MEMORY_POLL_TIMEOUT_MS,
  checkMemoryDraft,
  cutBody,
  isMemoryId,
  isNearDuplicateError,
  pollMemory,
  memoryAge,
  partitionPointers,
  replyProblem,
  tiedPath,
} from "./memory.js";
import { memoryDialog } from "./memory-dialog.js";
import { findingMemories, findingMemoryLink, memoryTab, runMemory } from "./memory-tab.js";
import { rememberDialog } from "./remember-dialog.js";

const strong = {
  id: "mem_01A",
  summary: "a.rs parses lazily",
  weak: false,
  author: "5CrAuthorAddressXYZ",
  updated: 0,
};
const weak = {
  id: "mem_01B",
  summary: "maybe related",
  weak: true,
  author: "5CrOther",
  updated: 0,
};

test("partitionPointers: nothing strong is nothing recorded, and the guesses stay", () => {
  assert.deepEqual(partitionPointers([strong, weak]), {
    strong: [strong],
    weak: [weak],
    empty: false,
  });
  assert.deepEqual(partitionPointers([weak]), { strong: [], weak: [weak], empty: true });
  assert.deepEqual(partitionPointers([]), { strong: [], weak: [], empty: true });
});

test("cutBody cuts at 64 KiB of UTF-8, on a character boundary", () => {
  const exact = "a".repeat(MEMORY_BODY_LIMIT);
  assert.deepEqual(cutBody(exact), { text: exact, cut: false });
  assert.deepEqual(cutBody(`${exact}b`), { text: exact, cut: true });

  // A four-byte character (two UTF-16 units) across the limit goes whole.
  const emoji = `${"a".repeat(MEMORY_BODY_LIMIT - 2)}😀`;
  assert.deepEqual(cutBody(emoji), { text: "a".repeat(MEMORY_BODY_LIMIT - 2), cut: true });

  // Counted in bytes, not UTF-16 units: 40 000 two-byte characters are 80 000 bytes.
  const { text, cut } = cutBody("é".repeat(40_000));
  assert.equal(cut, true);
  assert.equal(text, "é".repeat(MEMORY_BODY_LIMIT / 2));
  assert.ok(!text.includes("�"));
});

test("memoryAge reads hippius-mem's milliseconds", () => {
  const updated = 1_795_733_249_727;
  assert.equal(memoryAge(updated, updated + 30_000), "now");
  assert.equal(memoryAge(updated, updated + 90_000), "1m");
  assert.equal(memoryAge(updated, updated + 3 * 3_600_000), "3h");
  assert.equal(memoryAge(updated, updated + 4 * 86_400_000 + 5), "4d");
  // A clock behind the teammate's.
  assert.equal(memoryAge(updated, updated - 60_000), "now");
});

test("isMemoryId takes mem_ and digits or capital letters only", () => {
  assert.equal(isMemoryId("mem_01M8D0NQNZTAF6C8A814QMSFFD"), true);
  for (const id of ["mem_", "mem_01a", "mem_01A\n", "../mem_01A", "N1", "", null]) {
    assert.equal(isMemoryId(id), false, String(id));
  }
});

test("checkMemoryDraft counts UTF-8 bytes, refuses blank text, and a scope with no name", () => {
  const draft = { summary: "s", body: "b", scope: "global", memoryRepo: null };
  assert.equal(checkMemoryDraft(draft), null);

  // 16 KiB of two-byte characters is at the limit; one byte more is over it.
  const atLimit = "é".repeat(8 * 1024);
  assert.equal(checkMemoryDraft({ ...draft, body: atLimit }), null);
  assert.equal(
    checkMemoryDraft({ ...draft, body: `${atLimit}a` }),
    "The memory is 16385 bytes; at most 16384 (16 KiB) are sent.",
  );
  assert.equal(
    checkMemoryDraft({ ...draft, summary: "é".repeat(513) }),
    "The summary is 1026 bytes; at most 1024 are sent.",
  );
  assert.equal(checkMemoryDraft({ ...draft, summary: " \n" }), "Write a summary.");
  assert.equal(checkMemoryDraft({ ...draft, body: "\t" }), "Write the memory.");
  assert.match(checkMemoryDraft({ ...draft, scope: "repo" }), /no origin remote/);
  assert.equal(checkMemoryDraft({ ...draft, scope: "repo", memoryRepo: "postil" }), null);
  assert.equal(isNearDuplicateError("near-duplicate of note mem_01A: retry with force"), true);
  assert.equal(isNearDuplicateError("hippius-mem exited"), false);
});

test("replyProblem names both versions and the missing tools", () => {
  const reply = {
    state: "incompatible",
    serverVersion: "0.6.0",
    postilVersion: "0.1.0",
    missing: ["history"],
  };
  assert.equal(
    replyProblem(reply),
    "This hippius-mem (0.6.0) does not match Postil 0.1.0: it lacks history.",
  );
  assert.equal(replyProblem({ state: "pending" }), null);
});

// ---- The views, on a few fake DOM nodes ------------------------------------------------------

// The icons' shapes are not read here, so their parser finds none.
globalThis.DOMParser = class {
  parseFromString() {
    return { documentElement: { childNodes: [] } };
  }
};

class FakeElement extends EventTarget {
  constructor(tag) {
    super();
    this.tagName = tag.toUpperCase();
    this.className = "";
    this.textContent = "";
    this.children = [];
    this.hidden = false;
    this.disabled = false;
    this.open = false;
    this.value = "";
    this.attributes = new Map();
    const classes = () => new Set(this.className.split(" ").filter(Boolean));
    this.classList = {
      contains: (name) => classes().has(name),
      toggle: (name, on) => {
        const set = classes();
        if (on ?? !set.has(name)) set.add(name);
        else set.delete(name);
        this.className = [...set].join(" ");
      },
    };
  }

  setAttribute(name, value) {
    this.attributes.set(name, String(value));
  }

  cloneNode() {
    return new FakeElement(this.tagName);
  }

  // As the DOM's: text nodes are among them here too.
  get childNodes() {
    return this.children;
  }

  append(...items) {
    for (const item of items) {
      const node = typeof item === "string" ? new FakeElement("#text") : item;
      if (typeof item === "string") node.textContent = item;
      node.remove?.();
      node.parentNode = this;
      this.children.push(node);
    }
  }

  replaceChildren(...items) {
    for (const child of this.children) child.parentNode = null;
    this.children = [];
    this.append(...items);
  }

  remove() {
    if (!this.parentNode) return;
    this.parentNode.children = this.parentNode.children.filter((child) => child !== this);
    this.parentNode = null;
  }

  showModal() {
    this.open = true;
  }

  close() {
    this.open = false;
    this.dispatchEvent(new Event("close"));
  }

  focus() {}

  click() {
    this.dispatchEvent(new Event("click"));
  }

  // Every node below this one, in order.
  *nodes() {
    for (const child of this.children) {
      yield child;
      yield* child.nodes();
    }
  }

  find(className) {
    return [...this.nodes()].filter((node) => node.className.split(" ").includes(className));
  }

  // The text of this node and every node below it.
  get text() {
    return [this.textContent, ...[...this.nodes()].map((node) => node.textContent)].join("");
  }
}

// Runs `run` with the fake DOM and `fetch` answering each request from `answer(url, method,
// body)`, recording the requests and their bodies; setTimeout is mocked, so `mock.timers.tick`
// moves the polls on.
async function withPage(answer, run) {
  const previous = { document: globalThis.document, fetch: globalThis.fetch };
  const asked = [];
  // Beside the requests, by index, and left out of comparisons of `asked`.
  Object.defineProperty(asked, "bodies", { value: [] });

  // The page's elements by id, made as asked for: the toast, say.
  const byId = new Map();
  globalThis.document = {
    createElement: (tag) => new FakeElement(tag),
    createElementNS: (_ns, tag) => new FakeElement(tag),
    getElementById: (id) => {
      if (!byId.has(id)) byId.set(id, new FakeElement("div"));
      return byId.get(id);
    },
  };
  globalThis.fetch = async (url, { method = "GET", body } = {}) => {
    asked.push(`${method} ${url}`);
    asked.bodies.push(body);
    const reply = answer(url, method, body);

    return { ok: true, json: async () => reply };
  };
  mock.timers.enable({ apis: ["setTimeout"] });
  try {
    await run(asked);
  } finally {
    mock.timers.reset();
    globalThis.document = previous.document;
    globalThis.fetch = previous.fetch;
  }
}

// Runs `run({ asked, replies, page, inits })` with `fetch` answering pending, a fake visible
// document `page` (`page.hidden`, `page.show()` fires `visibilitychange`), and mock time;
// `inits` holds each ask's fetch options.
async function withPoll(run) {
  const previous = { document: globalThis.document, fetch: globalThis.fetch };
  const asked = [];
  const replies = [];
  const inits = [];
  const listeners = new Set();
  const page = {
    hidden: false,
    addEventListener: (type, listener) => listeners.add(listener),
    removeEventListener: (type, listener) => listeners.delete(listener),
    listeners,
    show() {
      this.hidden = false;
      for (const listener of listeners) listener();
    },
  };
  globalThis.document = page;
  globalThis.fetch = async (url, init) => {
    asked.push(url);
    inits.push(init);
    return { ok: true, json: async () => ({ state: "pending" }) };
  };
  mock.timers.enable({ apis: ["setTimeout", "Date"], now: 1_000_000 });
  try {
    await run({ asked, replies, page, inits });
  } finally {
    mock.timers.reset();
    globalThis.document = previous.document;
    globalThis.fetch = previous.fetch;
  }
}

test("a pending answer is asked for again sooner first, then every 2 s", () =>
  withPoll(async ({ asked, replies }) => {
    pollMemory("api/memory", { onReply: (reply) => replies.push(reply.state) });
    await settle();

    // The waits double from MEMORY_POLL_MS (250, 500, 1000) and stay at 2000.
    for (const wait of [250, 500, 1000, 2000, 2000]) {
      const before = asked.length;
      mock.timers.tick(wait - 1);
      await settle();
      assert.equal(asked.length, before, `not before ${wait} ms`);
      mock.timers.tick(1);
      await settle();
      assert.equal(asked.length, before + 1, `asked after ${wait} ms`);
    }

    assert.ok(replies.every((state) => state === "pending"));
  }));

test("only the first ask may start the work: every ask after it, after a hidden window too, says it asks again", () =>
  withPoll(async ({ page, inits }) => {
    pollMemory("api/memory/remember", { method: "POST", body: "{}", onReply: () => {} });
    await settle();
    mock.timers.tick(250);
    await settle();
    page.hidden = true;
    mock.timers.tick(60_000);
    await settle();
    page.show();
    await settle();
    assert.ok(inits.length >= 3, `${inits.length} asks`);
    assert.deepEqual(inits[0], { method: "POST", body: "{}" });
    for (const init of inits.slice(1)) {
      assert.deepEqual(init, { method: "POST", body: "{}", headers: { "X-Postil-Again": "1" } });
    }
  }));

test("an answer pending past the limit is said to have failed, and asking stops", () =>
  withPoll(async ({ asked, replies, page }) => {
    pollMemory("api/memory", { onReply: (reply) => replies.push(reply) });
    await settle();
    for (let elapsed = 0; elapsed <= MEMORY_POLL_TIMEOUT_MS; elapsed += 2000) {
      mock.timers.tick(2000);
      await settle();
    }

    const last = replies.at(-1);
    assert.equal(last.state, "failed");
    assert.match(last.error, /did not answer in 10 minutes/);
    assert.equal(replies.filter((reply) => reply.state === "failed").length, 1, "said once");
    const count = asked.length;
    mock.timers.tick(60_000);
    page.show();
    await settle();
    assert.equal(asked.length, count, "no ask after giving up");
    assert.equal(page.listeners.size, 0, "it stops listening for the window");
  }));

test("a hidden window is not asked for, and shown again asks at once with the time anew", () =>
  withPoll(async ({ asked, replies, page }) => {
    pollMemory("api/memory", { onReply: (reply) => replies.push(reply.state) });
    await settle();
    page.hidden = true;
    mock.timers.tick(250);
    await settle();
    const hiddenAt = asked.length;

    // Hidden past the limit: nothing is asked, and nothing fails meanwhile.
    mock.timers.tick(MEMORY_POLL_TIMEOUT_MS + 60_000);
    await settle();
    assert.equal(asked.length, hiddenAt);
    assert.ok(!replies.includes("failed"));
    page.show();
    await settle();
    assert.equal(asked.length, hiddenAt + 1, "asked at once");
    mock.timers.tick(250);
    await settle();
    assert.equal(asked.length, hiddenAt + 2, "and soon again, the time started over");
    assert.ok(!replies.includes("failed"));
  }));

test("a stopped poll asks nothing more and reports nothing", () =>
  withPoll(async ({ asked, replies, page }) => {
    const stop = pollMemory("api/memory", { onReply: (reply) => replies.push(reply.state) });
    await settle();
    stop();
    mock.timers.tick(MEMORY_POLL_TIMEOUT_MS * 2);
    page.show();
    await settle();
    assert.equal(asked.length, 1);
    assert.deepEqual(replies, ["pending"]);
    assert.equal(page.listeners.size, 0);
  }));

// Lets the replies of the requests made so far arrive.
async function settle() {
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));
}

test("a memory's body is drawn as text, never HTML, and cut at 64 KiB", () =>
  withPage(
    (url) =>
      url.includes("/history")
        ? {
            state: "ready",
            history: [{ kind: "Remember", author: "5CrAuthor", anchor: "local" }],
          }
        : {
            state: "ready",
            id: "mem_01A",
            noteType: "gotcha",
            author: "5CrAuthor",
            created: 0,
            updated: 0,
            tags: [],
            summary: "a.rs parses lazily",
            body: url.includes("mem_01BIG")
              ? "x".repeat(MEMORY_BODY_LIMIT + 1)
              : "<img src=x onerror=alert(1)> [click](javascript:alert(1)) <script>x</script>",
          },
    async (asked) => {
      const dialogEl = new FakeElement("dialog");
      const dialog = memoryDialog(dialogEl);

      dialog.open("mem_bad");
      assert.equal(dialogEl.open, false);
      assert.deepEqual(asked, [], "a bad id is never sent");

      dialog.open("mem_01A");
      assert.equal(dialogEl.open, true);
      assert.ok(dialogEl.text.includes("Loading…"));
      await settle();
      assert.deepEqual(asked, ["GET api/memory?id=mem_01A", "GET api/memory/history?id=mem_01A"]);
      const tags = new Set([...dialogEl.nodes()].map((node) => node.tagName));
      for (const tag of ["IMG", "A", "SCRIPT"]) assert.ok(!tags.has(tag), `no ${tag}`);
      assert.ok(dialogEl.text.includes("<img src=x onerror=alert(1)>"), "shown as text");
      assert.ok(dialogEl.text.includes("Remember · 5CrAuthor · anchored in the vault"));
      assert.ok(!dialogEl.text.includes("Cut at"));

      dialog.open("mem_01BIG");
      await settle();
      const shown = dialogEl.find("memory-body")[0].text;
      assert.equal(shown.length, MEMORY_BODY_LIMIT);
      assert.ok(dialogEl.text.includes("Cut at 64 KiB."));
    },
  ));

test("a memory's dialog is not drawn again while its answer is pending", () =>
  withPage(
    () => ({ state: "pending" }),
    async (asked) => {
      const dialogEl = new FakeElement("dialog");
      memoryDialog(dialogEl).open("mem_01A");
      const [header] = dialogEl.children;
      await settle();
      mock.timers.tick(MEMORY_POLL_MS);
      await settle();
      assert.equal(asked.length, 2, "asked again");
      assert.equal(dialogEl.children[0], header, "the header with its esc stays the same node");
    },
  ));

test("the Memory tab recalls only while it shows, and keeps each file's answer", () => {
  let polls = 0;
  return withPage(
    () => {
      polls += 1;
      return polls === 1 ? { state: "pending" } : { state: "ready", pointers: [strong, weak] };
    },
    async (asked) => {
      let file = { path: "src/café notes.rs", node: null };
      const panelEl = new FakeElement("div");
      const tab = memoryTab({
        panelEl,
        headerEl: new FakeElement("div"),
        currentFile: () => file,
        openMemory: () => {},
        openSettings: () => {},
      });

      tab.fileOpened();
      await settle();
      assert.deepEqual(asked, [], "no recall while the tab is closed");

      tab.show();
      await settle();
      assert.deepEqual(asked, ["GET api/memory/recall?path=src%2Fcaf%C3%A9%20notes.rs"]);
      assert.equal(panelEl.text, "Checking team memory…");
      mock.timers.tick(MEMORY_POLL_MS);
      await settle();
      assert.equal(asked.length, 2, "asked again while pending");
      const [card] = panelEl.children.filter((node) => node.className.includes("memory-card"));
      assert.ok(card.text.includes("a.rs parses lazily"));
      const [group] = panelEl.find("memory-weak");
      assert.ok(group.text.startsWith("Possibly related"));
      assert.ok(group.text.includes("maybe related"));

      // Kept: showing the tab again asks nothing.
      tab.hide();
      tab.show();
      await settle();
      assert.equal(asked.length, 2);

      // Hidden while a recall is pending: it stops asking.
      file = { path: "b.rs", node: null };
      polls = 0;
      tab.fileOpened();
      await settle();
      assert.equal(asked.length, 3);
      tab.hide();
      mock.timers.tick(MEMORY_POLL_MS * 4);
      await settle();
      assert.equal(asked.length, 3, "no poll once hidden");
    },
  );
});

test("Refresh pulls, asks again while pending, then drops the kept answer and recalls", () => {
  let refreshes = 0;
  return withPage(
    (url) => {
      if (!url.startsWith("api/memory/refresh")) return { state: "ready", pointers: [strong] };
      refreshes += 1;
      return refreshes === 1 ? { state: "pending" } : { state: "ready", indexed: 3 };
    },
    async (asked) => {
      const panelEl = new FakeElement("div");
      const headerEl = new FakeElement("div");
      const tab = memoryTab({
        panelEl,
        headerEl,
        currentFile: () => ({ path: "a.rs", node: null }),
        openMemory: () => {},
        openSettings: () => {},
      });
      tab.show();
      await settle();
      assert.deepEqual(asked, ["GET api/memory/recall?path=a.rs"]);

      const [button] = headerEl.find("memory-refresh");
      const [status] = headerEl.find("memory-status");
      button.click();
      assert.equal(button.disabled, true);
      assert.equal(status.textContent, "Refreshing…");

      // A second click while it runs asks nothing more.
      button.click();
      await settle();
      assert.deepEqual(asked.slice(1), ["POST api/memory/refresh"]);

      mock.timers.tick(MEMORY_POLL_MS);
      await settle();
      assert.deepEqual(asked.slice(1), [
        "POST api/memory/refresh",
        "POST api/memory/refresh",
        "GET api/memory/recall?path=a.rs",
      ]);
      assert.equal(button.disabled, false);
      assert.equal(status.textContent, "");
    },
  );
});

test("a tab hidden while Refresh runs stops saying so, and recalls anew when shown", () =>
  withPage(
    (url) =>
      url === "api/memory/refresh" ? { state: "pending" } : { state: "ready", pointers: [] },
    async (asked) => {
      const headerEl = new FakeElement("div");
      const tab = memoryTab({
        panelEl: new FakeElement("div"),
        headerEl,
        currentFile: () => ({ path: "a.rs", node: null }),
        openMemory: () => {},
        openSettings: () => {},
      });
      tab.show();
      await settle();
      const [button] = headerEl.find("memory-refresh");
      const [status] = headerEl.find("memory-status");
      button.click();
      await settle();
      assert.equal(status.textContent, "Refreshing…");

      tab.hide();
      assert.equal(status.textContent, "");
      assert.equal(button.disabled, false);

      // The pull was not followed to its end: the answer kept from before it is not trusted.
      tab.show();
      await settle();
      assert.deepEqual(asked, [
        "GET api/memory/recall?path=a.rs",
        "POST api/memory/refresh",
        "GET api/memory/recall?path=a.rs",
      ]);
    },
  ));

test("a Refresh whose tab was hidden still tells the marks in the code when it ends", () => {
  let ended = false;
  return withPage(
    (url) => {
      if (url !== "api/memory/refresh") return { state: "ready", pointers: [] };

      return ended ? { state: "ready", indexed: 3 } : { state: "pending" };
    },
    async () => {
      let told = 0;
      const headerEl = new FakeElement("div");
      const tab = memoryTab({
        panelEl: new FakeElement("div"),
        headerEl,
        currentFile: () => ({ path: "a.rs", node: null }),
        openMemory: () => {},
        openSettings: () => {},
        onRefreshed: () => (told += 1),
      });
      tab.show();
      headerEl.find("memory-refresh")[0].click();
      await settle();
      tab.hide();
      assert.equal(told, 0, "the pull still runs");

      ended = true;
      mock.timers.tick(MEMORY_POLL_MS);
      await settle();
      assert.equal(told, 1);
    },
  );
});

test("a recall of guesses only says nothing is recorded, with the guesses dimmed below", () =>
  withPage(
    () => ({ state: "ready", pointers: [weak] }),
    async () => {
      const panelEl = new FakeElement("div");
      const tab = memoryTab({
        panelEl,
        headerEl: new FakeElement("div"),
        currentFile: () => ({ path: "a.rs", node: null }),
        openMemory: () => {},
        openSettings: () => {},
      });
      tab.show();
      await settle();
      assert.equal(panelEl.children[0].textContent, "Nothing recorded for this file.");
      assert.equal(panelEl.find("memory-weak").length, 1);
    },
  ));

test("the run dialog's Memory section is left out when hippius-mem cannot run", () =>
  withPage(
    (url) =>
      url.endsWith("R1")
        ? {
            state: "unavailable",
            reason: "missing",
            message: "hippius-mem is not installed on PATH",
          }
        : { state: "ready", pointers: [] },
    async (asked) => {
      let settled = 0;
      const memory = runMemory({ openMemory: () => {}, onSettled: () => (settled += 1) });
      assert.equal(memory.key("R1"), "pending");
      assert.equal(memory.key("R2"), "pending");
      await settle();
      assert.equal(settled, 2);
      assert.deepEqual(asked, ["GET api/memory/recall?run=R1", "GET api/memory/recall?run=R2"]);
      assert.equal(memory.view("R1"), null);
      assert.equal(memory.key("R2"), "ready");
      assert.equal(memory.view("R2")[0].textContent, "Nothing recorded for this run.");
      assert.equal(asked.length, 2, "answers are kept while the dialog is open");
    },
  ));

test("a finding's memory shows its id, then its summary once read, and opens it", () => {
  let polls = 0;
  return withPage(
    (url) => {
      if (url.endsWith("mem_01GONE"))
        return { state: "failed", error: "note mem_01GONE not found" };
      polls += 1;
      return polls < 2
        ? { state: "pending" }
        : { state: "ready", id: "mem_01A", summary: "a.rs parses lazily" };
    },
    async (asked) => {
      let settled = 0;
      const memories = findingMemories({ onSettled: () => (settled += 1) });
      const pending = memories.key(["mem_01A", "mem_01GONE"]);
      assert.equal(memories.summary("mem_01A"), null, "pending");
      await settle();
      assert.equal(settled, 1, "the failed one settled");
      mock.timers.tick(MEMORY_POLL_MS);
      await settle();
      assert.equal(settled, 2);
      assert.equal(memories.summary("mem_01A"), "a.rs parses lazily");
      assert.equal(memories.summary("mem_01GONE"), null, "a memory that cannot be read");
      assert.notEqual(memories.key(["mem_01A", "mem_01GONE"]), pending, "the dialogs draw again");
      assert.equal(memories.summary("not an id"), null);
      assert.deepEqual(asked, [
        "GET api/memory?id=mem_01A",
        "GET api/memory?id=mem_01GONE",
        "GET api/memory?id=mem_01A",
      ]);

      const opened = [];
      const named = findingMemoryLink("mem_01A", memories.summary("mem_01A"), (id) =>
        opened.push(id),
      );
      assert.equal(named.tagName, "BUTTON");
      assert.equal(named.textContent, "mem_01A · a.rs parses lazily");
      assert.equal(named.attributes.get("data-memory"), "mem_01A");
      named.click();
      assert.deepEqual(opened, ["mem_01A"]);
      assert.equal(findingMemoryLink("mem_01GONE", null, () => {}).textContent, "mem_01GONE");
    },
  );
});

// ---- The Remember dialog ---------------------------------------------------------------------

// The Remember dialog on the fake DOM, and what it told the page.
function rememberOn(dialogEl, memoryRepo = "postil") {
  const told = { opened: [], started: 0, saved: [] };
  const dialog = rememberDialog(dialogEl, {
    memoryRepo: () => memoryRepo,
    openMemory: (id) => told.opened.push(id),
    onDraftStarted: () => (told.started += 1),
    onSaved: (reply) => told.saved.push(reply),
  });
  return { dialog, told };
}

const one = (root, className) => root.find(className)[0];

function type(input, text) {
  input.value = text;
  input.dispatchEvent(new Event("input"));
}

test("Remember drafts in the thread, checks for a duplicate, and saves the text as shown", () => {
  let polls = 0;
  let saves = 0;
  return withPage(
    (url, method) => {
      if (url === "api/memory/draft") return { kind: "run", run: "R2", fallback: "keep it short" };

      if (url.startsWith("api/run?")) {
        polls += 1;

        return polls === 1
          ? { total: 3, status: "running" }
          : { total: 5, draft: { state: "ready", summary: "a.txt is one line", body: "Why." } };
      }

      if (url.startsWith("api/memory/recall")) return { state: "ready", pointers: [strong] };

      assert.equal(`${method} ${url}`, "POST api/memory/remember");
      saves += 1;

      return saves === 1
        ? { state: "pending" }
        : { state: "ready", id: "mem_01NEW", repo: "postil" };
    },
    async (asked) => {
      const dialogEl = new FakeElement("dialog");
      const { dialog, told } = rememberOn(dialogEl);
      dialog.open({ note: "N1", where: "N1 · a.txt:1", path: "a.txt", body: "keep it short" });
      assert.equal(dialogEl.open, true);
      assert.ok(dialogEl.text.includes("Drafting from the thread…"));
      await settle();
      assert.equal(told.started, 1, "the runs are told a draft started");
      mock.timers.tick(MEMORY_POLL_MS);
      await settle();
      assert.deepEqual(asked.slice(0, 3), [
        "POST api/memory/draft",
        "GET api/run?id=R2&after=0",
        "GET api/run?id=R2&after=3",
      ]);
      const summary = one(dialogEl, "remember-summary");
      const body = one(dialogEl, "remember-body");
      assert.equal(summary.value, "a.txt is one line");
      assert.equal(body.value, "Why.");
      assert.ok(asked.includes("GET api/memory/recall?text=a.txt%20is%20one%20line"));

      // A duplicate's card opens it over the draft, which stays.
      one(dialogEl, "memory-card").click();
      assert.deepEqual(told.opened, ["mem_01A"]);
      assert.equal(dialogEl.open, true);

      // The check runs again once the summary rests.
      type(summary, "  a.txt is one line, on purpose ");
      assert.equal(asked.filter((line) => line.includes("recall")).length, 1);
      mock.timers.tick(300);
      await settle();
      assert.equal(asked.filter((line) => line.includes("recall")).length, 2);

      // Two clicks write once; the text goes untrimmed, with nothing added.
      one(dialogEl, "remember-save").click();
      one(dialogEl, "remember-save").click();
      await settle();
      const posts = () => asked.filter((line) => line === "POST api/memory/remember");
      assert.equal(posts().length, 1);
      assert.equal(one(dialogEl, "remember-save").disabled, true);
      assert.equal(one(dialogEl, "postil-check").disabled, true, "what is saved is what it shows");
      const sent = JSON.parse(asked.bodies[asked.indexOf("POST api/memory/remember")]);
      assert.deepEqual(sent, {
        summary: "  a.txt is one line, on purpose ",
        body: "Why.",
        scope: "repo",
        noteType: "gotcha",
        note: "N1",
        path: "a.txt",
      });
      mock.timers.tick(MEMORY_POLL_MS);
      await settle();
      assert.equal(posts().length, 2, "asked again while pending");
      assert.deepEqual(told.saved, [{ state: "ready", id: "mem_01NEW", repo: "postil" }]);
      assert.equal(dialogEl.open, false);
    },
  );
});

test("a memory is tied to the note's file while its box is ticked and the repository's own", () =>
  withPage(
    (url) => {
      if (url === "api/memory/draft") return { kind: "fallback", body: "Why." };
      if (url.startsWith("api/memory/recall")) return { state: "ready", pointers: [] };

      return { state: "ready", id: "mem_01NEW", repo: "postil" };
    },
    async (asked) => {
      const cases = [
        { path: "src/a.rs", scope: "repo", ticked: true, sent: "src/a.rs" },
        { path: "src/a.rs", scope: "repo", ticked: false, sent: undefined },
        { path: "src/a.rs", scope: "global", ticked: true, sent: undefined },
        { path: null, scope: "repo", ticked: true, sent: undefined },
      ];
      for (const { path, scope, ticked, sent } of cases) {
        const dialogEl = new FakeElement("dialog");
        const { dialog } = rememberOn(dialogEl);
        dialog.open({ note: "N1", where: "N1", path, body: "Why." });
        await settle();
        type(one(dialogEl, "remember-summary"), "two lines");

        const scopeEl = one(dialogEl, "remember-scope").find("field")[0];
        scopeEl.value = scope;
        scopeEl.dispatchEvent(new Event("change"));

        const tie = one(dialogEl, "remember-tie");
        assert.equal(tie !== undefined, path !== null);
        if (tie) {
          assert.equal(tie.text, `Show beside the code of ${path}`);
          assert.equal(tie.hidden, scope === "global");
          one(tie, "postil-check").checked = ticked;
        }

        one(dialogEl, "remember-save").click();
        await settle();
        const last = asked.lastIndexOf("POST api/memory/remember");
        assert.equal(JSON.parse(asked.bodies[last]).path, sent);
      }
    },
  ));

test("a memory can be tied to a note's file while it is there, not to a folder", () => {
  const [longest, tooLong] = ["a".repeat(123), "a".repeat(124)];
  const repo = {
    files: ["src/a.rs", "src/deleted.rs", longest, tooLong],
    fileStatus: { "src/a.rs": "M", "src/deleted.rs": "D" },
  };
  const tied = (target, path) => tiedPath({ target, path }, repo);

  assert.equal(tied("lines", "src/a.rs"), "src/a.rs");
  assert.equal(tied("file", longest), longest);
  assert.equal(tied("file", tooLong), null, "over what a tag holds");
  assert.equal(tied("lines", "src/deleted.rs"), null, "deleted, not committed yet");
  assert.equal(tied("lines", "src/renamed.rs"), null, "no longer listed");
  assert.equal(tied("folder", "src"), null);
});

test("a Save still pending when its dialog closes goes on, and says how it went", () => {
  let saves = 0;
  let outcome = { state: "ready", id: "mem_01NEW", repo: "postil" };
  return withPage(
    (url) => {
      if (url === "api/memory/draft") return { kind: "run", run: "R2", fallback: "" };

      if (url.startsWith("api/run?")) {
        return { total: 5, draft: { state: "ready", summary: "a.txt is one line", body: "Why." } };
      }

      if (url.startsWith("api/memory/recall")) return { state: "ready", pointers: [] };

      saves += 1;

      return saves % 2 === 1 ? { state: "pending" } : outcome;
    },
    async (asked) => {
      const toast = document.getElementById("toast");
      for (const expected of ["saved", "failed"]) {
        const dialogEl = new FakeElement("dialog");
        const { dialog, told } = rememberOn(dialogEl);
        dialog.open({ note: "N1", where: "N1 · a.txt:1", body: "" });
        await settle();
        one(dialogEl, "remember-save").click();
        await settle();

        // Esc while the server writes: the dialog closes, the Save goes on.
        dialogEl.close();
        await settle();
        mock.timers.tick(MEMORY_POLL_MS);
        await settle();
        if (expected === "saved") {
          assert.deepEqual(told.saved, [outcome], "the tab is told, as after a Save in view");
          assert.equal(one(toast, "toast-text").textContent, "Saved to team memory.");
          outcome = { state: "failed", error: "vault locked" };
        } else {
          assert.deepEqual(told.saved, []);
          assert.equal(one(toast, "toast-text").textContent, "Memory not saved: vault locked");
        }
      }
      assert.equal(asked.filter((line) => line === "POST api/memory/remember").length, 4);
    },
  );
});

test("a check that cannot run leaves Save, and a near-duplicate offers Save anyway", () => {
  let saves = 0;
  return withPage(
    (url) => {
      if (url === "api/memory/draft") return { kind: "fallback", body: "never sent" };

      if (url.startsWith("api/memory/recall")) {
        return {
          state: "unavailable",
          reason: "missing",
          message: "hippius-mem is not installed on PATH",
        };
      }

      saves += 1;

      return saves === 1
        ? { state: "failed", error: "near-duplicate of note mem_01OLD: retry with force" }
        : { state: "ready", id: "mem_01NEW", repo: "global" };
    },
    async (asked) => {
      const dialogEl = new FakeElement("dialog");
      // No origin remote: the whole team's memory is the only scope.
      const { dialog, told } = rememberOn(dialogEl, null);
      dialog.open({ note: "N1", where: "N1 · a.txt:1", body: "never sent" });
      await settle();
      assert.equal(one(dialogEl, "remember-body").value, "never sent");
      assert.ok(dialogEl.text.includes("A summary is checked once written."));
      const summary = one(dialogEl, "remember-summary");
      type(summary, "a.txt is one line");
      mock.timers.tick(300);
      await settle();
      assert.ok(
        dialogEl.text.includes("Check did not run: hippius-mem is not installed on PATH."),
        dialogEl.text,
      );

      const save = one(dialogEl, "remember-save");
      const anyway = one(dialogEl, "remember-anyway");
      assert.equal(anyway.hidden, true);
      save.click();
      await settle();
      assert.ok(dialogEl.text.includes("Not saved: near-duplicate of note mem_01OLD"));
      assert.equal(dialogEl.open, true, "the text stays");
      assert.equal(summary.value, "a.txt is one line");
      assert.equal(save.disabled, false);
      assert.equal(anyway.hidden, false);

      anyway.click();
      await settle();
      const bodies = asked
        .map((line, index) => [line, asked.bodies[index]])
        .filter(([line]) => line === "POST api/memory/remember")
        .map(([, body]) => JSON.parse(body));
      assert.deepEqual(
        bodies.map((body) => [body.scope, body.force]),
        [
          ["global", undefined],
          ["global", true],
        ],
      );
      assert.equal(told.saved.length, 1);
    },
  );
});

test("a draft that fails falls back to the note's text, and closing early stops the draft", () => {
  let draft = { state: "failed", problem: "the agent's reply holds no draft: no block" };
  return withPage(
    (url) => {
      if (url === "api/memory/draft") return { kind: "run", run: "R2", fallback: "keep it short" };
      if (url.startsWith("api/run?")) return draft ? { total: 1, draft } : { total: 1 };
      if (url.startsWith("api/memory/recall")) return { state: "ready", pointers: [] };

      return {};
    },
    async (asked) => {
      const dialogEl = new FakeElement("dialog");
      const { dialog } = rememberOn(dialogEl);
      dialog.open({ note: "N1", where: "N1 · a.txt:1", body: "keep it short" });
      await settle();
      assert.equal(one(dialogEl, "remember-body").value, "keep it short");
      assert.equal(
        one(dialogEl, "run-notice").textContent,
        "No draft: the agent's reply holds no draft: no block",
      );
      // Text in the dialog holds a quit until it is saved or cancelled.
      assert.equal(dialog.holdDraft("quitting"), true);
      assert.ok(dialogEl.text.includes("Save or cancel this memory before quitting."));
      dialogEl.close();
      assert.equal(dialog.holdDraft("quitting"), false);

      // Closed while the agent drafts: its run is stopped, and no poll follows.
      draft = null;
      dialog.open({ note: "N1", where: "N1 · a.txt:1", body: "keep it short" });
      await settle();
      dialogEl.close();
      await settle();
      const cancel = asked.indexOf("POST api/run/cancel");
      assert.notEqual(cancel, -1, asked.join("\n"));
      assert.deepEqual(JSON.parse(asked.bodies[cancel]), { run: "R2" });
      const before = asked.length;
      mock.timers.tick(MEMORY_POLL_MS * 4);
      await settle();
      assert.equal(asked.length, before);
    },
  );
});

test("a draft given up on, unread or out of time, stops its run", async () => {
  // The run is still working both times: nothing follows it after the form opens.
  const page = (answer) => (url) => {
    if (url === "api/memory/draft") return { kind: "run", run: "R2", fallback: "keep it short" };
    if (url.startsWith("api/run?")) return answer();
    if (url.startsWith("api/memory/recall")) return { state: "ready", pointers: [] };

    return {};
  };
  const stopped = async (asked, problem) => {
    const dialogEl = new FakeElement("dialog");
    const { dialog } = rememberOn(dialogEl);
    dialog.open({ note: "N1", where: "N1 · a.txt:1", body: "keep it short" });
    await settle();
    assert.equal(one(dialogEl, "run-notice").textContent, `No draft: ${problem}`);
    const cancels = asked.bodies.filter((body, at) => asked[at] === "POST api/run/cancel");
    assert.deepEqual(cancels.map(JSON.parse), [{ run: "R2" }], asked.join("\n"));

    // The dialog closed after that has no run left to stop.
    dialogEl.close();
    await settle();
    assert.equal(asked.filter((line) => line === "POST api/run/cancel").length, 1);
  };
  await withPage(
    page(() => {
      throw new Error("connection lost");
    }),
    (asked) => stopped(asked, "connection lost"),
  );
  const start = Date.now();
  let asks = 0;
  const now = mock.method(Date, "now", () => start + (asks > 0 ? 5 * 60 * 1000 : 0));
  try {
    await withPage(
      page(() => {
        asks += 1;
        return { total: 1, status: "running" };
      }),
      (asked) => stopped(asked, "timed out waiting for a draft"),
    );
  } finally {
    now.mock.restore();
  }
});

test("closing before the draft's start is answered stops the run it started", () =>
  withPage(
    (url) =>
      url === "api/memory/draft" ? { kind: "run", run: "R2", fallback: "keep it short" } : {},
    async (asked) => {
      const dialogEl = new FakeElement("dialog");
      const { dialog, told } = rememberOn(dialogEl);
      dialog.open({ note: "N1", where: "N1 · a.txt:1", body: "keep it short" });
      dialogEl.close();
      await settle();
      const cancel = asked.indexOf("POST api/run/cancel");
      assert.notEqual(cancel, -1, asked.join("\n"));
      assert.deepEqual(JSON.parse(asked.bodies[cancel]), { run: "R2" });
      assert.equal(told.started, 0);
      assert.ok(!asked.some((line) => line.startsWith("GET api/run?")), "nothing follows it");
    },
  ));

test("fillMarkdown keeps the nodes of the blocks that did not change and redraws the rest", async () => {
  const { fillMarkdown } = await import("./markdown-view.js");
  const previous = globalThis.document;
  globalThis.document = { createElement: (tag) => new FakeElement(tag) };
  try {
    const view = new FakeElement("div");
    fillMarkdown(view, "First paragraph.\n\n```rust\nfn a() {}\n```\n\nStreaming");
    const [first, code] = view.children;
    assert.equal(view.children.length, 3);

    // The reply streams on: only its last block changes.
    fillMarkdown(view, "First paragraph.\n\n```rust\nfn a() {}\n```\n\nStreaming more");
    assert.equal(view.children.length, 3);
    assert.equal(view.children[0], first, "an unchanged block keeps its node");
    assert.equal(view.children[1], code);
    assert.match(
      view.children[2].textContent +
        [...view.children[2].nodes()].map((n) => n.textContent).join(""),
      /Streaming more/,
    );

    // An earlier block changed: it and every block after it are drawn again.
    fillMarkdown(view, "Changed.\n\n```rust\nfn a() {}\n```");
    assert.equal(view.children.length, 2);
    assert.notEqual(view.children[0], first);

    // Nodes moved away by someone else: the view starts over rather than reuse them.
    view.replaceChildren();
    fillMarkdown(view, "Changed.\n\n```rust\nfn a() {}\n```");
    assert.equal(view.children.length, 2);
  } finally {
    globalThis.document = previous;
  }
});
