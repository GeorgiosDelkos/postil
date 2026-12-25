import assert from "node:assert/strict";
import test from "node:test";

import { nodeDialog } from "./diagram-node-dialog.js";

// An element with as much of the DOM as the dialog uses.
function fakeElement() {
  return {
    dataset: {},
    children: [],
    open: false,
    setAttribute() {},
    addEventListener() {},
    append(...items) {
      this.children.push(...items);
    },
    replaceChildren(...items) {
      this.children = items;
    },
    get firstChild() {
      return this.children[0];
    },
    showModal() {
      this.open = true;
    },
  };
}

test("a node's dialog opens while a change map is read and no diagram is drawn", () => {
  const previous = globalThis.document;
  globalThis.document = {
    createElement: fakeElement,
    createElementNS: fakeElement,
    createTextNode: (text) => text,
  };
  try {
    const dialogEl = fakeElement();
    const openNode = nodeDialog({
      view: { drawn: null, analysis: { data: { diagrams: [] } } },
      dialogEl,
      notes: () => [],
      current: () => null,
      shownAnalysis: () => null,
      checkoutNode: (node) => node,
      checkoutDiagram: (diagram) => ({ ...diagram, nodes: diagram.nodes }),
      liveRun: () => null,
    });
    openNode({ id: "a", label: "A", kind: "module", summary: "", detail: "", anchors: [] });
    assert.ok(dialogEl.open);
    assert.equal(dialogEl.children.length, 3);
  } finally {
    globalThis.document = previous;
  }
});
