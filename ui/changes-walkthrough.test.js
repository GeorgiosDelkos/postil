import assert from "node:assert/strict";
import test from "node:test";

import { changesWalkthrough } from "./changes-walkthrough.js";
import { findingsByLine, parsePatch, walkthrough } from "./patch.js";

// What `walkthroughParts` draws of `patch` under `steps`, each part as the texts in it. A hunk is
// drawn as its header, and a finding as its text.
function drawnParts(patch, steps, findings, { eyesFirst = false } = {}) {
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
      view: { eyesFirst, shown: { run: { findings } } },
      lineLimits: () => () => 400,
      riskLabel: named,
      findingCards: (cards) => named(cards.map(({ text }) => text).join(", ")),
      fileHead: ({ path }) => named(path),
      hunkView: (_file, hunk) => ({
        node: named(hunk.header),
        drawn: hunk.lines.length,
        accounted: hunk.lines.length,
      }),
    });
    const files = parsePatch(patch);
    const marks = new Map(
      files.map((file) => [file, { findings: findingsByLine(file, findings) }]),
    );

    return walkthroughParts(walkthrough(files, steps), files, marks).map(textsOf);
  } finally {
    globalThis.document = previous;
  }
}

test("a finding beside no changed line shows in the first step on its file, even one that names no changes", () => {
  const patch = `diff --git a/a.txt b/a.txt
index 7898192..4d1c4fb 100644
--- a/a.txt
+++ b/a.txt
@@ -1,3 +1,3 @@
 a
-prompt 1
+prompt 2
 c
`;
  const steps = [
    { path: "a.txt", risk: "routine", lines: { start: 90, end: 91 } },
    { path: "a.txt", risk: "routine", lines: { start: 1, end: 3 } },
  ];
  const findings = [{ path: "a.txt", line: 50, text: "Unused." }];

  const [changed, unchanged, ...more] = drawnParts(patch, steps, findings);
  assert.deepEqual(more, []);
  assert.equal(changed[0], "Step 2 of 2");
  assert.ok(!changed.includes("Unused."));
  assert.equal(unchanged[0], "Step 1 of 2");
  assert.ok(unchanged.includes("Names no changed lines."));
  assert.ok(unchanged.includes("Unused."));

  // Eyes first, the step that holds the finding leads.
  const [first] = drawnParts(patch, steps, findings, { eyesFirst: true });
  assert.equal(first[0], "Step 1 of 2");
  assert.ok(first.includes("Unused."));
});
