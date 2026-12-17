import test from "node:test";
import assert from "node:assert/strict";

import { autopilotIdle } from "./hub-sheets.js";

test("the Autopilot sheet says why nothing was done", () => {
  const rules = { autoReviewPrs: false, autoImplementLabel: null };
  assert.equal(autopilotIdle(null, rules), "Reading…");
  assert.equal(autopilotIdle({ enabled: false }, rules), "Nothing done yet");
  assert.match(autopilotIdle({ enabled: true }, rules), /^No rule is on/);
  const ruled = { ...rules, autoImplementLabel: "postil:auto" };
  assert.match(autopilotIdle({ enabled: true }, ruled), /new on GitHub from now on/);
});
