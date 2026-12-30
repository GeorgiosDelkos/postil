import assert from "node:assert/strict";
import test from "node:test";

import {
  addReviewer,
  adapterLines,
  agentRows,
  agentState,
  autopilotOf,
  checkedRepositories,
  dailyLimits,
  setCheckCommands,
  codeMetrics,
  formatSlot,
  canSetUp,
  memoryState,
  moveReviewer,
  pickedReviewers,
  removeCustomAgent,
  removeReviewer,
  reviewCandidates,
  saveCustomAgent,
  setAgent,
  setAgentModel,
  setAnalyzer,
  setAnalyzerModel,
  setAgentMemory,
  setAutoTriage,
  setIssueEvalIntervalHours,
  updateAutopilot,
  setEnabled,
  setHardHumanGate,
  setPlanner,
  setPlannerModel,
  setPlanJudge,
  setPlanJudgeModel,
  setReviewerModel,
  settingsEffects,
} from "./settings.js";
import { modelSelectOptions } from "./settings-controls.js";
import { SCAN_POLL_MS } from "./settings-requests.js";
import { pendingImplLabelSave } from "./settings-autopilot.js";
import { settingsDialog } from "./settings-dialog.js";

const BUILT_IN = ["Claude", "Codex", "Antigravity", "Grok", "OpenCode"];

// Settings as api/settings returns them, with one custom agent in use as the agent and Grok
// reviewing twice, once on a chosen model.
function settings() {
  return {
    theme: "system",
    codeFontSize: 13,
    tabWidth: 4,
    reopenLastProject: false,
    customAgents: [{ name: "Local", command: "local-agent --acp" }],
    enabledAgents: ["Grok", "Local", "Claude"],
    agent: { name: "Local", model: null },
    analyzer: null,
    reviewers: [
      { name: "Grok", model: "grok-4.7" },
      { name: "Grok", model: null },
    ],
    agentMemory: false,
  };
}

const slot = (name, model = null) => ({ name, model });

// Their names, for the tests that check only which agents a list holds.
const names = (slots) => slots.map((each) => each.name);

test("the line height keeps the 22 px to 13 px proportion at every offered size", () => {
  assert.deepEqual(codeMetrics(13), { fontSize: 13, lineHeight: 22 });
  assert.equal(codeMetrics(11).lineHeight, 19);
  assert.equal(codeMetrics(20).lineHeight, 34);
});

test("a change of the window's look asks neither a check of the analysis nor a Hub redraw", () => {
  const before = settings();
  assert.deepEqual(settingsEffects(null, before), { analyzer: true, workflow: true });
  for (const look of [{ theme: "dark" }, { codeFontSize: 15 }, { tabWidth: 2 }]) {
    assert.deepEqual(settingsEffects(before, { ...settings(), ...look }), {
      analyzer: false,
      workflow: false,
    });
  }

  const reviewers = removeReviewer(before, 0).settings;
  assert.deepEqual(settingsEffects(before, reviewers), { analyzer: false, workflow: true });
  const analyzer = setAnalyzer(before, "Grok").settings;
  assert.deepEqual(settingsEffects(before, analyzer), { analyzer: true, workflow: true });
  const gate = { ...settings(), lanes: { hardHumanGate: false, autoTriage: true } };
  assert.deepEqual(settingsEffects(before, gate), { analyzer: false, workflow: true });
});

test("rows say which agents are enabled and what each one is used for", () => {
  const agents = [
    { name: "Claude", command: "c", builtIn: true, found: "/bin/claude" },
    { name: "Grok", command: "g", builtIn: true, found: null },
    { name: "Antigravity", command: "m", builtIn: true, found: null },
    { name: "Local", command: "l", builtIn: false, found: null },
  ];
  const rows = agentRows(agents, settings());
  assert.deepEqual(
    rows.map((row) => [row.name, row.enabled, row.usage]),
    [
      ["Claude", true, null],
      ["Grok", true, "it reviews the agent's work"],
      ["Antigravity", false, null],
      ["Local", true, "notes are sent to it"],
    ],
  );
  assert.equal(rows[0].found, "/bin/claude", "the scan's fields are kept");
});

test("a row's state: found first, then a pending check, then on but missing", () => {
  const state = (row) => agentState(row).kind;
  // Found wins over a pending check and over being on.
  assert.equal(state({ found: "/bin/x", pendingCheck: true, enabled: true }), "installed");
  assert.equal(state({ found: null, pendingCheck: true, enabled: true }), "unchecked");
  assert.equal(state({ found: null, enabled: true }), "missing");
  assert.equal(state({ found: null, enabled: false }), "absent");
  assert.equal(agentState({ found: null, enabled: true }).label, "Not found on PATH");
  assert.equal(agentState({ found: null, enabled: false }).label, "Not installed");
});

test("a row says which adapter Postil keeps for its agent, and when an update failed", () => {
  const lines = (adapter, found = "/bin/claude") =>
    adapterLines({ name: "Claude", found, adapter });
  assert.deepEqual(lines(null), []);
  assert.deepEqual(adapterLines({ name: "Local", found: "/bin/local" }), []);
  assert.deepEqual(lines({ version: "0.120.1", failed: null }), [
    "Adapter 0.120.1, kept up to date by Postil",
  ]);
  assert.deepEqual(lines({ version: null, failed: null }), [
    "Adapter not installed by Postil yet: starts through npx",
  ]);
  assert.deepEqual(lines({ version: "0.120.1", failed: "npm failed: E404" }), [
    "Adapter 0.120.1, kept up to date by Postil",
    "Its last update failed: npm failed: E404",
  ]);
  assert.deepEqual(lines({ version: null, failed: "npm is not installed" }), [
    "Adapter not installed by Postil yet: starts through npx",
    "Its last update failed: npm is not installed",
  ]);
  // None is kept for an agent that is not installed.
  assert.deepEqual(lines({ version: null, failed: null }, null), []);
});

test("an agent can be turned off only while nothing uses it", () => {
  assert.deepEqual(setEnabled(settings(), "Claude", false).settings.enabledAgents, [
    "Grok",
    "Local",
  ]);
  assert.match(setEnabled(settings(), "Local", false).error, /while notes are sent to it/);
  assert.match(setEnabled(settings(), "Grok", false).error, /while it reviews/);
  assert.deepEqual(setEnabled(settings(), "Antigravity", true).settings.enabledAgents, [
    "Grok",
    "Local",
    "Claude",
    "Antigravity",
  ]);
  const same = settings();
  assert.equal(setEnabled(same, "Grok", true).settings, same, "no change, same object");
});

test("the analyzer is chosen among enabled agents and cannot be turned off or removed", () => {
  const chosen = setAnalyzer(settings(), "Claude").settings;
  assert.deepEqual(chosen.analyzer, slot("Claude"));
  assert.match(setEnabled(chosen, "Claude", false).error, /while it analyzes the repository/);
  assert.match(setAnalyzer(settings(), "Gemini").error, /Turn Gemini on first/);
  const fast = setAnalyzerModel(chosen, "fast").settings;
  assert.deepEqual(fast.analyzer, slot("Claude", "fast"));
  assert.deepEqual(setAnalyzer(fast, "Claude").settings.analyzer, slot("Claude", "fast"));
  assert.deepEqual(setAnalyzer(fast, "Grok").settings.analyzer, slot("Grok"));
  assert.equal(setAnalyzer(fast, null).settings.analyzer, null);
  assert.match(setAnalyzerModel(settings(), "x").error, /Choose the analyzer/);

  const custom = setAnalyzer(setAgent(settings(), "Claude").settings, "Local").settings;
  assert.match(removeCustomAgent(custom, "Local").error, /cannot be removed while it analyzes/);
  const renamed = saveCustomAgent(
    setAnalyzerModel(custom, "big").settings,
    { name: "Mine", command: "mine --acp" },
    "Local",
    BUILT_IN,
  ).settings;
  assert.deepEqual(renamed.analyzer, slot("Mine", "big"), "renamed, its model kept");
});

test("the planner is an enabled agent with a model of its own, and none is Postil's choice", () => {
  const chosen = setPlannerModel(setPlanner(settings(), "Local").settings, "big").settings;
  assert.deepEqual(chosen.planner, slot("Local", "big"));
  const idle = setAgent(chosen, "Claude").settings;
  assert.match(setEnabled(idle, "Local", false).error, /while it writes the plans/);
  assert.match(setPlanner(settings(), "Gemini").error, /Turn Gemini on first/);
  assert.deepEqual(setPlanner(chosen, "Grok").settings.planner, slot("Grok"));
  assert.equal(setPlanner(chosen, null).settings.planner, null);
  assert.match(setPlannerModel(settings(), "x").error, /Choose the planner/);

  const judged = setPlanJudgeModel(setPlanJudge(settings(), "Claude").settings, "opus").settings;
  assert.deepEqual(judged.planJudge, slot("Claude", "opus"));
  assert.match(setEnabled(judged, "Claude", false).error, /while it judges the plans/);
  assert.deepEqual(setPlanJudge(judged, "Grok").settings.planJudge, slot("Grok"));
  assert.match(setPlanJudgeModel(settings(), "x").error, /Choose the plan judge/);

  const mine = { name: "Mine", command: "mine --acp" };
  const both = setPlanJudge(chosen, "Local").settings;
  const renamed = saveCustomAgent(both, mine, "Local", BUILT_IN).settings;
  assert.deepEqual(renamed.planner, slot("Mine", "big"));
  assert.deepEqual(renamed.planJudge, slot("Mine"));
});

test("a new custom agent is trimmed, enabled, and checked as the Rust process checks it", () => {
  const typed = { name: " Aider ", command: " aider --acp " };
  const added = saveCustomAgent(settings(), typed, null, BUILT_IN);
  assert.deepEqual(added.settings.customAgents.at(-1), { name: "Aider", command: "aider --acp" });
  assert.deepEqual(added.settings.enabledAgents.at(-1), "Aider");

  const refused = (agent) => saveCustomAgent(settings(), agent, null, BUILT_IN).error;
  assert.match(refused({ name: "  ", command: "x" }), /Give the agent a name/);
  assert.match(refused({ name: "a".repeat(41), command: "x" }), /at most 40 characters/);
  assert.equal(refused({ name: "a".repeat(40), command: "x" }), undefined, "40 is allowed");
  assert.match(refused({ name: "grok", command: "x" }), /already an agent called grok/);
  assert.match(refused({ name: "LOCAL", command: "x" }), /already an agent called LOCAL/);
  assert.match(refused({ name: "New", command: "   " }), /Give the command/);
  assert.match(
    refused({ name: "New", command: "./bin/agent --acp" }),
    /on PATH or an absolute path, not \.\/bin\/agent/,
  );
  assert.equal(refused({ name: "New", command: "/opt/bin/agent --acp" }), undefined);
  for (const command of ['run "a b"', "run 'a'", "run a\\ b"]) {
    assert.match(refused({ name: "New", command }), /cannot hold quotes/, command);
  }
});

test("renaming a custom agent renames it wherever it is chosen", () => {
  // Local is the agent, on a model, and also the second of three reviewers, on another.
  const before = {
    ...settings(),
    agent: slot("Local", "big"),
    reviewers: [slot("Grok"), slot("Local", "small"), slot("Claude")],
  };
  const renamed = saveCustomAgent(
    before,
    { name: "Mine", command: "mine --acp" },
    "Local",
    BUILT_IN,
  ).settings;
  assert.deepEqual(renamed.customAgents, [{ name: "Mine", command: "mine --acp" }]);
  assert.deepEqual(renamed.enabledAgents, ["Grok", "Mine", "Claude"]);
  assert.deepEqual(renamed.agent, slot("Mine", "big"), "the model goes with the agent");
  assert.deepEqual(renamed.reviewers, [slot("Grok"), slot("Mine", "small"), slot("Claude")]);

  const kept = saveCustomAgent(settings(), { name: "Local", command: "other" }, "Local", BUILT_IN);
  assert.equal(kept.error, undefined, "keeping its own name is not a clash");
  assert.deepEqual(kept.settings.customAgents, [{ name: "Local", command: "other" }]);
});

test("a custom agent in use cannot be removed; a free one leaves every list", () => {
  assert.match(removeCustomAgent(settings(), "Local").error, /cannot be removed while notes/);
  const free = setAgent(settings(), null).settings;
  const removed = removeCustomAgent(free, "Local").settings;
  assert.deepEqual(removed.customAgents, []);
  assert.deepEqual(removed.enabledAgents, ["Grok", "Claude"]);
});

test("the agent and reviewers are chosen among enabled agents only", () => {
  assert.deepEqual(setAgent(settings(), "Claude").settings.agent, slot("Claude"));
  assert.equal(setAgent(settings(), null).settings.agent, null);
  assert.match(setAgent(settings(), "Antigravity").error, /Turn Antigravity on first/);
  const reviewers = addReviewer(settings(), "Claude").settings.reviewers;
  assert.deepEqual(reviewers.at(-1), slot("Claude"), "a new reviewer runs its default model");
  assert.deepEqual(names(reviewers), ["Grok", "Grok", "Claude"]);
  assert.match(addReviewer(settings(), "Antigravity").error, /Turn Antigravity on first/);
});

test("switching the agent resets its model, and choosing the same one keeps it", () => {
  const chosen = setAgentModel(settings(), "fast").settings;
  assert.deepEqual(chosen.agent, slot("Local", "fast"));
  assert.deepEqual(setAgent(chosen, "Local").settings.agent, slot("Local", "fast"));
  assert.deepEqual(setAgent(chosen, "Claude").settings.agent, slot("Claude"));
  assert.deepEqual(setAgentModel(chosen, null).settings.agent, slot("Local"));
  assert.match(setAgentModel(setAgent(chosen, null).settings, "x").error, /Choose the agent/);
});

test("each reviewer entry has its own model, even for the same agent", () => {
  const both = setReviewerModel(settings(), 1, "grok-4.6").settings;
  assert.deepEqual(both.reviewers, [slot("Grok", "grok-4.7"), slot("Grok", "grok-4.6")]);
  assert.deepEqual(setReviewerModel(both, 0, null).settings.reviewers[0], slot("Grok"));
  assert.deepEqual(settings().reviewers[1], slot("Grok"), "the settings given are not changed");
  // A move carries the model with its reviewer.
  assert.deepEqual(moveReviewer(both, 1, -1).settings.reviewers[0], slot("Grok", "grok-4.6"));
});

test("a slot reads as its agent, then its model's name when the agent reported it", () => {
  const ready = {
    status: "ready",
    current: "opus",
    options: [{ value: "opus", name: "Opus 5.5" }],
  };
  assert.equal(formatSlot(slot("Claude", "opus"), ready), "Claude · Opus 5.5");
  assert.equal(formatSlot(slot("Claude", "opus"), undefined), "Claude · opus");
  assert.equal(formatSlot(slot("Claude", "sonnet"), ready), "Claude · sonnet");
  assert.equal(formatSlot(slot("Claude"), ready), "Claude", "the agent's default names no model");
});

test("a model select never drops the saved model, and says when the agent stopped offering it", () => {
  const ready = {
    status: "ready",
    current: "opus",
    options: [
      { value: "opus", name: "Opus 5.5" },
      { value: "sonnet", name: "Sonnet 5.5" },
    ],
  };
  assert.deepEqual(modelSelectOptions(ready, null), [
    ["", "Agent default"],
    ["opus", "Opus 5.5"],
    ["sonnet", "Sonnet 5.5"],
  ]);
  assert.deepEqual(modelSelectOptions(ready, "sonnet"), modelSelectOptions(ready, null));
  // A stored id the agent no longer offers stays chosen, marked, so the run's failure is no
  // surprise and the engineer picks another (team note: such ids broke runs silently).
  assert.deepEqual(modelSelectOptions(ready, "gemini-2.5-pro").at(-1), [
    "gemini-2.5-pro",
    "gemini-2.5-pro (not offered)",
  ]);
  for (const report of [{ status: "loading" }, { status: "failed", error: "x" }, undefined]) {
    assert.deepEqual(modelSelectOptions(report, "opus"), [
      ["", "Agent default"],
      ["opus", "opus"],
    ]);
    assert.deepEqual(modelSelectOptions(report, null), [["", "Agent default"]]);
  }

  const none = { status: "ready", current: "m", options: [] };
  assert.deepEqual(modelSelectOptions(none, "pro").at(-1), ["pro", "pro (not offered)"]);
});

test("reviewers are removed by position and moved within the list's ends", () => {
  const three = addReviewer(settings(), "Claude").settings;
  assert.deepEqual(names(removeReviewer(three, 0).settings.reviewers), ["Grok", "Claude"]);
  assert.deepEqual(names(moveReviewer(three, 2, -1).settings.reviewers), [
    "Grok",
    "Claude",
    "Grok",
  ]);
  assert.deepEqual(names(moveReviewer(three, 0, 1).settings.reviewers), ["Grok", "Grok", "Claude"]);
  assert.equal(moveReviewer(three, 0, -1).settings, three, "the first cannot move up");
  assert.equal(moveReviewer(three, 2, 1).settings, three, "the last cannot move down");
});

test("team memory turns on only when hippius-mem is ready, and off in any state", () => {
  const ready = { kind: "ready", path: "/bin/hippius-mem" };
  const unconfigured = { kind: "unconfigured", path: "/bin/hippius-mem", problem: null };
  assert.equal(setAgentMemory(settings(), true, ready).settings.agentMemory, true);
  for (const state of [unconfigured, { kind: "missing" }, null]) {
    assert.match(setAgentMemory(settings(), true, state).error, /Set up hippius-mem/);
    const on = { ...settings(), agentMemory: true };
    assert.equal(setAgentMemory(on, false, state).settings.agentMemory, false);
  }
});

test("hippius-mem's mark says missing only while team memory is on", () => {
  const at = (state, on = false) => memoryState({ state }, on).kind;
  assert.equal(at(null), "unchecked");
  assert.equal(at({ kind: "ready", path: "/p" }), "installed");
  assert.equal(at({ kind: "unconfigured", path: "/p", problem: null }), "unchecked");
  assert.equal(at({ kind: "missing" }), "absent");
  assert.equal(at({ kind: "missing" }, true), "missing");
});

test("Set up is offered only when doctor found no configuration, whatever its exit code", () => {
  const unconfigured = (problem) => ({ kind: "unconfigured", path: "/p", problem });
  const noConfig =
    "Error: failed to load configuration; run `hippius-mem quickstart` to set up a trial vault";
  const probeFailed = "INFO profile: team\nError: live encryption-boundary probe failed";
  assert.equal(canSetUp(unconfigured(null)), true);
  assert.equal(canSetUp(unconfigured(noConfig)), true);
  // A configured vault whose check failed: quickstart would only refuse.
  assert.equal(canSetUp(unconfigured(probeFailed)), false);
  assert.equal(canSetUp(unconfigured("hippius-mem doctor did not answer within 10 s")), false);
  assert.equal(memoryState({ state: unconfigured(probeFailed) }, false).kind, "missing");
  for (const state of [null, { kind: "missing" }, { kind: "ready", path: "/p" }]) {
    assert.equal(canSetUp(state), false);
  }
});

test("an agent turned off or removed leaves the capability tiers", () => {
  const free = {
    ...settings(),
    enabledAgents: ["Claude", "Bot"],
    customAgents: [{ name: "Bot", command: "bot" }],
    agent: slot("Claude"),
    analyzer: null,
    reviewers: [],
    modelTiers: { fast: [slot("Bot")], standard: [slot("Claude")], frontier: [slot("Bot", "big")] },
  };
  const left = { fast: [], standard: [slot("Claude")], frontier: [] };

  const off = setEnabled(free, "Bot", false).settings;
  assert.deepEqual(off.enabledAgents, ["Claude"]);
  assert.deepEqual(off.modelTiers, left);

  const removed = removeCustomAgent(free, "Bot").settings;
  assert.deepEqual(removed.customAgents, []);
  assert.deepEqual(removed.modelTiers, left);
});

test("the lanes' switches and Autopilot's settings are set", () => {
  const gated = setHardHumanGate(settings(), false).settings;
  assert.equal(gated.lanes.hardHumanGate, false);
  const triaged = setAutoTriage(gated, false).settings;
  assert.equal(triaged.lanes.autoTriage, false);
  assert.equal(triaged.lanes.issueEvalIntervalHours, 24);
  const spaced = setIssueEvalIntervalHours(triaged, 6).settings;
  assert.equal(spaced.lanes.issueEvalIntervalHours, 6);

  assert.equal(autopilotOf({}).syncIntervalSecs, 600);

  const ap = updateAutopilot(settings(), {
    enabled: true,
    autoReviewPrs: true,
    syncIntervalSecs: 60,
  }).settings;
  assert.equal(ap.autopilot.enabled, true);
  assert.equal(ap.autopilot.autoReviewPrs, true);
  assert.equal(ap.autopilot.syncIntervalSecs, 60);
  assert.equal(ap.autopilot.quotaPauseThresholdPercent, 80);
});

test("a text field redrawn while typed in keeps the caret or selection where it was", async () => {
  const { restoreDialogFocus } = await import("./settings-controls.js");
  class FakeInput {
    type = "text";
    value = "postil:auto";
    disabled = false;
    selection = null;
    focus() {}
    setSelectionRange(start, end) {
      this.selection = [start, end];
    }
  }
  class FakeArea {
    value = "bundle";
    disabled = false;
    selection = null;
    focus() {}
    setSelectionRange(start, end) {
      this.selection = [start, end];
    }
  }
  const prevInput = globalThis.HTMLInputElement;
  const prevArea = globalThis.HTMLTextAreaElement;
  const prevCss = globalThis.CSS;
  globalThis.HTMLInputElement = FakeInput;
  globalThis.HTMLTextAreaElement = FakeArea;
  globalThis.CSS = { escape: (text) => text };
  try {
    const input = new FakeInput();
    const dialog = { querySelector: () => input, focus() {} };

    restoreDialogFocus(dialog, "autopilot-impl-label", { start: 6, end: 6 });
    assert.deepEqual(input.selection, [6, 6], "typing in the middle stays in the middle");
    restoreDialogFocus(dialog, "autopilot-impl-label", { start: 0, end: 6 });
    assert.deepEqual(input.selection, [0, 6], "a selection stays selected");
    restoreDialogFocus(dialog, "autopilot-impl-label");
    assert.deepEqual(input.selection, [11, 11], "unknown: the end of what was typed");
    restoreDialogFocus(dialog, "autopilot-impl-label", { start: 40, end: 50 });
    assert.deepEqual(input.selection, [11, 11], "never past the text redrawn");

    // A secret typed in, and an invite bundle pasted, keep theirs too; a checkbox has none.
    input.type = "password";
    restoreDialogFocus(dialog, "memory-secretAccessKey", { start: 2, end: 2 });
    assert.deepEqual(input.selection, [2, 2]);
    const area = new FakeArea();
    restoreDialogFocus({ querySelector: () => area, focus() {} }, "memory-join-bundle", {
      start: 3,
      end: 4,
    });
    assert.deepEqual(area.selection, [3, 4]);
    input.type = "checkbox";
    input.selection = null;
    restoreDialogFocus(dialog, "autopilot-enabled", { start: 1, end: 1 });
    assert.equal(input.selection, null);
  } finally {
    if (prevInput === undefined) delete globalThis.HTMLInputElement;
    else globalThis.HTMLInputElement = prevInput;
    if (prevArea === undefined) delete globalThis.HTMLTextAreaElement;
    else globalThis.HTMLTextAreaElement = prevArea;
    if (prevCss === undefined) delete globalThis.CSS;
    else globalThis.CSS = prevCss;
  }
});

test("a review's picker offers the settings' reviewers, ticked, then the other agents", () => {
  const candidates = reviewCandidates(
    [slot("Grok", "grok-4.7"), slot("Claude")],
    ["Claude", "Grok", "Antigravity"],
  );
  assert.deepEqual(
    candidates.map((each) => [each.label, each.picked]),
    [
      ["Grok · grok-4.7", true],
      ["Claude", true],
      ["Antigravity", false],
    ],
  );
  const all = new Set(candidates.map((each) => each.key));
  assert.deepEqual(
    pickedReviewers(candidates, all).map((each) => [each.slot.name, each.role]),
    [
      ["Grok", "proposes"],
      ["Claude", "proposes"],
      ["Antigravity", "judges and fixes"],
    ],
  );
  const one = new Set([candidates[1].key]);
  assert.deepEqual(
    pickedReviewers(candidates, one).map((each) => each.role),
    ["judges and fixes"],
  );
});

test("pendingImplLabelSave returns a full settings update on dialog close when changed", () => {
  const base = settings();
  const view = { settings: base, revision: 1 };
  // Changed draft produces a full `{ settings }` payload (never a partial `{ autopilot }`).
  const next = pendingImplLabelSave("  postil-auto  ", view, false);
  assert.ok(next?.settings);
  assert.equal(next.settings.theme, base.theme);
  assert.equal(next.settings.autopilot.autoImplementLabel, "postil-auto");

  // Clearing a stored label sets it back to `null`.
  const cleared = pendingImplLabelSave("", { settings: next.settings }, false);
  assert.equal(cleared.settings.autopilot.autoImplementLabel, null);

  // Unchanged, locked, null draft, or missing settings skip saving.
  assert.equal(pendingImplLabelSave("postil-auto", { settings: next.settings }, false), null);
  assert.equal(pendingImplLabelSave("new-label", view, true), null);
  assert.equal(pendingImplLabelSave(null, view, false), null);
  assert.equal(pendingImplLabelSave("new-label", null, false), null);
});

// ---- The dialog, on a few fake DOM nodes -----------------------------------------------------

// As much of an element as the settings dialog draws with: its children, its listeners, and
// the two lookups the dialog makes, by class and by `data-key`.
// The icons' shapes are not read here, so their parser finds none.
globalThis.DOMParser = class {
  parseFromString() {
    return { documentElement: { childNodes: [] } };
  }
};

class FakeNode {
  constructor() {
    this.className = "";
    this.dataset = {};
    this.style = {};
    this.children = [];
    this.listeners = [];
    this.selectedOptions = [];
    this.open = false;
    this.classList = { add() {}, remove() {}, toggle() {}, contains: () => false };
  }

  setAttribute() {}

  getAttribute() {
    return null;
  }

  cloneNode() {
    return new FakeNode();
  }

  append(...items) {
    this.children.push(...items.filter((item) => item instanceof FakeNode));
  }

  replaceChildren(...items) {
    this.children = [];
    this.append(...items);
  }

  after() {}

  matches() {
    return false;
  }

  contains() {
    return false;
  }

  addEventListener(type, listener) {
    this.listeners.push([type, listener]);
  }

  showModal() {
    this.open = true;
  }

  close() {
    this.open = false;
    for (const [type, listener] of this.listeners) if (type === "close") listener();
  }

  focus() {}

  click() {
    for (const [type, listener] of this.listeners) if (type === "click") listener();
  }

  querySelector(selector) {
    const key = selector.match(/^\[data-key="(.*)"\]$/)?.[1];
    const matches = (node) =>
      key ? node.dataset.key === key : node.className.split(" ").includes(selector.slice(1));
    for (const child of this.children) {
      const found = matches(child) ? child : child.querySelector(selector);
      if (found) return found;
    }

    return null;
  }

  // Nothing is laid out here, so no section is measured: the list follows none.
  querySelectorAll() {
    return [];
  }
}

// Runs `run(view, asked)` with the fake DOM and `fetch` answering every request with `view`,
// the reply of api/settings, which a save's settings replace as the process would; `asked`
// lists the requests.
async function withSettingsPage(run) {
  const saved = {
    document: globalThis.document,
    window: globalThis.window,
    fetch: globalThis.fetch,
  };
  const view = {
    settings: { ...settings(), customAgents: [], enabledAgents: [], agent: null, reviewers: [] },
    revision: "r1",
    agents: [],
    fontSizes: [10, 20],
    tabWidths: [2, 4, 8],
    memory: { state: null, pending: false, setup: null },
    problem: null,
    file: "/settings.json",
  };
  const asked = [];
  globalThis.document = {
    createElement: () => new FakeNode(),
    createElementNS: () => new FakeNode(),
  };
  globalThis.window = { addEventListener() {} };
  globalThis.HTMLTextAreaElement = globalThis.HTMLInputElement = class {};
  globalThis.fetch = async (route, init) => {
    asked.push(`${init?.method ?? "GET"} ${route}`);
    if (init?.method === "PUT") view.settings = JSON.parse(init.body).settings;
    return { ok: true, text: async () => JSON.stringify(view) };
  };
  try {
    await run(view, asked);
  } finally {
    globalThis.document = saved.document;
    globalThis.window = saved.window;
    globalThis.fetch = saved.fetch;
    delete globalThis.HTMLTextAreaElement;
    delete globalThis.HTMLInputElement;
  }
}

// Lets the requests under way be answered, and what follows their replies run.
async function settled() {
  for (let turn = 0; turn < 10; turn += 1) await new Promise((resolve) => setImmediate(resolve));
}

test("a saved change is applied to the page, though the dialog showed it before the reply", () =>
  withSettingsPage(async () => {
    const applied = [];
    const dialogEl = new FakeNode();
    const dialog = settingsDialog(dialogEl, { apply: (each) => applied.push(each.theme) });
    await dialog.open();
    assert.deepEqual(applied, ["system"]);
    dialogEl.querySelector('[data-key="theme-dark"]').click();
    await settled();
    assert.deepEqual(applied, ["system", "dark"]);

    // A reply that changes nothing applies nothing.
    await dialog.load();
    assert.deepEqual(applied, ["system", "dark"]);
  }));

test("a check of hippius-mem is followed to its end after the dialog closes", (t) =>
  withSettingsPage(async (view, asked) => {
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const states = [];
    const dialogEl = new FakeNode();
    const dialog = settingsDialog(dialogEl, {
      apply: () => {},
      onMemoryChanged: (memory) => states.push(memory.pending),
    });
    view.memory = { state: null, pending: true, setup: null };
    await dialog.open();
    dialogEl.close();
    assert.equal(asked.length, 1);

    view.memory = {
      state: { kind: "missing", path: null, problem: null },
      pending: false,
      setup: null,
    };
    t.mock.timers.tick(SCAN_POLL_MS);
    await settled();
    assert.equal(asked.length, 2, "asked again with the dialog closed");
    assert.deepEqual(states, [true, false]);

    // Its end is the last ask.
    t.mock.timers.tick(SCAN_POLL_MS);
    await settled();
    assert.equal(asked.length, 2);
  }));

test("Autopilot's rules are chosen while it is off, and turning it on keeps them", () =>
  withSettingsPage(async (view) => {
    view.settings.autopilot = {
      enabled: false,
      autoReviewPrs: true,
      autoPlanHighPriorityIssues: true,
      autoFixMyFailingCi: true,
      autoImplementLabel: "postil:auto",
    };
    const dialogEl = new FakeNode();
    const dialog = settingsDialog(dialogEl, { apply: () => {} });
    await dialog.open("autopilot");
    const control = (key) => dialogEl.querySelector(`[data-key="${key}"]`);
    for (const key of [
      "autopilot-review-prs",
      "autopilot-plan-issues",
      "autopilot-fix-ci",
      "autopilot-impl-label",
    ]) {
      assert.equal(control(key).disabled, false, key);
    }

    for (const key of ["autopilot-review-prs", "autopilot-plan-issues", "autopilot-fix-ci"]) {
      control(key).click();
      await settled();
    }

    assert.equal(view.settings.autopilot.enabled, false, "a rule turns nothing on");
    assert.equal(view.settings.autopilot.autoReviewPrs, false);

    // The Hub's Turn on saves the rules as they were left.
    assert.equal(await dialog.setAutopilotEnabled(true), true);
    assert.deepEqual(
      [
        view.settings.autopilot.enabled,
        view.settings.autopilot.autoReviewPrs,
        view.settings.autopilot.autoPlanHighPriorityIssues,
        view.settings.autopilot.autoFixMyFailingCi,
        view.settings.autopilot.autoImplementLabel,
      ],
      [true, false, false, false, "postil:auto"],
    );
  }));

test("check commands are kept by repository, and an empty one is removed", () => {
  const base = settings();
  assert.deepEqual(checkedRepositories({ settings: base, repositories: ["/w/api"] }), ["/w/api"]);

  const { settings: set } = setCheckCommands(base, { "/w/api": " npm test ", "/w/web": "" });
  assert.deepEqual(set.autopilot.checkCommands, { "/w/api": "npm test" });
  assert.equal(setCheckCommands(set, { "/w/api": "npm test" }), null);
  assert.equal(setCheckCommands(set, {}), null);

  // One the Hub no longer watches is still listed, to be removed.
  assert.deepEqual(checkedRepositories({ settings: set, repositories: ["/w/web"] }), [
    "/w/web",
    "/w/api",
  ]);
  assert.deepEqual(setCheckCommands(set, { "/w/api": "" }).settings.autopilot.checkCommands, {});
});

test("the daily limits offered hold the one that is set", () => {
  assert.deepEqual(dailyLimits(null), [5, 10, 20, 50]);
  assert.deepEqual(dailyLimits(10), [5, 10, 20, 50]);
  assert.deepEqual(dailyLimits(7), [5, 7, 10, 20, 50]);
});
