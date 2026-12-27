import assert from "node:assert/strict";
import { test } from "node:test";

import { plannerChoices, standsFor } from "./plan-agents.js";

test("a plan's agent that is no longer here stays the one shown, and says so", () => {
  const found = ["Claude", "Grok"];
  const pairs = [
    ["Claude", "Claude"],
    ["Grok", "Grok"],
  ];
  assert.deepEqual(plannerChoices(found, "Grok"), pairs);
  assert.deepEqual(plannerChoices(found, "Codex"), [["Codex", "Codex (not found)"], ...pairs]);
  assert.deepEqual(plannerChoices(found, undefined), pairs);
  assert.deepEqual(plannerChoices(undefined, "Codex"), [["Codex", "Codex"]], "not looked yet");
});

test("an agent the settings chose for a plan stops planning it once it is turned off", () => {
  const known = { on: ["Claude"] };
  assert.equal(standsFor({ agent: "Grok" }, known), false);
  assert.equal(standsFor({ agent: "Grok", agentPicked: true }, known), true);
  assert.equal(standsFor({ agent: "Claude" }, known), true);
  assert.equal(standsFor({}, null), false);
});
