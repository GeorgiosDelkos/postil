// The cards of an item's stages: a plan, work in another repository, or nothing yet.

import { confirmPill, hero, pill, mainPill } from "./cockpit-parts.js";
import { el } from "./dom.js";
import { confirmOf } from "./confirm-keys.js";
import { laneLabel } from "./hub.js";
import { canRetryPipeline } from "./runs-overview.js";
import { isItemLaneDiscarded } from "./timeline-model.js";
import { planTag } from "./plan-helpers.js";
import { planGateOf, runToStopOf, standsElsewhere, endedStageError } from "./hub-stages.js";

// Every builder below returns `{ nodes, acts }`: what the stage shows, and the dock's actions
// for it with the main one last.

// The Plan stage of an issue whose pipeline runs in another repository.
// `waits`: its plan waits at the gate or is drafted there (`planGateOf`); else the pipeline is
// past its plan or has none, as an Easy lane's, and nothing there waits to be approved. A plan
// at its gate is read and approved here, over the Hub, with `onReviewGate` (issue #302);
// switching to the repository stays possible, never needed.
function planElsewhereCard(item, onSwitchRepo, waits = true, onReviewGate = null, onStop = null) {
  const id = item.pipeline.id;
  const atGate = waits && item.pipeline.status === "awaitingGate" && onReviewGate;
  if (atGate) {
    return buildStageFallbackCard({
      icon: "plan",
      title: `The plan waits in ${item.repoName}`,
      hint: `Pipeline ${id} runs there. Read and approve the plan here, or switch to it.`,
      primaryLabel: "Read the plan",
      onPrimary: onReviewGate,
      secondaryLabel: onSwitchRepo ? `Switch to ${item.repoName}` : null,
      onSecondary: onSwitchRepo,
    });
  }

  // At its gate, the plan waits; before it, the plan is still being drafted (or judged) there.
  const drafted = waits && item.pipeline.status !== "awaitingGate";
  const { title, state, why } = standsElsewhere(item.pipeline, item.repoName);
  const card = buildStageFallbackCard({
    title: drafted
      ? `The plan is being drafted in ${item.repoName}`
      : waits
        ? `The plan waits in ${item.repoName}`
        : title,
    hint: drafted
      ? `Pipeline ${id} drafts its plan there. Stop it here, or switch to it to follow it.`
      : waits
        ? `Pipeline ${id}'s plan waits at its gate there. Switch to it to read it.`
        : `Pipeline ${id} ${state ?? "runs there"}, no plan of it waiting. Switch to it ${why}.`,
    primaryLabel: onSwitchRepo ? `Switch to ${item.repoName}` : null,
    onPrimary: onSwitchRepo,
  });

  return withStop(card, item, onStop);
}

// Stop of run `runId` of `item`'s repository, asking once more, as Stop does in the open
// project's run (`onStop(runId)`, issue #340).
function stopPill(item, runId, onStop) {
  return confirmPill("Stop", () => onStop(runId), {
    ...confirmOf.runStop(item.repoPath, runId),
    key: `stop-elsewhere:${runId}`,
    icon: "close",
  });
}

// The Stop of `item`'s run (`runToStopOf`), as a dock's one act, when there is one and `onStop`
// stops it; else none.
export function stopElsewhereActs(item, onStop) {
  const runId = onStop ? runToStopOf(item) : null;
  return runId ? [stopPill(item, runId, onStop)] : [];
}

// `card` with the Stop of `item`'s run (`stopElsewhereActs`) first in its dock.
function withStop(card, item, onStop) {
  card.acts.unshift(...stopElsewhereActs(item, onStop));
  return card;
}

// The Implement stage of an issue whose pipeline is in another repository: what runs there,
// stopped in place (`onStop`, issue #340) or followed by switching there; or, once it runs no
// more, how it stands.
export function buildRunsElsewhereCard(
  item,
  { onSwitchRepo = null, onStop = null, onTriage = null },
) {
  const pipe = item.pipeline;
  const { title, state, why } = standsElsewhere(pipe, item.repoName);
  const card = buildStageFallbackCard({
    icon: "bolt",
    title,
    hint: state
      ? `Pipeline ${pipe.id}, ${laneLabel(pipe.lane)} Lane, ${state}. Switch to that repository ${why}.`
      : `Pipeline ${pipe.id}, ${laneLabel(pipe.lane)} Lane. Stop it here, or switch to that repository to follow it.`,
    primaryLabel: onSwitchRepo ? `Switch to ${item.repoName}` : null,
    onPrimary: onSwitchRepo,
    secondaryLabel: onTriage ? "Triage" : null,
    onSecondary: onTriage,
  });

  return withStop(card, item, onStop);
}

// What a stage of an issue's lane is called on its spine.
const STAGE_NAMES = { plan: "Plan", implement: "Build" };

// A stage of `item`, an issue of another repository, after stage `at` where its pipeline
// stopped or failed (`endedBeforeElsewhere`): nothing reached it, and the way back leads to
// that stage (`onJump(at)`), whose Retry runs the pipeline again there (issue #359). One whose
// thread has ended since cannot be retried: the way is then to Triage, for a new lane.
export function buildEndedBeforeCard(item, stage, at, { onJump = null } = {}) {
  const pipe = item.pipeline;
  const ended = pipe.status === "failed" ? "failed" : "stopped";
  const name = STAGE_NAMES[at];
  const retries = canRetryPipeline(pipe, pipe.threadState ?? null);
  const then = retries
    ? `Retry it from ${name}.`
    : "Its thread has ended: pick a lane in Triage to start the issue again.";
  const to = retries ? at : "triage";

  return buildStageFallbackCard({
    icon: stage?.id === "open_pr" ? "pr" : "bolt",
    title: stage?.id === "open_pr" ? "No pull request yet" : "Nothing built yet",
    hint: `Pipeline ${pipe.id} ${ended} in ${item.repoName} at ${name}, before this stage. ${then}`,
    primaryLabel: onJump ? (retries ? name : "Pick a lane") : null,
    onPrimary: onJump ? () => onJump(to) : null,
  });
}

// The stage of `item`, of another repository, where its pipeline stopped or failed there
// (issue #337; a pull request's fix, #360): nothing runs, and Retry, which runs it again in
// that repository's runner with the open project left as it is (#301), leads; switching there
// stays the second way. One whose thread has ended since cannot be retried: a new lane in
// Triage works on the item again.
export function buildEndedElsewhereCard(
  item,
  { onRetry = null, onSwitchRepo = null, onTriage = null },
) {
  const pipe = item.pipeline;
  const failed = pipe.status === "failed";
  const ended = failed ? "failed" : "stopped";
  const retries = Boolean(onRetry) && canRetryPipeline(pipe, pipe.threadState ?? null);
  const head = hero({
    tone: failed ? "fail" : "you",
    icon: failed ? "close" : "alertCircle",
    title: `${failed ? "Failed" : "Stopped"} in ${item.repoName}`,
    sub: [`${laneLabel(pipe.lane)} Lane`, pipe.id],
  });
  head.title = retries
    ? `Pipeline ${pipe.id} ${ended} there and runs no more. Retry runs it again there, this project left open; or switch to ${item.repoName}.`
    : `Pipeline ${pipe.id} ${ended} there, and its thread has ended. Pick a lane in Triage to start the ${item.kind === "pr" ? "pull request" : "issue"} again.`;

  const nodes = [head];

  // Why it ended, as the stage says it in its own project: Next lands here first (issue #380).
  const error = endedStageError(pipe);
  if (error) {
    const why = el("div", "hub-banner tone-error ended-why", error.split("\n")[0]);
    why.title = error;
    nodes.push(why);
  }

  const acts = [];
  if (onSwitchRepo)
    acts.push(pill(`Switch to ${item.repoName}`, onSwitchRepo, { icon: "arrowRight" }));
  if (retries) {
    acts.push(mainPill("Retry", "refresh", onRetry, "cyan"));
  } else if (onTriage) {
    acts.push(mainPill("Pick a lane", "arrowRight", onTriage, "cyan"));
  }

  return { nodes, acts };
}

// The stage of `item`, whose pipeline runs in another repository, where a run of it waits for
// the engineer's answer (`pipeline.waiting`, src/hub/pipelines.rs; issue #270). `onAnswer`
// opens the request over the Hub, answered there in the runner that holds the run (issue
// #302); switching to the repository stays, as the second way.
export function buildWaitsElsewhereCard(item, onSwitchRepo, onAnswer = null, onStop = null) {
  const waiting = item.pipeline?.waiting;
  const asks = waiting?.kind === "question" ? "Question" : "Permission needed";

  // The run that asks, then its pipeline, named by its first run: once when that is it (#297).
  const names = new Set([waiting?.runId, item.pipeline?.id]);
  const head = hero({
    tone: "you",
    icon: "alertCircle",
    agent: waiting?.agent || null,
    title: `Waits for your answer in ${item.repoName}`,
    sub: [`${asks}: ${waiting?.title || "see the run"}`, ...names],
  });
  const where = onAnswer
    ? `Answer it here, or switch to ${item.repoName}.`
    : `Switch to ${item.repoName} to answer it there.`;

  // The pipeline is named by its first run: when that run is the one that asks, it is said
  // once (#297, #311).
  const runId = waiting?.runId ?? "";
  const pipelineId = item.pipeline?.id ?? "";
  const who = runId === pipelineId ? `Run ${runId}` : `Run ${runId} of pipeline ${pipelineId}`;
  head.title = `${who} waits for you. ${where}`;
  const acts = [];
  if (onSwitchRepo) {
    acts.push(
      onAnswer
        ? pill(`Switch to ${item.repoName}`, onSwitchRepo, { icon: "arrowRight" })
        : mainPill(`Switch to ${item.repoName}`, "arrowRight", onSwitchRepo, "cyan"),
    );
  }

  if (onAnswer) acts.push(mainPill("Answer", "alertCircle", onAnswer, "cyan"));

  return withStop({ nodes: [head], acts }, item, onStop);
}

// An attached plan to open, a Plan Gate in another repository, or the offer to make a plan.
// `gateElsewhere`: that gate is what the stage shows, though a plan is attached too.
export function buildPlanBridgeStage(
  item,
  stage,
  {
    hasOpenPr = false,
    gateElsewhere = false,
    onOpenPlanSession,
    onPlanIssue,
    onSwitchRepo,
    onReviewGate = null,
    onStop = null,
  },
) {
  const plan = item.plan;
  if (gateElsewhere) return planElsewhereCard(item, onSwitchRepo, true, onReviewGate, onStop);

  if (plan) {
    const count = (n, word) => (n > 0 ? `${n} ${word}${n === 1 ? "" : "s"}` : null);
    const said = stage?.id === "judge" ? plan.judge?.summary : plan.document?.goal;
    const head = hero({
      tone: plan.lastError ? "fail" : "you",
      icon: "plan",
      title: plan.title || item.title,
      sub: [
        planTag(plan.id),
        stage?.headline || plan.status || "Draft",
        count(plan.document?.steps?.length ?? 0, "step"),
        count(plan.subIssues?.length ?? 0, "sub-issue"),
        plan.judge?.verdict ? `Judge: ${plan.judge.verdict}` : null,
      ],
    });
    if (said) head.title = said;
    const nodes = [head];
    if (plan.lastError) nodes.push(el("div", "hub-banner tone-error", plan.lastError));
    const acts = onOpenPlanSession
      ? [mainPill("Open the plan", "plan", () => onOpenPlanSession(plan.id))]
      : [];

    return { nodes, acts };
  }

  // One discarded there left nothing: its issue reads as never started (#336).
  if (item.pipeline && !item.isActiveRepo && !isItemLaneDiscarded(item)) {
    return planElsewhereCard(item, onSwitchRepo, Boolean(planGateOf(item)), onReviewGate, onStop);
  }

  const canPlan = !hasOpenPr && item.hubItem && onPlanIssue;

  return buildStageFallbackCard({
    icon: "plan",
    title: "No plan",
    hint: hasOpenPr
      ? "A pull request is open for this issue, so a plan comes too late."
      : "A planner and a judge can write one before the work starts.",
    primaryLabel: canPlan ? "Make a plan" : null,
    onPrimary: () => onPlanIssue(item.hubItem),
  });
}

// A stage with nothing of its own yet: what it is in a few words, the rest as hover text, and
// where to go from here.
export function buildStageFallbackCard({
  icon = "compass",
  title,
  hint,
  primaryLabel = null,
  onPrimary = null,
  secondaryLabel = null,
  onSecondary = null,
}) {
  const head = hero({ tone: "rest", icon, title });
  if (hint) head.title = hint;
  const acts = [];
  if (secondaryLabel && onSecondary) acts.push(pill(secondaryLabel, onSecondary));
  if (primaryLabel && onPrimary) acts.push(mainPill(primaryLabel, "arrowRight", onPrimary));

  return { nodes: [head], acts };
}
