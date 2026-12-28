import assert from "node:assert/strict";
import test from "node:test";

// The welcome screen's answers to opening a project, against a document of plain objects: the
// elements welcome.js reaches by id, and a `fetch` that answers each request in turn.

// The icons' shapes are not read here, so their parser finds none.
globalThis.DOMParser = class {
  parseFromString() {
    return { documentElement: { childNodes: [] } };
  }
};

// An element with what welcome.js and dom.js touch.
function fakeElement(tag = "div") {
  let isDisabled = false;
  const node = {
    tagName: tag,
    hidden: false,
    textContent: "",
    className: "",
    parentElement: null,
    children: [],
    get firstElementChild() {
      return this.children[0] ?? null;
    },
    get lastElementChild() {
      return this.children.at(-1) ?? null;
    },
    get disabled() {
      return isDisabled;
    },
    set disabled(value) {
      isDisabled = Boolean(value);
      if (isDisabled && globalThis.document?.activeElement === node) {
        globalThis.document.activeElement = globalThis.document.body;
      }
    },
    classList: {
      add(name) {
        const parts = new Set(node.className.split(/\s+/).filter(Boolean));
        parts.add(name);
        node.className = [...parts].join(" ");
      },
      remove(name) {
        node.className = node.className
          .split(/\s+/)
          .filter((part) => part && part !== name)
          .join(" ");
      },
      toggle(name, on) {
        if (on) this.add(name);
        else this.remove(name);
      },
      contains(name) {
        return node.className.split(/\s+/).includes(name);
      },
    },
    setAttribute() {},
    cloneNode: () => fakeElement(tag),
    contains(target) {
      if (target === node) return true;
      return node.children.some((child) => child === target || child.contains?.(target));
    },
    append(...children) {
      for (const child of children) {
        if (child && typeof child === "object") child.parentElement = node;
      }
      this.children.push(...children);
    },
    replaceChildren(...children) {
      for (const child of children) {
        if (child && typeof child === "object") child.parentElement = node;
      }
      this.children = children;
    },
    focus() {
      if (!isDisabled && globalThis.document) globalThis.document.activeElement = node;
    },
    click() {
      this.listeners.click?.();
    },
    listeners: {},
    addEventListener(type, listener) {
      this.listeners[type] = listener;
    },
  };
  return node;
}

function setUp(replies) {
  const elements = new Map();
  globalThis.document = {
    body: fakeElement("body"),
    getElementById(id) {
      if (!elements.has(id)) elements.set(id, fakeElement());
      return elements.get(id);
    },
    createElement: fakeElement,
    createElementNS: (_, tag) => fakeElement(tag),
  };
  const sent = [];
  globalThis.fetch = async (route, init) => {
    if (route === "api/recent") return { ok: true, json: async () => [] };

    sent.push({ route, body: JSON.parse(init.body) });
    const reply = replies.shift();
    if (reply instanceof Error) throw reply;

    return { ok: reply.status === 200, status: reply.status, text: async () => reply.text ?? "" };
  };

  // The text of a signal, which stands between its icon and its close button.
  const signal = () => elements.get("toast").children[1].textContent;
  let reloaded = 0;
  globalThis.location = { reload: () => (reloaded += 1) };
  globalThis.window = { ipc: { postMessage() {} } };

  return {
    sent,
    reloads: () => reloaded,
    error: () => ({
      shown: !elements.get("welcome-error")?.hidden,
      text: elements.get("welcome-error-text")?.textContent,
      actions: elements.get("welcome-error-actions")?.children ?? [],
    }),
    toast: () => (elements.get("toast")?.hidden === false ? signal() : null),
  };
}

async function screen({
  beforeSwitch = () => {},
  guardDraft = () => false,
  onQuestionDropped = () => {},
  onRecentRemoved = () => {},
  state = { projectOpen: true, repo: { name: "here" }, switching: false },
  welcomeEl = fakeElement(),
} = {}) {
  const { welcomeScreen } = await import("./welcome.js");
  return welcomeScreen({
    state,
    welcomeEl,
    codeEl: fakeElement(),
    guardDraft,
    leaveFocus() {},
    beforeSwitch,
    onQuestionDropped,
    onRecentRemoved,
  });
}

test("the welcome screen marks the page only while no project is open", async () => {
  setUp([]);
  const state = { projectOpen: false, repo: null, switching: false };
  const welcome = await screen({ state });
  const { classList } = document.body;

  welcome.show();
  assert.ok(classList.contains("welcome-mode"));
  assert.ok(classList.contains("no-project"));

  welcome.hide();
  state.projectOpen = true;
  state.repo = { name: "here", root: "/work/here" };
  welcome.show();
  assert.ok(classList.contains("welcome-mode"));
  assert.ok(!classList.contains("no-project"));
});

test("a run in progress offers to keep it running or stop it, and sends the choice", async () => {
  for (const [choice, sentFlags] of [
    [0, { stop: false, keepBackground: true }],
    [1, { stop: true, keepBackground: false }],
  ]) {
    const page = setUp([{ status: 409 }, { status: 200 }]);
    const welcome = await screen();
    assert.equal(await welcome.requestProject("api/open", "/work/other"), "conflict");
    assert.equal(document.activeElement, page.error().actions[0], "one Return away");
    assert.deepEqual(page.sent[0].body, {
      path: "/work/other",
      stop: false,
      keepBackground: false,
    });
    const { shown, text, actions } = page.error();
    assert.ok(shown);
    assert.equal(text, "A run is in progress. Keep it running, or stop it, and open other?");
    assert.deepEqual(
      actions.map((button) => [button.textContent, button.className]),
      [
        ["Keep it running and open", "button primary"],
        ["Stop the run and open", "button"],
      ],
    );

    assert.equal(await actions[choice].onclick(), true);
    assert.deepEqual(page.sent[1], {
      route: "api/open",
      body: { path: "/work/other", ...sentFlags },
    });
    assert.equal(page.reloads(), 1);
  }
});

test("a folder outside a repository offers to make it one; other failures offer nothing", async () => {
  const page = setUp([
    { status: 422, text: "not a git repository" },
    { status: 200 },
    { status: 400, text: "no such folder" },
    new Error("offline"),
  ]);
  let welcome = await screen();
  assert.equal(await welcome.requestProject("api/open", "/work/plain"), false);
  const refused = page.error();
  assert.equal(refused.text, "not a git repository");
  assert.deepEqual(
    refused.actions.map((button) => button.textContent),
    ["Make it a git repository"],
  );
  await refused.actions[0].onclick();
  assert.equal(page.sent[1].route, "api/init");
  assert.equal(page.reloads(), 1);

  // The reload starts the page afresh.
  welcome = await screen();
  assert.equal(await welcome.requestProject("api/open", "/work/gone"), false);
  assert.deepEqual(page.error().actions, [], "a refusal with no next step shows no button");
  assert.equal(await welcome.requestProject("api/open", "/work/far"), false);
  assert.equal(page.error().text, "cannot open /work/far: Error: offline");
  assert.deepEqual(page.error().actions, []);
});

test("the two answers to a run in progress go out once, whichever is pressed first", async (t) => {
  // The toast's own timer would keep the test process alive five seconds.
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const page = setUp([{ status: 409 }, { status: 200 }, { status: 200 }]);
  const welcome = await screen();
  await welcome.requestProject("api/open", "/work/other");
  const [keep, stop] = page.error().actions;

  const kept = keep.onclick();
  assert.ok(keep.disabled && stop.disabled, "both are answers to one question");
  // A second press while the first is on its way, through the button or a fresh open: refused
  // as busy, with a word why, and the buttons stay off while the first is still going.
  assert.equal(await stop.onclick(), "busy");
  assert.ok(keep.disabled && stop.disabled);
  assert.equal(await welcome.requestProject("api/open", "/work/third"), "busy");
  assert.equal(page.toast(), "Another project is opening.");
  assert.equal(await kept, true);
  assert.equal(page.sent.length, 2, "the question, then one answer");
  assert.deepEqual(page.sent[1].body, { path: "/work/other", stop: false, keepBackground: true });
});

test("an open waits for what must be saved first, and a refused one keeps it", async () => {
  const order = [];
  let release;
  const saved = new Promise((resolve) => (release = resolve));
  const page = setUp([{ status: 409 }]);
  const welcome = await screen({
    beforeSwitch: () => {
      order.push("save");
      return saved.then(() => order.push("saved"));
    },
  });
  const opening = welcome.requestProject("api/open", "/work/other");
  await Promise.resolve();
  assert.deepEqual(page.sent, [], "nothing is asked before the save is written");
  release();
  assert.equal(await opening, "conflict");
  assert.deepEqual(order, ["save", "saved"]);
  assert.equal(page.sent.length, 1);
});

test("an answer held back by a draft to save first gives the buttons back", async () => {
  let draft = false;
  const page = setUp([{ status: 409 }, { status: 200 }]);
  const welcome = await screen({ guardDraft: () => draft });
  await welcome.requestProject("api/open", "/work/other");
  const [keep, stop] = page.error().actions;
  draft = true;
  assert.equal(await keep.onclick(), false);
  assert.ok(!keep.disabled && !stop.disabled, "the question still stands");
  assert.equal(page.sent.length, 1, "nothing went out");
  draft = false;
  assert.equal(await stop.onclick(), true);
  assert.deepEqual(page.sent[1].body, { path: "/work/other", stop: true, keepBackground: false });
});

test("a note begun while the save is waited for holds the open back", async () => {
  let draft = false;
  let saved;
  const page = setUp([{ status: 200 }]);
  const welcome = await screen({
    guardDraft: () => draft,
    beforeSwitch: () => new Promise((resolve) => (saved = resolve)),
  });
  const opening = welcome.requestProject("api/open", "/work/other");
  draft = true;
  saved();
  assert.equal(await opening, false);
  assert.deepEqual(page.sent, [], "the open never went out");
  assert.equal(page.reloads(), 0, "the draft is not reloaded away");
  draft = false;
  const again = welcome.requestProject("api/open", "/work/other");
  saved();
  assert.equal(await again, true, "nothing else is left switching");
});

test("a question hidden for a draft comes back with the screen, and a failed answer drops it", async () => {
  const page = setUp([{ status: 409 }, new Error("offline")]);
  let dropped = 0;
  const welcome = await screen({ onQuestionDropped: () => (dropped += 1) });
  await welcome.requestProject("api/open", "/work/other");
  welcome.hide({ keepQuestion: true });
  assert.equal(page.error().shown, false);

  // The view with the draft is shown, which hides the screen again: already hidden, it stays.
  welcome.hide();
  welcome.show();
  assert.equal(page.error().shown, true, "the run question still stands");
  assert.equal(dropped, 0);

  const [keep, stop] = page.error().actions;
  assert.equal(await keep.onclick(), false);
  assert.equal(page.error().text, "cannot open /work/other: Error: offline");
  assert.deepEqual(page.error().actions, [], "a plain error replaces the question");
  assert.equal(dropped, 1, "what waited on the question goes with it");
  welcome.hide();
  welcome.show();
  assert.equal(page.error().shown, false, "and is not shown again");
  assert.ok(stop.disabled, "the old question's buttons stay off");
});

test("a refusal whose reason cannot be read still says why, in place of the question", async () => {
  const page = setUp([{ status: 409 }]);
  const welcome = await screen();
  await welcome.requestProject("api/open", "/work/other");
  const [keep, stop] = page.error().actions;
  globalThis.fetch = async () => ({
    ok: false,
    status: 500,
    text: async () => {
      throw new Error("stream cut");
    },
  });
  assert.equal(await keep.onclick(), false);
  assert.equal(page.error().text, "cannot open /work/other: Error: stream cut");
  assert.ok(stop.disabled, "replaced by the error, not left to answer");
});

test("leaving the screen any way but for a draft drops the run question for good", async () => {
  const page = setUp([{ status: 409 }, { status: 409 }]);
  let dropped = 0;
  const welcome = await screen({ onQuestionDropped: () => (dropped += 1) });
  await welcome.requestProject("api/open", "/work/other");
  welcome.hide();
  welcome.show();
  assert.equal(page.error().shown, false, "the question is not asked again later");
  assert.equal(dropped, 1, "what waited on it is dropped");
  welcome.hide();
  assert.equal(dropped, 1, "only once");

  // Escape, the Hub, a shortcut to the files: each hides the screen plainly.
  await welcome.requestProject("api/open", "/work/other");
  welcome.hide();
  welcome.show();
  assert.equal(page.error().shown, false);
  assert.equal(dropped, 2);
});

test("leaving the screen while an answer is on its way leaves it to the answer", async () => {
  const page = setUp([{ status: 409 }, { status: 200 }]);
  const dropped = [];
  let saved;
  const welcome = await screen({
    beforeSwitch: () => new Promise((resolve) => (saved = resolve)),
    onQuestionDropped: (path) => dropped.push(path),
  });
  const asked = welcome.requestProject("api/open", "/work/other");
  saved();
  await asked;
  const [keep] = page.error().actions;
  const kept = keep.onclick();
  welcome.hide();
  assert.deepEqual(dropped, [], "the Hub's task waits on the answer");
  saved();
  assert.equal(await kept, true);
  assert.equal(page.reloads(), 1);
  assert.deepEqual(dropped, []);
});

test("a question about another project drops the one standing, and one about the same goes on", async () => {
  const page = setUp([
    { status: 409 },
    { status: 409 },
    { status: 422, text: "/work/c is not in a git repository" },
  ]);
  const dropped = [];
  const welcome = await screen({ onQuestionDropped: (path) => dropped.push(path) });
  await welcome.requestProject("api/open", "/work/b");
  await welcome.requestProject("api/open", "/work/c");
  assert.deepEqual(dropped, ["/work/b"]);
  const [keep] = page.error().actions;
  assert.equal(await keep.onclick(), false);
  assert.equal(page.error().actions[0].textContent, "Make it a git repository");
  assert.deepEqual(dropped, ["/work/b"], "the question goes on about /work/c");
  welcome.hide();
  assert.deepEqual(dropped, ["/work/b", "/work/c"]);
});

test("an open the question did not ask for drops it first, and its answers do not", async () => {
  const page = setUp([{ status: 409 }, { status: 400, text: "no such folder" }]);
  const dropped = [];
  let saved = () => {};
  const welcome = await screen({
    beforeSwitch: () => new Promise((resolve) => (saved = resolve)),
    onQuestionDropped: (path) => dropped.push(path),
  });
  const asked = welcome.requestProject("api/open", "/work/a");
  saved();
  await asked;

  // Another folder, chosen from the recent list: the question about /work/a goes as it
  // starts, not once it fails, so the question is never back meanwhile to be answered.
  const other = welcome.requestProject("api/open", "/work/b");
  assert.deepEqual(dropped, ["/work/a"]);
  // Nor left on screen meanwhile, to be clicked: the open may be held back without a redraw.
  assert.equal(page.error().shown, false);
  assert.deepEqual(page.error().actions, []);
  welcome.hide();
  saved();
  assert.equal(await other, false);
  assert.deepEqual(dropped, ["/work/a"]);
  assert.equal(page.error().text, "no such folder");
  assert.deepEqual(page.error().actions, [], "the old question's buttons are not back");

  // And the Hub drops it before it keeps what to do: nothing is left to drop.
  welcome.dropQuestion();
  assert.deepEqual(dropped, ["/work/a"]);
});

test("a save that never settles holds an open back only so long", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const page = setUp([{ status: 200 }]);
  const welcome = await screen({ beforeSwitch: () => new Promise(() => {}) });
  const opening = welcome.requestProject("api/open", "/work/other");
  await Promise.resolve();
  assert.deepEqual(page.sent, [], "it waits for the save first");
  t.mock.timers.tick(2000);
  assert.equal(await opening, true);
  assert.equal(page.reloads(), 1);
});

test("what waited for an open goes once it is refused, and not once it opens", async () => {
  const page = setUp([{ status: 400, text: "no such folder" }, { status: 200 }]);
  const sent = [];
  const state = { projectOpen: true, repo: { name: "here" }, switching: false, whenSettled: [] };
  const welcome = await screen({ state });
  const refused = welcome.requestProject("api/open", "/work/gone");
  assert.equal(state.switching, true);
  state.whenSettled.push(() => sent.push(state.switching));
  assert.equal(await refused, false);
  assert.deepEqual(sent, [false], "sent once the open ended, in this project");
  assert.deepEqual(state.whenSettled, [], "and only once");

  const opened = welcome.requestProject("api/open", "/work/other");
  state.whenSettled.push(() => sent.push("too late"));
  assert.equal(await opened, true);
  assert.equal(page.reloads(), 1);
  assert.deepEqual(sent, [false], "the reload drops it: it would reach the next project");
});

test("a refusal whose reason is slow to read holds the switch until it is drawn", async () => {
  setUp([]);
  let release;
  const body = new Promise((resolve) => (release = resolve));
  globalThis.fetch = async (route) =>
    route === "api/recent"
      ? { ok: true, json: async () => [] }
      : { ok: false, status: 422, text: () => body };
  const state = { projectOpen: true, repo: { name: "here" }, switching: false, whenSettled: [] };
  const welcome = await screen({ state });
  const refused = welcome.requestProject("api/open", "/work/x");

  // Let the refusal arrive; its reason is still being read.
  for (let turn = 0; turn < 10; turn += 1) await Promise.resolve();
  assert.equal(state.switching, true, "the refused open still holds the switch");
  assert.equal(await welcome.requestProject("api/open", "/work/y"), "busy");
  release("not a repository");
  assert.equal(await refused, false);
  assert.equal(state.switching, false);
});

test("a moved or deleted recent project can be removed from its tile", async () => {
  setUp([]);
  let listed = [
    { name: "gone", path: "/work/gone", exists: false },
    { name: "kept", path: "/work/kept", exists: true },
  ];
  const calls = [];
  globalThis.fetch = async (route, init = {}) => {
    calls.push({ route, method: init.method ?? "GET" });
    if (route === "api/recent") return { ok: true, json: async () => listed };

    if (init.method === "DELETE" && route.startsWith("api/recent?path=")) {
      const target = decodeURIComponent(route.slice("api/recent?path=".length));
      listed = listed.filter((project) => project.path !== target);

      return { ok: true, json: async () => listed };
    }

    return { ok: false, status: 404, text: async () => "not found" };
  };
  const removed = [];
  const welcome = await screen({
    state: { projectOpen: false, repo: null, switching: false },
    onRecentRemoved: (path) => removed.push(path),
  });
  await welcome.loadRecent();
  const recent = document.getElementById("recent");
  // Two recent project slots followed by the Open tile.
  assert.equal(recent.children.length, 3);
  const [goneSlot, keptSlot] = recent.children;
  assert.equal(goneSlot.className, "project-slot is-missing");
  assert.equal(keptSlot.className, "project-slot");
  assert.equal(goneSlot.children[0].disabled, true);
  const removeBtn = goneSlot.children[1];
  assert.equal(removeBtn.className, "project-remove");

  removeBtn.listeners.click();
  for (let turn = 0; turn < 5; turn += 1) await Promise.resolve();

  assert.deepEqual(calls, [
    { route: "api/recent", method: "GET" },
    { route: "api/recent?path=%2Fwork%2Fgone", method: "DELETE" },
  ]);
  assert.deepEqual(removed, ["/work/gone"]);
  assert.equal(recent.children.length, 2);

  // A line reads: its number, its name, and the folder it is in.
  const line = recent.children[0].children[0].children;
  assert.deepEqual(
    line.map((part) => part.textContent),
    ["1", "kept", "/work"],
  );
});

test("every project is shown, however many: the Hub follows each of them", async () => {
  setUp([]);
  const listed = Array.from({ length: 14 }, (_, index) => ({
    name: `p${index}`,
    path: `/work/p${index}`,
    exists: true,
  }));
  globalThis.fetch = async () => ({ ok: true, json: async () => listed });
  const welcome = await screen({ state: { projectOpen: false, repo: null, switching: false } });
  await welcome.loadRecent();

  // The projects, and Open a folder.
  assert.equal(document.getElementById("recent").children.length, 15);
});

test("removing a focused recent project restores focus, guards races, and handles errors", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const page = setUp([]);
  let listed = [
    { name: "gone", path: "/work/gone", exists: false },
    { name: "kept", path: "/work/kept", exists: true },
  ];
  let resolveSlowGet = null;
  let deleteMode = "ok";
  let deleteCount = 0;
  globalThis.fetch = async (route, init = {}) => {
    if (route === "api/recent" && !init.method) {
      if (resolveSlowGet === "wait") {
        return new Promise((resolve) => {
          resolveSlowGet = () => resolve({ ok: true, json: async () => listed });
        });
      }
      return { ok: true, json: async () => listed };
    }
    if (init.method === "DELETE" && route.startsWith("api/recent?path=")) {
      deleteCount += 1;
      if (deleteMode === "fail") {
        return { ok: false, status: 500, text: async () => "disk full" };
      }

      const target = decodeURIComponent(route.slice("api/recent?path=".length));
      listed = listed.filter((project) => project.path !== target);

      return { ok: true, json: async () => listed };
    }
    return { ok: false, status: 404, text: async () => "not found" };
  };

  const removed = [];
  const welcome = await screen({
    state: { projectOpen: false, repo: null, switching: false },
    onRecentRemoved: (path) => removed.push(path),
  });
  await welcome.loadRecent();
  const recent = document.getElementById("recent");

  // Error path: shows toast, re-enables the remove button, and does not notify the Hub.
  deleteMode = "fail";
  const failBtn = recent.children[0].children[1];
  failBtn.focus();
  failBtn.listeners.click();
  for (let turn = 0; turn < 5; turn += 1) await Promise.resolve();
  assert.equal(page.toast(), "disk full");
  assert.equal(recent.children[0].children[1].disabled, false);
  assert.deepEqual(removed, []);

  // Race path: a slow GET started before DELETE must not resurrect the deleted tile,
  // double-clicking DELETE fires once, and focus moves to the next tile's button.
  deleteMode = "ok";
  deleteCount = 0;
  resolveSlowGet = "wait";
  const slowLoad = welcome.loadRecent();
  const removeBtn = recent.children[0].children[1];
  removeBtn.focus();
  removeBtn.listeners.click();
  removeBtn.listeners.click();
  for (let turn = 0; turn < 5; turn += 1) await Promise.resolve();
  assert.equal(deleteCount, 1);
  assert.deepEqual(removed, ["/work/gone"]);
  assert.equal(recent.children.length, 2);
  assert.equal(document.activeElement, recent.children[0].children[0]);

  resolveSlowGet();
  await slowLoad;
  assert.equal(recent.children.length, 2, "stale GET did not resurrect removed project");
});

test("a digit opens the project it numbers, and the arrows move down and up the contents", async () => {
  setUp([]);
  const welcomeEl = fakeElement();
  const welcome = await screen({ welcomeEl });
  welcome.show();
  const [here, open] = document.getElementById("recent").children;
  assert.equal(document.activeElement, here);

  // Open a folder is the second line, and has no number.
  assert.equal(welcome.key({ key: "2" }), false);
  assert.equal(welcome.key({ key: "x" }), false);
  assert.equal(welcome.key({ key: "ArrowDown" }), true);
  assert.equal(document.activeElement, open);
  assert.equal(welcome.key({ key: "ArrowDown" }), true, "the last line keeps the focus");
  assert.equal(document.activeElement, open);
  assert.equal(welcome.key({ key: "ArrowUp" }), true);
  assert.equal(document.activeElement, here);

  // A key with Command is the menu's, and one typed into a field is the field's.
  assert.equal(welcome.key({ key: "1", metaKey: true }), false);
  assert.equal(welcome.key({ key: "1", target: { tagName: "INPUT" } }), false);
  assert.equal(welcomeEl.hidden, false);

  // A key held down does not open again, and nothing opens over a project that is opening.
  assert.equal(welcome.key({ key: "1", repeat: true }), false);
  assert.equal(welcomeEl.hidden, false);

  // The open project is the first: its number leads back to it.
  assert.equal(welcome.key({ key: "1" }), true);
  assert.equal(welcomeEl.hidden, true);
});

test("with no project yet the page asks only for a folder, once the list was read", async () => {
  setUp([]);
  const welcomeEl = fakeElement();
  const state = { projectOpen: false, repo: null, switching: false };
  const welcome = await screen({ state, welcomeEl });
  welcome.show();
  const recent = document.getElementById("recent");
  assert.equal(recent.children.length, 0, "nothing before the list is read");
  assert.ok(!welcomeEl.classList.contains("is-first"));
  await welcome.loadRecent();
  assert.equal(recent.children.length, 1);
  assert.ok(welcomeEl.classList.contains("is-first"));
  assert.equal(document.getElementById("welcome-title").textContent, "Open a project");
  assert.equal(document.activeElement, recent.children[0]);
  assert.equal(welcome.key({ key: "1" }), false, "Open a folder has no number");
});
