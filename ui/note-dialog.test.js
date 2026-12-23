import assert from "node:assert/strict";
import test from "node:test";

import { noteDialog } from "./note-dialog.js";

// As much of a `<dialog>` as opening one takes: whether it shows, and its listeners kept.
function fakeDialog() {
  return {
    open: false,
    shown: 0,
    addEventListener() {},
    querySelector: () => null,
    showModal() {
      this.open = true;
      this.shown += 1;
    },
    close() {
      this.open = false;
    },
  };
}

test("a card of a note deleted since opens no dialog", () => {
  const dialogEl = fakeDialog();
  const dialog = noteDialog(dialogEl, { find: () => null });
  dialog.open("N7");
  assert.equal(dialogEl.shown, 0, "shown, it would hold the note drawn in it last");
  assert.equal(dialog.isOpen(), false);
});

class FakeNode extends EventTarget {
  constructor(tag) {
    super();
    this.tagName = tag.toUpperCase();
    this.className = "";
    this.textContent = "";
    this.value = "";
    this.title = "";
    this.disabled = false;
    this.open = false;
    this.isConnected = true;
    this.parentNode = null;
    this.children = [];
    this.dataset = {};
    this.attributes = new Map();
    this.scrollTop = 0;
    this.classList = {
      add: (...names) => {
        const set = new Set(this.className.split(/\s+/).filter(Boolean));
        for (const n of names) set.add(n);
        this.className = [...set].join(" ");
      },
      remove: (...names) => {
        const drop = new Set(names);
        this.className = this.className
          .split(/\s+/)
          .filter((n) => n && !drop.has(n))
          .join(" ");
      },
      contains: (n) => this.className.split(/\s+/).includes(n),
    };
  }
  get firstChild() {
    return this.children[0] ?? null;
  }
  get firstElementChild() {
    return this.children.find((c) => c.tagName !== "#TEXT") ?? null;
  }
  get childNodes() {
    return this.children;
  }
  setAttribute(k, v) {
    this.attributes.set(k, String(v));
  }
  append(...items) {
    for (const item of items) {
      if (item === null || item === undefined) continue;
      if (typeof item === "string") {
        const text = new FakeNode("#text");
        text.textContent = item;
        text.parentNode = this;
        this.children.push(text);
        this.textContent += item;
      } else {
        item.parentNode = this;
        this.children.push(item);
      }
    }
  }
  replaceChildren(...items) {
    this.children = [];
    this.textContent = "";
    this.append(...items);
  }
  replaceWith(other) {
    if (!this.parentNode) return;
    const idx = this.parentNode.children.indexOf(this);
    if (idx >= 0) {
      other.parentNode = this.parentNode;
      this.parentNode.children[idx] = other;
    }
  }
  contains(node) {
    let cur = node;
    while (cur) {
      if (cur === this) return true;
      cur = cur.parentNode;
    }
    return false;
  }
  focus() {}
  showModal() {
    this.open = true;
  }
  close() {
    if (!this.open) return;
    this.open = false;
    this.dispatchEvent(new Event("close"));
  }
  click() {
    if (!this.disabled) this.dispatchEvent(new Event("click"));
  }
  querySelector(selector) {
    return this.querySelectorAll(selector)[0] ?? null;
  }
  querySelectorAll(selector) {
    const cls = selector.startsWith(".") ? selector.slice(1) : null;
    const out = [];
    const visit = (node) => {
      if (cls && node.classList?.contains(cls)) out.push(node);
      for (const child of node.children ?? []) visit(child);
    };
    for (const child of this.children) visit(child);

    return out;
  }
  getElementsByClassName(names) {
    const wanted = names.split(/\s+/).filter(Boolean);
    const out = [];
    const visit = (node) => {
      if (wanted.every((w) => node.classList?.contains(w))) out.push(node);
      for (const child of node.children ?? []) visit(child);
    };
    for (const child of this.children) visit(child);

    return out;
  }
}

async function withFakeDom(fn) {
  const prevDoc = globalThis.document;
  globalThis.document = {
    activeElement: null,
    createElement: (tag) => new FakeNode(tag),
    createElementNS: (_ns, tag) => new FakeNode(tag),
  };
  try {
    await fn();
  } finally {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
  }
}

test("canResolve and resolveOpen refuse while an ask run is live and allow once ended", async () => {
  await withFakeDom(async () => {
    const dialogEl = new FakeNode("dialog");
    const note = {
      id: "N1",
      path: "src/a.rs",
      target: "lines",
      lines: { start: 1, end: 1 },
      snippet: "a",
      body: "Why?",
      anchor: "found",
      intent: "ask",
      state: { kind: "inRun", run: "R1" },
    };
    let run = { id: "R1", agent: "Claude", status: "running", entries: [], notes: ["N1"] };
    let resolved = 0;
    const dialog = noteDialog(dialogEl, {
      find: (id) => (id === "N1" ? { note, run } : null),
      canSend: () => false,
      agent: () => "Claude",
      reviewOf: () => null,
      reviewers: () => [],
      busy: () => "",
      threadLive: () => run.status === "running",
      showInCode() {},
      send() {},
      remove() {},
      workDeletedWith: () => "",
      resolve() {
        resolved += 1;
      },
      reopen() {},
      editNote: async () => true,
      showRun() {},
      answerQuestion() {},
      startReview() {},
      makeNote: async () => null,
      openRun() {},
      remember() {},
      openMemory() {},
      createIssue: null,
    });
    dialog.open("N1");
    assert.equal(dialog.canResolve(), false);
    assert.equal(dialog.resolveOpen(), false);
    assert.equal(resolved, 0);

    run = { ...run, status: "ended" };
    dialog.draw();
    assert.equal(dialog.canResolve(), true);
    assert.equal(dialog.resolveOpen(), true);
    assert.equal(resolved, 1);
  });
});

test("createIssueButton stays disabled across footer redraws while in flight", async () => {
  await withFakeDom(async () => {
    const dialogEl = new FakeNode("dialog");
    const note = {
      id: "N2",
      path: "src/a.rs",
      target: "lines",
      lines: { start: 1, end: 1 },
      snippet: "a",
      body: "Fix this bug",
      anchor: "found",
      state: { kind: "open" },
    };
    let sendable = true;
    let calls = 0;
    let finishCreate;
    const dialog = noteDialog(dialogEl, {
      find: (id) => (id === "N2" ? { note, run: null } : null),
      canSend: () => sendable,
      agent: () => "Claude",
      reviewOf: () => null,
      reviewers: () => [],
      busy: () => "",
      threadLive: () => false,
      showInCode() {},
      send() {},
      remove() {},
      workDeletedWith: () => "",
      resolve() {},
      reopen() {},
      editNote: async () => true,
      showRun() {},
      answerQuestion() {},
      startReview() {},
      makeNote: async () => null,
      openRun() {},
      remember() {},
      openMemory() {},
      createIssue: () =>
        new Promise((resolve) => {
          calls += 1;
          finishCreate = resolve;
        }),
    });
    dialog.open("N2");
    const btn1 = dialogEl.querySelector(".note-dialog-issue");
    assert.ok(btn1);
    btn1.click();
    assert.equal(calls, 1);

    // Trigger a footer redraw while createIssue is still pending.
    sendable = false;
    dialog.draw();
    const btn2 = dialogEl.querySelector(".note-dialog-issue");
    assert.equal(btn2.disabled, true, "rebuilt button stays disabled while in flight");
    btn2.click();
    assert.equal(calls, 1, "duplicate click is blocked across footer redraw");

    finishCreate(true);
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(dialog.isOpen(), false);
  });
});
