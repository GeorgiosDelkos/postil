// The cards of an item's stages: a plan, work in another repository, or nothing yet.

import { confirmPill, hero, pill, mainPill } from "./cockpit-parts.js";
import { el } from "./dom.js";
import { confirmOf } from "./confirm-keys.js";
import { laneLabel } from "./hub.js";
import { canRetryPipeline } from "./runs-overview.js";
import { isItemLaneDiscarded } from "./pipeline-rules.js";
import { planGateOf, runToStopOf, standsElsewhere, endedStageError } from "./hub-stages.js";

// Every builder here, and those of the Review and the Merge stage, returns `{ nodes, acts }`:
// what the stage shows, and the dock's actions for it with the main one last.

// Goes to the repository of `item`, which is not the open one: beside the main action.
export function switchPill(item, run) {
  return pill(`Switch to ${item.repoName}`, run, { icon: "arrowRight" });
}

// The Plan stage of an issue whose pipeline runs in another repository.
// `waits`: its plan waits at the gate or is drafted there (`planGateOf`); else the pipeline is
// past its plan or has none, as an Easy lane's, and nothing there waits to be approved. A plan
// at its gate is read and approved here, over the Hub, with `onReviewGate` (issue #302);
// switching to the repository stays possible, never needed.
function planElsewhereCard(item, waits, { onSwitchRepo, onReviewGate, onStop }) {
  const { pipeline: pipe, repoName } = item;
  const { id } = pipe;
  const atGate = waits && pipe.status === "awaitingGate";
  const toSwitch = `Switch to ${repoName}`;
  if (atGate && onReviewGate) {
    return buildStageFallbackCard({
      icon: "plan",
      title: `The plan waits in ${repoName}`,
      hint: `Pipeline ${id} runs there. Read and approve the plan here, or switch to it.`,
      primaryLabel: "Read the plan",
      primaryTone: "plan",
      onPrimary: onReviewGate,
      secondaryLabel: toSwitch,
      onSecondary: onSwitchRepo,
    });
  }

  const { title, state, why } = standsElsewhere(pipe, repoName);
  const says = {
    title,
    hint: `Pipeline ${id} ${state ?? "runs there"}, no plan of it waiting. Switch to it ${why}.`,
  };
  if (atGate) {
    says.title = `The plan waits in ${repoName}`;
    says.hint = `Pipeline ${id}'s plan waits at its gate there. Switch to it to read it.`;
  } else if (waits) {
    // Before its gate, the plan is still being drafted (or judged) there.
    says.title = `The plan is being drafted in ${repoName}`;
    says.hint = `Pipeline ${id} drafts its plan there. Stop it here, or switch to it to follow it.`;
  }

  const card = buildStageFallbackCard({
    ...says,
    primaryLabel: toSwitch,
    onPrimary: onSwitchRepo,
  });

  return withStop(card, item, onStop);
}

// The Stop of `item`'s run (`runToStopOf`), as a dock's one act, when there is one and `onStop`
// stops it; else none. It asks once more, as Stop does in the open project's run
// (`onStop(runId)`, issue #340).
export function stopElsewhereActs(item, onStop) {
  const runId = onStop ? runToStopOf(item) : null;
  if (!runId) return [];

  const stop = confirmPill("Stop", () => onStop(runId), {
    ...confirmOf.runStop(item.repoPath, runId),
    key: `stop-elsewhere:${runId}`,
    icon: "close",
  });

  return [stop];
}

// `card` with the Stop of `item`'s run (`stopElsewhereActs`) first in its dock.
function withStop(card, item, onStop) {
  card.acts.unshift(...stopElsewhereActs(item, onStop));
  return card;
}

// The Implement stage of an issue whose pipeline is in another repository: what runs there,
// stopped in place (`onStop`, issue #340) or followed by switching there; or, once it runs no
// more, how it stands.
export function buildRunsElsewhereCard(item, { onSwitchRepo, onStop, onTriage }) {
  const pipe = item.pipeline;
  const { title, state, why } = standsElsewhere(pipe, item.repoName);
  const lane = `Pipeline ${pipe.id}, ${laneLabel(pipe.lane)} Lane`;
  const card = buildStageFallbackCard({
    icon: "bolt",
    title,
    hint: state
      ? `${lane}, ${state}. Switch to that repository ${why}.`
      : `${lane}. Stop it here, or switch to that repository to follow it.`,
    primaryLabel: `Switch to ${item.repoName}`,
    onPrimary: onSwitchRepo,
    secondaryLabel: "Triage",
    onSecondary: onTriage,
  });
  card.nodes.push(...decisionBanner(pipe));

  return withStop(card, item, onStop);
}

// What pipeline `pipe` waits for the engineer to decide, in the agent's words: its questions,
// else why it stopped. Nothing when it waits for no decision.
export function decisionBanner(pipe) {
  if (pipe?.status !== "needsDecision") return [];

  const questions = (pipe.decision?.questions ?? []).filter(Boolean);
  const asked = questions.length > 0 ? questions.join(" ") : pipe.decision?.reason;

  return asked ? [el("div", "hub-banner decision-asked", asked)] : [];
}

// What a stage of an issue's lane is called on its spine.
const STAGE_NAMES = { plan: "Plan", implement: "Build" };

// A stage of `item`, an issue of another repository, after stage `at` where its pipeline
// stopped or failed (`endedBeforeElsewhere`): nothing reached it, and the way back leads to
// that stage (`onJump(at)`), whose Retry runs the pipeline again there (issue #359). One whose
// thread has ended since cannot be retried: the way is then to Triage, for a new lane.
export function buildEndedBeforeCard(item, stage, at, { onJump }) {
  const pipe = item.pipeline;
  const name = STAGE_NAMES[at];
  const retries = canRetryPipeline(pipe, pipe.threadState ?? null);
  const then = retries
    ? `Retry it from ${name}.`
    : "Its thread has ended: pick a lane in Triage to start the issue again.";
  const says =
    stage?.id === "open_pr"
      ? { icon: "pr", title: "No pull request yet" }
      : { icon: "bolt", title: "Nothing built yet" };

  return buildStageFallbackCard({
    ...says,
    hint: `Pipeline ${pipe.id} ${pipe.status} in ${item.repoName} at ${name}, before this stage. ${then}`,
    primaryLabel: retries ? name : "Pick a lane",
    primaryTone: "run",
    onPrimary: () => onJump(retries ? at : "triage"),
  });
}

// The stage of `item`, of another repository, where its pipeline stopped or failed there
// (issue #337; a pull request's fix, #360): nothing runs, and Retry, which runs it again in
// that repository's runner with the open project left as it is (#301), leads; switching there
// stays the second way. One whose thread has ended since cannot be retried: a new lane in
// Triage works on the item again.
export function buildEndedElsewhereCard(item, { onRetry, onSwitchRepo, onTriage }) {
  const { pipeline: pipe, repoName } = item;
  const failed = pipe.status === "failed";
  const retries = canRetryPipeline(pipe, pipe.threadState ?? null);
  const head = hero({
    tone: failed ? "fail" : "you",
    icon: failed ? "close" : "alertCircle",
    title: standsElsewhere(pipe, repoName).title,
    sub: [`${laneLabel(pipe.lane)} Lane`, pipe.id],
  });
  head.title = retries
    ? `Pipeline ${pipe.id} ${pipe.status} there and runs no more. Retry runs it again there, this project left open; or switch to ${repoName}.`
    : `Pipeline ${pipe.id} ${pipe.status} there, and its thread has ended. Pick a lane in Triage to start the ${item.kind === "pr" ? "pull request" : "issue"} again.`;

  const nodes = [head];

  // Why it ended, as the stage says it in its own project: Next lands here first (issue #380).
  const error = endedStageError(pipe);
  if (error) {
    const why = el("div", "hub-banner tone-error ended-why", error.split("\n")[0]);
    why.title = error;
    nodes.push(why);
  }

  const lead = retries
    ? mainPill("Retry", "refresh", onRetry, "run")
    : mainPill("Pick a lane", "arrowRight", onTriage, "run");

  return { nodes, acts: [switchPill(item, onSwitchRepo), lead] };
}

// The stage of `item`, whose pipeline runs in another repository, where a run of it waits for
// the engineer's answer (`pipeline.waiting`, src/hub/pipelines.rs; issue #270). `onAnswer`
// opens the request over the Hub, answered there in the runner that holds the run (issue
// #302); switching to the repository stays, as the second way.
export function buildWaitsElsewhereCard(item, onSwitchRepo, onAnswer = null, onStop = null) {
  const { repoName } = item;
  const { id, waiting } = item.pipeline;
  const asks = waiting.kind === "question" ? "Question" : "Permission needed";

  // The pipeline is named by its first run: when that run is the one that asks, it is said
  // once (#297, #311).
  const { runId } = waiting;
  const own = runId === id;
  const head = hero({
    tone: "you",
    icon: "alertCircle",
    agent: waiting.agent || null,
    title: `Waits for your answer in ${repoName}`,
    sub: [`${asks}: ${waiting.title || "see the run"}`, runId, own ? null : id],
  });
  const who = own ? `Run ${runId}` : `Run ${runId} of pipeline ${id}`;
  const where = onAnswer
    ? `Answer it here, or switch to ${repoName}.`
    : `Switch to ${repoName} to answer it there.`;
  head.title = `${who} waits for you. ${where}`;

  const acts = onAnswer
    ? [switchPill(item, onSwitchRepo), mainPill("Answer", "alertCircle", onAnswer, "you")]
    : [mainPill(`Switch to ${repoName}`, "arrowRight", onSwitchRepo)];

  return withStop({ nodes: [head], acts }, item, onStop);
}

// The Plan stage of an issue without its plan view: a plan or a lane in another repository, or
// the offer to make a plan. A plan attached to the issue shows as itself (`planStageTarget`,
// hub-stages.js), unless what is asked for is that repository's Plan Gate.
export function buildPlanBridgeStage(
  item,
  { hasOpenPr = false, onPlanIssue, onSwitchRepo, onReviewGate = null, onStop = null },
) {
  const waits = Boolean(planGateOf(item));
  // One discarded there left nothing: its issue reads as never started (#336).
  if (item.pipeline && !item.isActiveRepo && !isItemLaneDiscarded(item)) {
    return planElsewhereCard(item, waits, { onSwitchRepo, onReviewGate, onStop });
  }

  const closed = Boolean(item.hubItem?.closedOnGitHub);
  let hint = "A planner and a judge can write one before the work starts.";
  if (hasOpenPr) hint = "A pull request is open for this issue, so a plan comes too late.";
  else if (closed) hint = "The issue is closed on GitHub: reopen it there to plan it.";

  return buildStageFallbackCard({
    icon: "plan",
    title: "No plan",
    hint,
    primaryLabel: hasOpenPr || closed ? null : "Make a plan",
    primaryTone: "plan",
    onPrimary: () => onPlanIssue(item.hubItem),
  });
}

// A stage with nothing of its own yet: what it is in a few words, the rest as hover text, and
// where to go from here.
export function buildStageFallbackCard({
  icon = "compass",
  tone = "rest",
  title,
  sub = null,
  hint,
  primaryLabel = null,
  primaryTone = null,
  onPrimary = null,
  secondaryLabel = null,
  onSecondary = null,
}) {
  const head = hero({ tone, icon, title, sub });
  if (hint) head.title = hint;
  const acts = [];
  if (secondaryLabel && onSecondary) acts.push(pill(secondaryLabel, onSecondary));
  if (primaryLabel && onPrimary) {
    acts.push(mainPill(primaryLabel, "arrowRight", onPrimary, primaryTone));
  }

  return { nodes: [head], acts };
}
