// What a work key names on the Hub: `pipeline:<id>…`, `thread:<run id>[:review]`, `note:<id>` or
// `open-notes`, as the Work view's tree gives its nodes.

import { unifiedItemId } from "./hub-model.js";
import { issueStageOfPipeline } from "./pipeline-rules.js";

// The key of the work that holds what `key` names, and the run to show in it: a run's own key,
// `thread:<run id>`, leads to the pipeline it is a stage of, or to the thread it follows up.
export function resolveWorkKey(key, { pipelines, runs }) {
  const id = key.startsWith("thread:") ? key.split(":")[1] : "";
  if (!id) return { key, runId: null };

  const own = pipelineHolding(pipelines, id);
  if (own) return { key: `pipeline:${own.id}`, runId: own.id === id ? null : id };

  const rootId = rootRunOf(runs, id);
  if (rootId === id) return { key, runId: null };

  const pipe = pipelineHolding(pipelines, rootId);

  return { key: pipe ? `pipeline:${pipe.id}` : `thread:${rootId}`, runId: id };
}

// The pipeline that is `id`, or has it as the run of a stage.
function pipelineHolding(pipelines, id) {
  return pipelines.find(
    (pipe) =>
      pipe?.id && (pipe.id === id || (pipe.stages ?? []).some((stage) => stage.runId === id)),
  );
}

// The first run of the thread run `id` follows up, as far as `runs` holds it.
function rootRunOf(runs, id) {
  const byId = new Map(runs.filter((run) => run?.id).map((run) => [run.id, run]));
  const seen = new Set();
  let rootId = id;
  for (let next = id; next && !seen.has(next); next = parentRunOf(byId.get(next))) {
    seen.add(next);
    rootId = next;
  }

  return rootId;
}

function parentRunOf(run) {
  return (
    run?.followUpOf ??
    run?.parent ??
    run?.entries?.find((entry) => entry.kind === "prompt")?.followUpOf ??
    null
  );
}

// Where on the Hub the work `key` names is, a key `resolveWorkKey` gave: `{ item, stageId }`, or
// null while no item of `model` holds it.
export function placeOfWorkKey(key, model, { prViewTab = null } = {}) {
  const [kind, id, part] = key.split(":");
  const items = [...model.byId.values()];
  if (kind === "open-notes" || kind === "note") {
    const item = model.byId.get("open-notes");

    return item ? { item, stageId: "notes" } : null;
  }

  if (kind === "pipeline") {
    const item = items.find((each) => each.pipeline?.id === id || each.prReviewPipeline?.id === id);

    return item ? { item, stageId: stageOfPipeline(item, id, prViewTab) } : null;
  }

  if (kind !== "thread") return null;

  const own = model.byId.get(unifiedItemId("thread", id));
  if (own) return { item: own, stageId: part === "review" ? "peer_review" : "run" };

  // The pull request itself, before the issue that has its thread from it.
  const holding = items.filter((each) => each.thread?.id === id);
  const item = holding.find((each) => each.kind === "pr") ?? holding[0];

  return item ? { item, stageId: "review_ci" } : null;
}

function stageOfPipeline(item, id, prViewTab) {
  if (item.pipeline?.id !== id) return "review_ci";
  if (item.kind !== "pr") return issueStageOfPipeline(item.pipeline);

  return item.pipeline.writablePr && prViewTab !== "review" ? "fix" : "review_ci";
}
