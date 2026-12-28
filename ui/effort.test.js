import assert from "node:assert/strict";
import test from "node:test";

import {
  carriedEffort,
  effortAsk,
  effortOptions,
  effortView,
  modelsInUse,
  setEffortWord,
  settleEfforts,
  stageWord,
  whoRuns,
} from "./effort.js";
import { applyStageOverride } from "./hub.js";
import { buildItemTimeline } from "./timeline-model.js";

const VIEW = {
  levels: ["low", "medium", "high", "max"],
  light: "low",
  normal: "medium",
  deep: "high",
};
const NONE = { levels: [], light: null, normal: null, deep: null };
const REPORTS = {
  Claude: { status: "ready", options: [], effort: { "": VIEW, opus: VIEW, haiku: NONE } },
  Grok: { status: "loading" },
};

test("an effort select offers what the job's word comes to, then the model's levels", () => {
  assert.deepEqual(effortOptions(VIEW, "deep", null), [
    ["", "Auto, high"],
    ["low", "low"],
    ["medium", "medium (model default)"],
    ["high", "high"],
    ["max", "max"],
  ]);
  assert.equal(effortOptions(NONE, "deep", null), null, "no effort setting");
  assert.deepEqual(effortOptions({ ...VIEW, deep: null }, "deep", null)[0], ["", "Auto"]);
});

test("a level picked stays among the choices while the levels are not known or lack it", () => {
  assert.deepEqual(effortOptions(undefined, "deep", "xhigh"), [
    ["", "Auto"],
    ["xhigh", "xhigh"],
  ]);
  assert.deepEqual(effortOptions(VIEW, "deep", "xhigh").at(-1), ["xhigh", "xhigh (not offered)"]);
  assert.deepEqual(effortOptions(NONE, "deep", "xhigh"), [
    ["", "Auto"],
    ["xhigh", "xhigh (not offered)"],
  ]);
});

test("a model's effort is read from its agent's report, an empty id for the default", () => {
  assert.equal(effortView(REPORTS.Claude, null), VIEW);
  assert.equal(effortView(REPORTS.Claude, "haiku"), NONE);
  assert.equal(effortView(REPORTS.Claude, "gone"), undefined);
  assert.equal(effortView(REPORTS.Grok, null), undefined);
  assert.equal(effortView(undefined, null), undefined);
});

test("another model keeps the level picked only when it offers it", () => {
  assert.deepEqual(carriedEffort("max", VIEW), { effort: "max", unsure: false });
  assert.deepEqual(carriedEffort("max", NONE), { effort: null, unsure: false });
  assert.deepEqual(carriedEffort("max", undefined), { effort: "max", unsure: true });
  assert.deepEqual(carriedEffort(null, undefined), { effort: null, unsure: false });
});

test("a stage's effort follows its model, and goes back to Auto with another agent", () => {
  const stages = [
    { kind: "plan", agent: "Claude", model: null },
    { kind: "implement", agent: "Claude", model: "opus" },
  ];
  const picked = applyStageOverride(stages, 0, { effort: "max" }, REPORTS);
  assert.equal(picked[0].effort, "max");
  assert.equal(picked[0].agent, "Claude");

  const effortAfter = (patch) => applyStageOverride(picked, 0, patch, REPORTS)[0].effort;
  assert.equal(effortAfter({ model: "opus" }), "max");
  assert.equal(effortAfter({ model: "haiku" }), null);
  assert.equal(effortAfter({ agent: "Grok", model: null }), null);
  assert.equal(effortAfter({ effort: null }), null);

  // A model whose levels are not known yet: settled once they are.
  const unsure = applyStageOverride(picked, 0, { model: "sonnet" }, REPORTS);
  assert.equal(unsure[0].effort, "max");
  assert.equal(settleEfforts(unsure, REPORTS), unsure, "nothing known, nothing changed");
  const knowing = (view) => ({
    Claude: { ...REPORTS.Claude, effort: { ...REPORTS.Claude.effort, sonnet: view } },
  });
  assert.equal(settleEfforts(unsure, knowing(VIEW))[0].effort, "max");
  assert.equal(settleEfforts(unsure, knowing(NONE))[0].effort, null);
});

test("each stage takes the word of its job, and a change touches that job alone", () => {
  const settings = { effort: { plan: "deep", judge: "light", build: "normal", review: "normal" } };
  assert.equal(stageWord(settings, { kind: "planJudge" }), "light");
  assert.equal(stageWord(settings, { kind: "reviewJudge" }), "light");
  assert.equal(stageWord(settings, { kind: "plan" }), "deep");
  assert.equal(stageWord(null, { kind: "plan" }), "normal");
  assert.deepEqual(setEffortWord(settings, "build", "deep").settings.effort, {
    ...settings.effort,
    build: "deep",
  });
});

test("who runs is said with the level the run had, and without one when none was reported", () => {
  assert.equal(whoRuns("Claude", "opus", { level: "xhigh" }), "Claude · opus · xhigh");
  assert.equal(whoRuns("Grok", null, { level: "high" }), "Grok · high");
  assert.equal(whoRuns("Codex", null, undefined), "Codex");
});

test("a plan's card names who drafted it, at the effort of that turn, not who is picked since", () => {
  const plan = { id: "P1", agent: "Claude", model: "haiku", effort: "max", turns: [] };
  const item = { id: "plan:P1", kind: "plan", plan, repoPath: "/r" };
  const said = () => buildItemTimeline(item).stages[0].subline;
  assert.equal(said(), "Claude · haiku");

  const ran = { level: "xhigh" };
  plan.turns.push({ role: "planner", agent: "Claude", model: "opus", effort: ran });
  assert.equal(said(), "Claude · opus · xhigh");
});

test("the models in use are each named once, and asked for by agent", () => {
  const claude = { name: "Claude", model: "opus" };
  const planJudge = { name: "Grok", model: "judge" };
  const settings = {
    agent: { name: "Claude", model: null },
    analyzer: null,
    planJudge,
    reviewers: [claude],
    modelTiers: { frontier: [claude, { name: "Grok", model: null }], standard: [claude], fast: [] },
  };
  const used = modelsInUse(settings);
  const defaults = [
    { name: "Grok", model: null },
    { name: "Claude", model: null },
  ];
  assert.deepEqual(used, [claude, ...defaults, planJudge]);
  assert.deepEqual(effortAsk(used), { Claude: ["opus", ""], Grok: ["", "judge"] });
});
