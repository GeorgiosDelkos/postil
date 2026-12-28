// Pure formatting and turn/plan/check section renderers extracted from `ui/runs-view.js`.

import { el, plainButton, statusIcon } from "./dom.js";
import { fillInlineMarkdown, fillMarkdown } from "./markdown-view.js";
import { streamTail } from "./motion.js";
import { foldRun } from "./run-fold.js";
import { CHECK_MARKS, CHECK_WORDS, evidence } from "./run-checks.js";
import { iconKind, isLive, statusLine, statusWord, stepKey, toolMark, toolRow } from "./run.js";
import { replyShown, reportOf } from "./run-reply.js";
import { planProgress } from "./status.js";

export function formatFreedBytes(bytes) {
  if (!Number.isFinite(bytes) || bytes <= 0) return "";
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`;

  return `${bytes} B`;
}

export function formatClearDoneToast(report) {
  const items = (report?.removedPipelines ?? 0) + (report?.removedThreads ?? 0);
  const runsRemoved = report?.removedRuns ?? 0;
  const freed = formatFreedBytes(report?.freedBytes ?? 0);
  const kept = report?.keptUnapplied ?? 0;
  const keptSuffix = kept > 0 ? ` · ${kept} with unapplied changes kept` : "";

  // A finished ask stays, to ask on, until it is deleted: Clear says so, never that there was
  // nothing to clear (issue #364).
  const asks = report?.keptAsks ?? 0;
  const asksSay =
    asks === 1
      ? "1 finished ask stays until you delete it"
      : `${asks} finished asks stay until you delete them`;
  const asksSuffix = asks > 0 ? ` · ${asksSay}` : "";

  // One whose folder holds what is nowhere else is named, as only its own page says so.
  const alone = report?.keptOnlyHere ?? 0;
  const aloneSuffix = alone > 0 ? ` · ${alone} with files that are nowhere else kept` : "";

  if (items === 0 && runsRemoved === 0) {
    if (kept + alone > 0) {
      return `No safe done items to clear${keptSuffix}${aloneSuffix}${asksSuffix}.`;
    }
    if (asks > 0) return `Nothing cleared: ${asksSay}.`;

    return "No done items to clear.";
  }

  const what =
    items > 0
      ? `${items} done ${items === 1 ? "item" : "items"}`
      : `${runsRemoved} finished ${runsRemoved === 1 ? "log" : "logs"}`;

  return `Cleared ${what}${freed ? ` (${freed} freed)` : ""}${keptSuffix}${aloneSuffix}${asksSuffix}.`;
}

export function buildPlanList(latest) {
  const { plan } = foldRun(latest.entries);
  if (!plan?.length) return null;

  const progress = planProgress(latest);
  const planSec = el("section", "runs-detail-section");
  planSec.append(
    el("div", "hub-subhead", progress ? `Plan (${progress.done}/${progress.total})` : "Plan"),
  );
  const list = el("div", "runs-plan-list");
  for (const step of plan) {
    const item = el("div", `runs-plan-step status-${step.status}`);
    const icon =
      step.status === "completed"
        ? "resolved"
        : step.status === "in_progress"
          ? "working"
          : "pending";
    item.append(statusIcon(icon), fillInlineMarkdown(el("span"), step.content));
    list.append(item);
  }

  planSec.append(list);

  return planSec;
}

export function buildChecksList(turn, labelled) {
  const report = reportOf(turn)?.report;
  if (!report?.checks?.length) return null;

  const checks = evidence(report, foldRun(turn.entries).items);
  const checksSec = el("section", "runs-detail-section");
  const of = labelled ? ` · ${turn.id}` : "";
  checksSec.append(el("div", "hub-subhead", `Checks${of} (${checks.length})`));
  const list = el("div", "runs-checks-list");
  for (const check of checks) {
    const row = el("div", "runs-check-row");
    row.append(
      el("span", `tool-state ${check.state}`, CHECK_MARKS[check.state] ?? "·"),
      el("code", "runs-check-cmd", check.command),
      el("span", "meta", CHECK_WORDS[check.state] ?? check.state),
    );
    list.append(row);
  }

  checksSec.append(list);

  return checksSec;
}

// `bare` leaves out the turn's name and state, for a run of one turn: the card on top has them.
// `drawHeld(draw)` writes more of a reply without moving what is read under it.
export function buildTurnSection({
  turn,
  index,
  summed,
  tab,
  runs,
  streamed,
  drawHeld,
  bare = false,
}) {
  const sec = el("section", `runs-detail-section runs-turn-section${bare ? " is-bare" : ""}`);
  sec.dataset.run = turn.id;
  sec.dataset.read = turn.id;
  const head = el("div", "runs-turn-head");
  head.append(
    statusIcon(iconKind(turn)),
    el(
      "span",
      "hub-subhead",
      index === 0 ? `Turn 1 · ${turn.id}` : `Follow-up ${index} · ${turn.id}`,
    ),
    el("span", `run-entry-status tone-${statusLine(turn).tone}`, statusWord(turn)),
  );
  if (!bare) sec.append(head);

  if (tab === "conversation") {
    if (turn.followUp?.text) {
      const promptCard = el("div", "work-prose-card hub-prose runs-followup-prompt");
      fillMarkdown(promptCard, turn.followUp.text);
      sec.append(promptCard);
    }

    let reply = replyShown(turn);
    const live = isLive(turn);
    const registerStream = (node, placeholder) => {
      if (!live) return;

      let current = node;
      let raf = null;
      let tail = placeholder ? null : streamTail(node);
      streamed.push(() => {
        const now = replyShown(runs.byId(turn.id) ?? turn);
        if (now === reply) return;

        reply = now;
        if (!reply?.trim()) return;
        if (raf !== null) return;

        raf = requestAnimationFrame(() => {
          raf = null;
          if (!current.isConnected) return;

          drawHeld(() => {
            if (placeholder) {
              const prose = el("div", "work-prose-card hub-prose run-message runs-turn-reply");
              current.replaceWith(prose);
              current = prose;
              placeholder = false;
              tail = streamTail(prose);
            }

            fillMarkdown(current, reply);
            tail();
          });
        });
      });
    };
    if (reply?.trim()) {
      const prose = el("div", "work-prose-card hub-prose run-message runs-turn-reply");
      fillMarkdown(prose, reply);
      registerStream(prose, false);
      sec.append(prose);
    } else if (turn.problem && !summed) {
      sec.append(el("div", "hub-roster-error", turn.problem));
    } else if (live) {
      const waiting = el("p", "empty", "No reply yet.");
      registerStream(waiting, true);
      sec.append(waiting);
    }

    return sec;
  }

  const live = isLive(turn);
  const tools = foldRun(turn.entries).items.filter((item) => item.type === "tool");
  if (tools.length > 0) {
    const toolList = el("div", "runs-tool-list");
    const maxShown = 24;
    const visibleTools = tools.length > maxShown ? tools.slice(-maxShown) : tools;
    if (tools.length > maxShown) {
      const more = el(
        "button",
        "runs-more-tools",
        `Show all ${tools.length} steps in full dialog…`,
      );
      more.type = "button";
      more.addEventListener("click", () => runs.openRun(turn.id));
      toolList.append(more);
    }

    for (const item of visibleTools) {
      const rowData = toolRow(item, live);
      const btn = plainButton("runs-tool-row");
      btn.append(
        el("span", `tool-state ${rowData.state}`, toolMark(rowData)),
        el("span", "runs-tool-verb", rowData.verb),
        el("span", "runs-tool-target", rowData.target),
      );
      btn.addEventListener("click", () => runs.openStep(turn.id, stepKey(item)));
      toolList.append(btn);
    }

    sec.append(toolList);
  }

  return sec;
}
