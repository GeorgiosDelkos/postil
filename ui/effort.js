// How hard an agent thinks, as the page says it: the word each job has in the settings, the
// level that word comes to on a model, and the level a run had. The levels are the agent's own,
// read by the Rust process (src/effort.rs), which also decides what a word comes to; nothing
// here names a model's levels.

import { tiersOf } from "./settings.js";

// The jobs of the settings' `effort`, `[key, label, what it covers]`.
export const EFFORT_JOBS = [
  ["plan", "Plan", "Hard lanes and Planning Mode"],
  ["judge", "Judge", "Checks the plan, and the reviews at the end"],
  ["build", "Build", "Writes the code, and fixes"],
  ["review", "Review", "Looks for problems in the changes"],
  ["map", "Read the repository", "Draws the map"],
  ["triage", "Sort issues", "Rates the open issues in the background"],
];

export const EFFORT_WORDS = [
  ["light", "Light"],
  ["normal", "Normal"],
  ["deep", "Deep"],
];

// The job of each kind of lane stage (src/lane.rs, StageKind::effort_job).
const STAGE_JOBS = {
  plan: "plan",
  planJudge: "judge",
  implement: "build",
  reviewPropose: "review",
  reviewJudge: "judge",
};

// The word `settings` give `job`; "normal" while they are not read.
export function effortWord(settings, job) {
  return settings?.effort?.[job] ?? "normal";
}

// The word `settings` give the job of a lane's stage.
export function stageWord(settings, stage) {
  return effortWord(settings, STAGE_JOBS[stage.kind]);
}

export function setEffortWord(settings, job, word) {
  return { settings: { ...settings, effort: { ...settings.effort, [job]: word } } };
}

// What `report`, an agent's reply of api/agents/models, says of the effort of `model` (null for
// the agent's default): `{ levels, light, normal, deep }`, its levels empty when the model has
// no effort setting. Null when that could not be read, undefined while it is not known.
export function effortView(report, model) {
  return report?.status === "ready" ? report.effort?.[model ?? ""] : undefined;
}

// The choices of an effort select, as `[value, label]` pairs: what the job's `word` comes to
// first (value ""), then the model's levels. The `saved` level is always among them, as a
// saved model is among the models. Null when the model has no effort setting to choose from.
export function effortOptions(view, word, saved) {
  const levels = view?.levels ?? [];
  if (view && levels.length === 0 && !saved) return null;

  const auto = view?.[word];
  const options = [["", auto ? `Auto, ${auto}` : "Auto"]];
  for (const level of levels) {
    options.push([level, level === view.normal ? `${level} (model default)` : level]);
  }

  if (saved && !levels.includes(saved)) {
    options.push([saved, view ? `${saved} (not offered)` : saved]);
  }

  return options;
}

// The level picked on one model, once another is chosen: kept when the new model offers it,
// dropped when it does not. `unsure` while the new model's levels are not known yet.
export function carriedEffort(level, view) {
  if (!level) return { effort: null, unsure: false };
  if (!view) return { effort: level, unsure: true };

  return { effort: view.levels.includes(level) ? level : null, unsure: false };
}

// `stages` with each level that was carried to another model before its levels were known kept
// or dropped, now that `reports` (by agent name) say them; the same list when nothing changes.
export function settleEfforts(stages, reports) {
  let changed = false;
  const next = stages.map((stage) => {
    if (!stage.effortUnsure) return stage;

    const { effort, unsure } = carriedEffort(
      stage.effort,
      effortView(reports[stage.agent], stage.model),
    );
    if (unsure) return stage;

    changed = true;

    return { ...stage, effort, effortUnsure: false };
  });

  return changed ? next : stages;
}

// Who does a job, in words: "Claude · opus · xhigh". `ran` is the effort the run had, as the
// agent reported it (`{ level, notice }`): without a level nothing is said of it.
export function whoRuns(agent, model, ran) {
  return [agent, model, ran?.level].filter(Boolean).join(" · ");
}

// The models `settings` use, each `{ name, model }` once: the tiers' first, then the agent
// notes go to, the analyzer, the planner, its judge and the reviewers.
export function modelsInUse(settings) {
  const tiers = tiersOf(settings);
  const slots = [
    ...(tiers.frontier ?? []),
    ...(tiers.standard ?? []),
    ...(tiers.fast ?? []),
    settings.agent,
    settings.analyzer,
    settings.planner,
    settings.planJudge,
    ...(settings.reviewers ?? []),
  ].filter(Boolean);
  const seen = new Map();
  for (const { name, model } of slots) {
    const key = JSON.stringify([name, model ?? null]);
    if (!seen.has(key)) seen.set(key, { name, model: model ?? null });
  }

  return [...seen.values()];
}

// `slots` as api/agents/models asks for the effort of their models: the model ids by agent, an
// empty one for the agent's default.
export function effortAsk(slots) {
  const ask = {};
  for (const { name, model } of slots) {
    const models = (ask[name] ??= []);
    if (!models.includes(model ?? "")) models.push(model ?? "");
  }

  return ask;
}
