import assert from "node:assert/strict";
import { test } from "node:test";

import { plannerChoices } from "./plan-agents.js";

test("a plan's agent that is no longer here stays the one shown, and says so", () => {
  const found = ["Claude", "Grok"];
  const pairs = [
    ["Claude", "Claude"],
    ["Grok", "Grok"],
  ];
  assert.deepEqual(plannerChoices(found, "Grok"), pairs);
  assert.deepEqual(plannerChoices(found, "Codex"), [["Codex", "Codex (not found)"], ...pairs]);
  assert.deepEqual(plannerChoices(found, undefined), pairs);
});
