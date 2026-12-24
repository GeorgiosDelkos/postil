import assert from "node:assert/strict";
import test from "node:test";

import { changesWalkthrough } from "./changes-walkthrough.js";

// What `walkthroughParts` draws, each part as the texts in it, with a finding as its message.
function drawnParts({ groups, rest }, files, findings) {
  const node = () => ({
    dataset: {},
    children: [],
    textContent: "",
    append(...items) {
      this.children.push(...items);
    },
  });
  const textsOf = ({ textContent, children }) =>
    [textContent, ...children.flatMap(textsOf)].filter(Boolean);
  const named = (text) => Object.assign(node(), { textContent: text });
  const previous = globalThis.document;
  globalThis.document = { createElement: node };
  try {
    const { walkthroughParts } = changesWalkthrough({
      view: { eyesFirst: false, shown: { run: { findings } } },
      lineLimits: () => () => 400,
      riskLabel: named,
      findingCards: (cards) => named(cards.map(({ message }) => message).join(", ")),
    });
    const marks = new Map(files.map((file) => [file, { findings: { placed: new Map() } }]));

    return walkthroughParts({ groups, rest }, files, marks).map(textsOf);
  } finally {
    globalThis.document = previous;
  }
}

test("a finding beside no changed line shows in the first step on its file, even one that names no changes", () => {
  const files = [{ path: "a.txt", hunks: [] }];
  const step = { path: "a.txt", risk: "routine", lines: { start: 90, end: 91 } };
  const groups = [
    { step, number: 1, entries: [], shownIn: [] },
    { step: { path: "b.txt", risk: "routine" }, number: 2, entries: [], shownIn: [1] },
  ];
  const findings = [{ path: "a.txt", line: 50, message: "Unused." }];

  const parts = drawnParts({ groups, rest: [] }, files, findings);
  assert.deepEqual(
    parts.map((texts) => texts[0]),
    ["Step 2 of 2", "Step 1 of 2"],
  );
  assert.ok(!parts[0].includes("Unused."));
  assert.ok(parts[1].includes("Names no changed lines."));
  assert.ok(parts[1].includes("Unused."));
});
