// A pipeline in the work tree: the root of an issue or a pull request, with its stages.

import { countText } from "./dom.js";
import { isLive } from "./run.js";
import { threadOf } from "./run-threads.js";
import { isPipelineActive, pipelineStatusLabel } from "./runs-overview.js";
import { pullRequestOf, someAre, standing, treeNode } from "./work-tree-node.js";
import { peerReviewNode, peerReviewOf } from "./work-tree-review.js";
import { followUpsOf, runMark, runWord } from "./work-tree-runs.js";

// The tone and the icon of a stage by its status.
const STAGE_MARKS = {
  completed: { tone: "done", icon: "resolved" },
  running: { tone: "live", icon: "working" },
  failed: { tone: "failed", icon: "failed" },
  skipped: { tone: "idle", icon: "silent" },
  pending: { tone: "idle", icon: "pending" },
};

// The run a follow-up of `pipeline` follows, in the tree and in its views alike: its
// implementation, before any later review stage.
export function pipelineTailId(pipeline) {
  if (pipeline.implementRunId) return pipeline.implementRunId;

  return (pipeline.stages ?? []).findLast((stage) => stage.runId)?.runId ?? pipeline.id;
}

// The ids of the runs of a pipeline, with undefined for a stage that has none.
export function runIdsOf({ id, stages, historyRunIds }) {
  return [id, ...(stages ?? []).map((stage) => stage.runId), ...(historyRunIds ?? [])];
}

// The latest turn of a pipeline's thread, for a follow-up from the dialog of run `id`, whose last
// turn is the pipeline's and off its line of work (a judge's, or a try before a retry):
// `{ thread, turn }`, `turn` its view among `views`, or its id and agent until it is read. Null
// when the follow-up follows that last turn. The server goes by the same rule (src/run.rs,
// `turn_to_follow`).
export function turnBehindStage(id, pipelines, views) {
  const last = threadOf(id, views).at(-1)?.id ?? id;
  const pipeline = pipelines.find((each) => runIdsOf(each).includes(last));
  if (!pipeline) return null;

  const tailId = pipelineTailId(pipeline);
  const line = threadOf(tailId, views);
  if (tailId === last || line.some((run) => run.id === last)) return null;

  const { agent } = (pipeline.stages ?? []).find((stage) => stage.runId === tailId) ?? {};
  const turn = line.at(-1) ?? { id: tailId, agent };

  return { thread: pipeline.id, turn };
}

// Whether `pipeline` reviews a pull request it cannot write to: its review is for the engineer
// to submit.
export const onlyReviews = (pipeline) => pipeline.kind === "pullRequest" && !pipeline.writablePr;

// The root node of `pipeline`. `runs` are the runs of the tree (work-tree.js, `buildWorkTree`).
export function pipelineNode(pipeline, runs) {
  const followUps = followUpsOf(pipelineTailId(pipeline), runs.followUps);
  const review = peerReviewOf(pipeline.id, runs);
  const { says, tone, needsYou, working, isOpenPr } = howItStands(
    pipeline,
    followUps,
    review,
    runs,
  );
  const isPull = pipeline.kind === "pullRequest";

  return treeNode({
    key: rootKey(pipeline),
    kind: "pipeline",
    depth: 0,
    label: pipeline.title,
    sub: `${isPull ? "PR" : "Issue"} #${pipeline.number} · ${says}`,
    tone,
    icon: isPull ? "pr" : "issue",
    mark: isPull ? "PR" : "#",
    children: onlyReviews(pipeline)
      ? // Its page is the review to submit, so its stages stand right under it.
        stageLeaves(pipeline, pipeline.stages ?? [], rootKey(pipeline), runs, 1)
      : workNodes(pipeline, followUps, review, runs),
    defaultExpanded: needsYou || working,
    meta: { pipelineId: pipeline.id, pipeline, needsYou, working, isOpenPr },
  });
}

const rootKey = (pipeline) => `pipeline:${pipeline.id}`;
const stageKey = (pipeline, stage) => `${rootKey(pipeline)}:stage:${stage.index}`;

// ---- How a pipeline stands -----------------------------------------------------------------

// What a pipeline says (`says`), and whether it needs the engineer, works, or is an open pull
// request; none of the three when it is done.
function howItStands(pipeline, followUps, review, runs) {
  const { status } = pipeline;
  const thread = runs.threadOf?.(pipeline.id) ?? null;
  const pr = pullRequestOf(thread);
  const prEnded = pr.state === "merged" || pr.state === "closed";
  const reviewOnly = onlyReviews(pipeline);
  const submitted = Boolean(pipeline.prReviewSubmitted);

  const stageRuns = (pipeline.stages ?? []).map((stage) => runs.byId.get(stage.runId));
  const runWaits = [...stageRuns, ...followUps].some((run) => run?.needsAttention);
  const urgent = status === "awaitingGate" || runWaits || Boolean(review?.needsAttention);
  const live = isPipelineActive(pipeline) || followUps.some(isLive) || Boolean(review?.live);

  const threadGoesOn = thread?.state === "open" || thread?.state === "evicted";
  // A thread still where it started has no commit: the server refuses its pull request.
  const noCommit = Boolean(thread?.tip) && thread.tip === thread.fork;
  const toOpen =
    pipeline.kind === "issue" &&
    status === "completed" &&
    !pr.state &&
    !noCommit &&
    (!thread || threadGoesOn);
  const reviewFailed = review?.outcome.tone === "failed";
  const failed = status === "failed" || status === "stopped" || reviewFailed;
  const toSubmit = reviewOnly && status === "completed" && !submitted && !prEnded;
  // Its pull request ended elsewhere, and the thread still holds work.
  const leftBehind = prEnded && threadGoesOn;

  const needsYou =
    urgent ||
    (!live &&
      (status === "needsDecision" || toSubmit || toOpen || pr.ahead || failed || leftBehind));
  const working = !needsYou && live;
  const threadEnded = !pr.state && (thread?.state === "applied" || thread?.state === "discarded");
  const isOpenPr =
    !needsYou &&
    !working &&
    (pr.state === "open" ||
      (pipeline.kind === "pullRequest" && !prEnded && (reviewOnly ? submitted : !threadEnded)));

  let tone = needsYou ? "attention" : "done";
  if (urgent) tone = "attention";
  else if (working) tone = "live";
  else if (status === "failed" || reviewFailed) tone = "failed";

  // The first of these that is true is what it says.
  const [says] = [
    [status === "awaitingGate", "Plan Gate"],
    [urgent, "Needs you"],
    [review?.live, "Reviewing…"],
    [working, "Working"],
    [status === "needsDecision", "Needs Decision"],
    [failed, pipelineStatusLabel(status)],
    [toSubmit, "Ready to submit"],
    [leftBehind, "PR closed (local commits)"],
    [pr.ahead, "Review & push"],
    [toOpen, "Open draft PR"],
    [pr.state === "open", pr.word],
    [reviewOnly && submitted && !prEnded, "Reviewed · Open PR"],
    [threadEnded, thread?.state === "applied" ? "Applied locally" : "Discarded"],
    [pr.state === "merged", "PR merged"],
    [pr.state === "closed", "PR closed"],
    [!pr.state && noCommit, "No changes"],
    [true, "Open PR"],
  ]
    .filter(([holds]) => holds)
    .map(([, text]) => text);

  return { says, tone, needsYou, working, isOpenPr };
}

// ---- What is under a pipeline --------------------------------------------------------------

// The nodes under a pipeline that writes: its plan, its implementation with the follow-ups, its
// review stages, and the peer review of its thread, each when there is one.
function workNodes(pipeline, followUps, review, runs) {
  const stages = pipeline.stages ?? [];
  const ofKind = (...kinds) => stages.filter((stage) => kinds.includes(stage.kind));
  const plan = ofKind("plan", "planJudge");
  const implement = ofKind("implement");
  const reviews = ofKind("reviewPropose", "reviewJudge");
  const nodes = [];
  if (plan.length > 0) nodes.push(planNode(pipeline, plan, runs));
  if (implement.length === 1 && followUps.length === 0) {
    nodes.push(implementNode(pipeline, implement[0], runs));
  } else if (implement.length > 0 || followUps.length > 0) {
    nodes.push(runNode(pipeline, implement, followUps, runs));
  }

  if (reviews.length > 0) nodes.push(reviewNode(pipeline, reviews, runs));
  if (review) {
    const label = reviews.length > 0 ? "Final Review" : "Review";
    nodes.push(peerReviewNode(rootKey(pipeline), pipeline.id, review, label));
  }

  return nodes;
}

function planNode(pipeline, stages, runs) {
  const key = `${rootKey(pipeline)}:plan`;
  const children = stageLeaves(pipeline, stages, key, runs);
  const atGate = pipeline.status === "awaitingGate";
  const live = someAre(children, "live");
  const done = allDone(stages);
  let badge = "";
  if (atGate) badge = "Approve";
  else if (live) badge = "Working";
  else if (done) badge = "Done";

  return parentNode(pipeline, children, {
    key,
    kind: "pipeline-plan",
    label: atGate ? "Plan Gate" : "Plan",
    badge,
    attention: atGate,
    opens: atGate,
    done,
  });
}

// An implementation of one run, a leaf that opens it.
function implementNode(pipeline, stage, runs) {
  const [{ tone }] = stageLeaves(pipeline, [stage], null, runs);
  const runId = stage.runId ?? null;

  return treeNode({
    key: stageKey(pipeline, stage),
    parentKey: rootKey(pipeline),
    kind: "stage",
    depth: 1,
    label: `Run · ${stage.agent}`,
    badge: runId ?? (tone === "live" ? "Working" : ""),
    ...standing({ [tone]: true }),
    disabled: !runId,
    meta: { pipelineId: pipeline.id, runId },
  });
}

function runNode(pipeline, stages, followUps, runs) {
  const key = `${rootKey(pipeline)}:run`;
  const turns = followUps.map((turn, index) =>
    treeNode({
      key: `${rootKey(pipeline)}:turn:${turn.id}`,
      parentKey: key,
      kind: "pipeline-turn",
      depth: 2,
      label: `Follow-up ${index + 1} · ${turn.id}`,
      sub: turn.agent,
      badge: runWord(turn),
      ...runMark(turn),
      meta: { pipelineId: pipeline.id, runId: turn.id },
    }),
  );
  const children = [...stageLeaves(pipeline, stages, key, runs), ...turns];
  const runId = stages[0]?.runId ?? followUps[0]?.id ?? null;
  const live = someAre(children, "live");
  const badge =
    followUps.length > 0 ? `${children.length} turns` : (runId ?? (live ? "Working" : ""));

  return parentNode(pipeline, children, {
    key,
    kind: "pipeline-run",
    label: "Run",
    badge,
    done: children.every((child) => child.tone === "done"),
    meta: { runId },
  });
}

function reviewNode(pipeline, stages, runs) {
  const key = `${rootKey(pipeline)}:review`;
  const children = stageLeaves(pipeline, stages, key, runs);
  const live = someAre(children, "live");
  const failed = someAre(children, "failed");
  const found = pipeline.findings?.length ?? 0;
  const done = allDone(stages);
  let badge = "";
  if (live) badge = "Reviewing…";
  else if (failed) badge = "Failed";
  else if (found > 0) badge = countText(found, "finding");
  else if (done) badge = "Clean";

  return parentNode(pipeline, children, {
    key,
    kind: "pipeline-review",
    label: "Review",
    badge,
    // Findings ask for the engineer once no reviewer works on them, and none failed.
    attention: found > 0 && !live && !failed,
    done,
  });
}

// A node right under a pipeline over `children`, which says how they stand: open while one of
// them works or waits, or when it `opens` on its own. `attention` and `done` are also its own.
function parentNode(pipeline, children, own) {
  const { attention = false, opens = false, done, meta, ...fields } = own;
  const live = someAre(children, "live");
  const waits = someAre(children, "attention");

  return treeNode({
    ...fields,
    parentKey: rootKey(pipeline),
    depth: 1,
    ...standing({
      attention: attention || waits,
      live,
      failed: someAre(children, "failed"),
      done,
    }),
    children,
    defaultExpanded: live || waits || opens,
    meta: { pipelineId: pipeline.id, ...meta },
  });
}

// Whether every stage is over, at least one of them completed and not skipped.
function allDone(stages) {
  return (
    stages.some((stage) => stage.status === "completed") &&
    stages.every((stage) => stage.status === "completed" || stage.status === "skipped")
  );
}

function stageLeaves(pipeline, stages, parentKey, runs, depth = 2) {
  return stages.map((stage) => {
    const run = runs.byId.get(stage.runId);
    const mark = STAGE_MARKS[stage.status] ?? STAGE_MARKS.pending;
    const live = stage.status === "running" || isLive(run);

    return treeNode({
      key: stageKey(pipeline, stage),
      parentKey,
      kind: "stage",
      depth,
      label: `${stage.index + 1}. ${stage.label}`,
      sub: `${stage.agent}${stage.runId ? ` · ${stage.runId}` : ""}`,
      badge: stage.runId ?? (stage.status === "pending" ? "" : stage.status),
      ...(live ? { ...mark, tone: "live" } : mark),
      ...(run?.needsAttention ? standing({ attention: true }) : {}),
      disabled: !stage.runId,
      meta: { pipelineId: pipeline.id, runId: stage.runId ?? null },
    });
  });
}
