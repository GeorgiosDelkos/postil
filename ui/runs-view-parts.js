// The parts of the Work view (runs-view.js) that hold no state: how a finished run or pipeline
// stands, the plan, the decision asked for, and the context meter.

import { decisionChoices } from "./decision-options.js";
import { el } from "./dom.js";
import { fillInlineMarkdown, fillMarkdown } from "./markdown-view.js";

export const firstLine = (text) =>
  (text ?? "")
    .trim()
    .split("\n")[0]
    .replace(/^#+\s*/, "");

// Whether commits were made on thread `record` since its pull request was last pushed.
export const isAhead = ({ pullRequest: pr, tip }) =>
  Boolean(pr?.lastPushed && tip && pr.lastPushed !== tip);

// What the work of a finished run or pipeline waits for, from its thread `record`, or how it
// ended: `{ title, tone, icon }`, null without a record. `standing` is what GitHub says of merging
// its pull request (hub.js, `prStanding`); `commits`, where its commits stand against it (hub.js,
// `unpushedState`): "outdated" when made on a head the pull request moved on from, which no push
// can send.
export function readyState(
  record,
  standing = null,
  commits = isAhead(record ?? {}) ? "push" : "none",
) {
  if (!record) return null;

  const pr = record.pullRequest;
  const at = (title, tone, icon) => ({ title, tone, icon });
  if (pr?.state === "merged") return at("Merged", "done", "gitMerge");
  if (pr?.state === "closed") return at("Pull request closed", "rest", "close");

  if (pr) {
    if (commits === "outdated") {
      return at("Out of date: the pull request moved on after this fix", "rest", "alertCircle");
    }

    if (commits === "push") return at("New commits to push", "you", "pr");
    if (pr.isDraft !== false) return at("Draft pull request is open", "you", "prDraft");
    if (standing === "conflicts") return at("Conflicts with the base", "fail", "alertCircle");
    if (standing === "failing") return at("Checks are failing", "fail", "alertCircle");
    if (standing === "action") return at("A check waits for someone", "you", "alertCircle");
    if (standing === "running") return at("Waiting for its checks", "work", "activity");

    return standing === "clear"
      ? at("Ready to merge", "you", "gitMerge")
      : at("Pull request is open", "you", "pr");
  }

  if (record.state === "applied") return at("Applied to your files", "done", "check");
  if (record.state === "discarded") return at("Discarded", "rest", "close");
  if (record.mode === "read") return null;

  return at("Ready for you", "you", "check");
}

// Whether the work of thread `record` is past its run: applied, dropped, or a pull request.
export const wasSettled = (record) =>
  Boolean(record?.pullRequest) || record?.state === "applied" || record?.state === "discarded";

export function buildDecisionSection(decision) {
  const decSec = el("section", "runs-detail-section");
  decSec.append(el("div", "hub-subhead", "Decision Needed"));
  const card = el("div", "work-prose-card hub-prose");
  if (decision.reason) {
    const reasonEl = el("div", "hub-prose");
    fillMarkdown(reasonEl, decision.reason);
    card.append(reasonEl);
  }

  if (decision.questions?.length) {
    card.append(el("div", "plan-verdict", "Questions for you"));
    const qList = el("ul", "plan-steps");
    for (const q of decision.questions) qList.append(el("li", "", q));
    card.append(qList);
  }

  const choices = decisionChoices(decision);
  if (choices.length) {
    card.append(el("div", "plan-verdict", "Options"));
    const oList = el("ul", "plan-steps");
    for (const { option, tradeoffs } of choices) {
      const li = el("li", "", option);
      if (tradeoffs) li.append(el("div", "decision-tradeoffs", tradeoffs));
      oList.append(li);
    }

    card.append(oList);
  }

  decSec.append(card);

  return decSec;
}

export function buildArchitectPlanCard(pipeline) {
  const card = el("div", "hub-insp-desc hub-prose");
  if (!pipeline.plan) {
    fillMarkdown(card, pipeline.planReply || "No structured plan captured.");

    return card;
  }

  const plan = pipeline.plan;
  if (plan.summary) {
    card.append(fillInlineMarkdown(el("p", "plan-summary"), plan.summary));
  }

  if (plan.approach) {
    const approachEl = el("div", "hub-prose");
    fillMarkdown(approachEl, plan.approach);
    card.append(approachEl);
  }

  if (plan.steps?.length) {
    card.append(el("h4", "", "Steps"));
    const ol = el("ol", "plan-steps");
    for (const step of plan.steps) {
      const li = el("li");
      if (step.path) li.append(el("code", "plan-path", step.path), " — ");
      li.append(fillInlineMarkdown(el("span"), step.change));
      ol.append(li);
    }

    card.append(ol);
  }

  for (const [heading, items] of [
    ["Invariants", plan.invariants],
    ["Risks", plan.risks],
    ["Tests", plan.tests],
  ]) {
    if (!items?.length) continue;

    card.append(el("h4", "", heading));
    const ul = el("ul", "plan-steps");
    for (const entry of items) {
      ul.append(fillInlineMarkdown(el("li"), String(entry)));
    }

    card.append(ul);
  }

  return card;
}

// How full the thread's agent session's context window is, quiet until it nears full.
export function contextMeter(fill) {
  const meter = el("span", `context-meter${fill.high ? " is-high" : ""}`);
  meter.dataset.percent = String(fill.percent);
  meter.setAttribute("role", "meter");
  meter.setAttribute("aria-label", "Context window");
  meter.setAttribute("aria-valuemin", "0");
  meter.setAttribute("aria-valuemax", "100");
  meter.setAttribute("aria-valuenow", String(fill.percent));
  meter.title = `The agent's context window: ${fill.used.toLocaleString()} of ${fill.size.toLocaleString()} tokens${
    fill.high ? ". Nearly full: a fresh agent may do better from here" : ""
  }`;
  const bar = el("span", "context-bar");
  const level = el("span", "context-level");
  level.style.width = `${fill.percent}%`;
  bar.append(level);
  meter.append(bar, `Context ${fill.percent}%`);

  return meter;
}

export function pipelineChangesToId(pipeline, followUps, postFixReview = null) {
  const candidates = [];
  for (const turn of followUps ?? []) {
    if (turn?.id) candidates.push(turn.id);
  }

  for (const stage of pipeline.stages ?? []) {
    if (stage.runId && !stage.readOnly) candidates.push(stage.runId);
  }

  if (postFixReview && postFixReview.reviewers > 1) {
    for (const stage of postFixReview.stages ?? []) {
      if (stage?.id && stage.review?.reviewer === postFixReview.reviewers) {
        candidates.push(stage.id);
      }
    }
  }

  if (candidates.length === 0) return pipeline.implementRunId;

  candidates.sort((a, b) => Number(b.slice(1)) - Number(a.slice(1)));

  return candidates[0];
}
