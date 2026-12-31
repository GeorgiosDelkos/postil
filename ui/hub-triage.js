// What there is to know of an item before its work starts: what it says, why it has its lane and
// priority, what the team remembers, and how the last try at it ended.

import { pill } from "./cockpit-parts.js";
import { lastRunSummary } from "./hub-stages.js";
import { fillInlineMarkdown, fillMarkdown } from "./markdown-view.js";
import { el, plainButton, seenCode } from "./dom.js";
import { uiIcon } from "./ui-icons.js";
import {
  evalFailureSays,
  authorOf,
  closedWords,
  duplicateNote,
  formatAge,
  issueHasReadyPr,
  itemKey,
} from "./hub.js";
import { prConversations } from "./pr-comments.js";
import { canRetryPipeline } from "./runs-overview.js";
import { prStageOfPipeline } from "./pipeline-rules.js";

const PIPE_TONE = { completed: "done", failed: "fail", needsDecision: "you" };

function sentenceCase(text) {
  return text ? text[0].toUpperCase() + text.slice(1) : "";
}

export function triageParts({
  ui,
  startInRepo,
  goToPipeline,
  retryElsewhere,
  revealItem,
  openCloseIssueDialog,
  reEvaluate,
  redraw,
}) {
  const noChanges = { files: null, error: null };
  const { conversationSection } = prConversations({ filesOf: () => noChanges, redraw });

  // What there is to know before the work starts.
  function triagePeeks(item, pipe, activePipe, tone) {
    const about = {
      key: "about",
      icon: "issue",
      label: "The issue",
      draw: () => buildAbout(item),
    };
    const peeks = [
      // What a pull request says is on its page itself (pr-brief.js).
      ...(item.kind === "pullRequest" ? [] : [about]),
      {
        key: "why",
        icon: "compass",
        label: "Why this lane and priority",
        draw: () => buildTriageEvalSection(item, pipe, activePipe, tone),
      },
    ];
    if (item.memories?.length) {
      const draw = () => {
        const list = el("div", "hub-mem-list");
        for (const hit of item.memories) {
          const card = el("div", "hub-mem-hit");
          card.append(
            el("span", "hub-mem-id", hit.id),
            fillInlineMarkdown(el("span"), hit.summary, { files: false }),
          );
          list.append(card);
        }
        return list;
      };
      peeks.push({ key: "memory", icon: "database", label: "What the team remembers", draw });
    }

    if (item.affectedComponents?.length) {
      const draw = () => {
        const chips = el("div", "hub-chip-row");
        for (const comp of item.affectedComponents) chips.append(el("span", "hub-map-chip", comp));
        return chips;
      };
      peeks.push({ key: "parts", icon: "map", kind: "map", label: "Parts it touches", draw });
    }

    return peeks;
  }

  // What GitHub knows of `item` besides its words, a chip or a word each.
  function factsOf(item) {
    const facts = el("div", "about-facts");
    if (item.closedOnGitHub || item.endedAs)
      facts.append(el("span", "hub-label-chip", closedWords(item)));
    const priority = el("span", "hub-label-chip", item.priority);
    // `is-p0` to `is-p3` (hub.css); any other word GitHub's labels gave has no light.
    if (/^P[0-3]$/.test(item.priority ?? ""))
      priority.classList.add(`is-${item.priority.toLowerCase()}`);
    facts.append(priority);
    // A label that names the priority ("p1") would say it twice.
    const isPriority = (label) => label.toLowerCase() === item.priority?.toLowerCase();
    for (const label of (item.labels ?? []).filter((each) => !isPriority(each))) {
      facts.append(el("span", "hub-label-chip", label));
    }

    if (item.kind === "pullRequest") {
      if (item.isFork) facts.append(el("span", "hub-label-chip", "Fork"));
      // One GitHub's list lacks is made up of its pipeline, which knows neither.
      if (!item.synthetic) {
        const branches = [item.headRef || "head", item.baseRef || "base"].join(" → ");
        facts.append(seenCode("code", "", branches));
      }
    }

    const assigned = (item.assignees ?? []).map((login) => `@${login}`).join(", ");
    const by = [
      item.author ? `@${authorOf(item)}` : "",
      assigned ? `assigned to ${assigned}` : "",
      formatAge(item.updatedAt),
    ];
    facts.append(el("span", "about-by", by.filter(Boolean).join(" · ")));

    return facts;
  }

  // An issue's facts and words, and what was said of it since.
  function buildAbout(item) {
    const about = el("div", "about");
    const body = el("div", "hub-insp-desc hub-prose");
    if (item.body?.trim()) {
      fillMarkdown(body, item.body.trim().slice(0, 12000), { files: false });
    } else {
      body.append(el("p", "hub-doc-empty", "Nothing written."));
    }

    about.append(factsOf(item), body);
    // One the Hub does not list is not read.
    if (!item.synthetic && !item.closedOnGitHub) about.append(conversationSection(item));

    return about;
  }

  // The row over the lanes that says how the last try at it ended, or null.
  function buildLastRun(item, pipe, activePipe, { selected, onJumpToStage, isActiveRepo }) {
    const row = (tone, text, detail, act) => {
      const line = el("div", `row-card row-line tone-${tone}`);
      const end = el("span", "row-end");
      end.append(el("span", "num", detail), ...[act ?? []].flat());
      line.append(uiIcon("bolt"), el("span", "row-name", text), end);

      return line;
    };
    if (pipe && !activePipe) {
      const { summaryText, pr, linkedOpenPr, threadState, readyWritablePr, readyForAction } =
        lastRunSummary(item, pipe, selected);
      const needsDecisionCallout = pipe.status === "needsDecision";
      const btnLabel = needsDecisionCallout
        ? "Answer Decision"
        : readyWritablePr
          ? "Review & Push"
          : readyForAction && item.kind === "issue"
            ? "Review & Open PR"
            : readyForAction && item.kind === "pullRequest"
              ? "Review & Submit"
              : "Open Pipeline";
      const view = () => {
        if (isActiveRepo && onJumpToStage) {
          const targetStage =
            item.kind === "pullRequest"
              ? prStageOfPipeline(pipe)
              : pr || linkedOpenPr
                ? "review_ci"
                : pipe.status === "completed" && ["open", "evicted"].includes(threadState)
                  ? "open_pr"
                  : "implement";
          onJumpToStage(targetStage);
        } else {
          goToPipeline(item.repoPath, pipe.id, null);
        }
      };

      // A failed or stopped pipeline of another repository is retried in its runner, the
      // open project left as it is (issue #301).
      const retryHere =
        !isActiveRepo &&
        startInRepo &&
        (pipe.status === "failed" || pipe.status === "stopped") &&
        canRetryPipeline(pipe, threadState);
      const acts = [pill(btnLabel, view, { key: "last-run" })];
      if (retryHere) {
        acts.unshift(
          pill("Retry", () => void retryElsewhere(item, pipe), {
            key: "last-run-retry",
            icon: "refresh",
          }),
        );
      }

      return row(
        needsDecisionCallout ? "you" : (PIPE_TONE[pipe.status] ?? "rest"),
        summaryText,
        pipe.id,
        acts,
      );
    }

    if (!pipe && item.kind === "issue" && item.linkedPr) {
      const pr = item.linkedPr;
      const linkedItem = (ui.data?.items ?? []).find(
        (each) =>
          each.kind === "pullRequest" &&
          each.repoPath === item.repoPath &&
          each.number === pr.number,
      );

      return row(
        "done",
        `PR #${pr.number} is open`,
        pr.isDraft ? "draft" : "",
        linkedItem ? pill("Open", () => revealItem(linkedItem), { key: "last-run" }) : null,
      );
    }

    return null;
  }

  function buildTriageEvalSection(item, pipe, activePipe, tone) {
    // Compact AI Assessment Brief (score bar + relevance + summary + icon-only re-evaluate)
    const triageSec = el("section", "hub-wb-section hub-eval-brief");
    const evalCard = el("div", `hub-eval-card tone-${tone}`);
    const evalTop = el("div", "hub-eval-top");
    const score = Math.max(0, Math.min(100, item.priorityScore ?? 0));
    const scoreWrap = el("span", `hub-eval-score tone-${tone}`);
    scoreWrap.title = `Priority score: ${score}/100`;
    scoreWrap.setAttribute("aria-label", `Priority score ${score} out of 100`);
    const scoreTrack = el("span", "hub-score-track");
    const scoreFill = el("span", `hub-score-fill tone-${tone}`);
    scoreFill.style.width = `${score}%`;
    scoreTrack.append(scoreFill);
    scoreWrap.append(scoreTrack, el("span", "", `${score}`));

    const evalBtn = plainButton("icon-button hub-eval-icon-btn");
    evalBtn.dataset.focusKey = "evaluate";
    const evalBusy = ui.evaluatingKey === itemKey(item) || Boolean(item.aiEvaluating);
    const hasReadyPr = issueHasReadyPr(item);
    evalBtn.disabled = evalBusy || activePipe;
    const evalLabel = evalBusy ? "Evaluating…" : "Re-evaluate";
    evalBtn.setAttribute("aria-label", evalLabel);
    evalBtn.title = activePipe
      ? `Locked while ${pipe.id} is in progress`
      : hasReadyPr
        ? "Auto-evaluation paused while a PR is open — click to re-evaluate manually"
        : "Re-evaluate relevance, priority & lane";
    evalBtn.append(uiIcon("refresh", evalBusy ? "spinning" : ""));
    evalBtn.addEventListener("click", () => void reEvaluate(item));

    const evalRight = el("div", "hub-eval-top-right");
    evalRight.append(scoreWrap, evalBtn);
    evalTop.append(el("span", "hub-insp-text", sentenceCase(item.priorityReason)), evalRight);
    evalCard.append(evalTop);
    if (item.laneReason) evalCard.append(el("p", "hub-insp-hint", item.laneReason));

    const aiEval = item.aiEvaluation ?? null;
    if (aiEval) {
      const relMeta = {
        relevant: ["Relevant", "tone-done"],
        possiblyFixed: ["Possibly fixed", "tone-attention"],
        irrelevant: ["Irrelevant", "tone-muted"],
        needsRescoping: ["Needs rescoping", "tone-attention"],
      }[aiEval.relevance] ?? [aiEval.relevance, "tone-muted"];
      const aiRow = el("div", "hub-ai-eval-head");
      const metaParts = [
        aiEval.agent ? `Evaluated by ${aiEval.agent}` : null,
        formatAge(aiEval.evaluatedAt) || null,
      ].filter(Boolean);
      aiRow.append(
        el("span", `hub-ai-rel ${relMeta[1]}`, relMeta[0]),
        el("span", "hub-ai-eval-meta", metaParts.join(" · ")),
      );
      evalCard.append(aiRow);
      if (aiEval.summary) {
        evalCard.append(el("p", "hub-ai-eval-summary", aiEval.summary));
      }

      const repeats = duplicateNote(item, ui.data?.items);
      if (repeats) evalCard.append(el("p", "hub-insp-hint hub-ai-duplicate", repeats));
      if (aiEval.considerations?.length) {
        const list = el("ul", "hub-ai-considerations");
        for (const note of aiEval.considerations) {
          list.append(el("li", "", note));
        }
        evalCard.append(list);
      }

      if (
        item.kind === "issue" &&
        (aiEval.relevance === "possiblyFixed" || aiEval.relevance === "irrelevant")
      ) {
        const closeBar = el("div", "hub-ai-close-bar");
        const closePrompt =
          aiEval.relevance === "possiblyFixed"
            ? "Already fixed in the repository?"
            : "No longer applicable?";
        closeBar.append(el("span", "hub-ai-close-label", closePrompt));
        const closeIssueBtn = plainButton("button hub-ai-close-btn", "Close Issue & Comment…");
        closeIssueBtn.dataset.focusKey = "close-issue";
        closeIssueBtn.disabled = activePipe || ui.launching || !ui.data?.ghAvailable;
        closeIssueBtn.title = activePipe
          ? `Locked while ${pipe.id} is in progress`
          : ui.launching
            ? "Locked while a lane launch is in progress"
            : !ui.data?.ghAvailable
              ? "Install and sign in to GitHub CLI (`gh`) to close issues"
              : `Close #${item.number} on GitHub with an explanatory comment`;
        closeIssueBtn.addEventListener("click", () => openCloseIssueDialog(item));
        closeBar.append(closeIssueBtn);
        evalCard.append(closeBar);
      }
    }

    if (item.aiEvaluating) {
      const progress = el("div", "hub-ai-eval-progress");
      progress.append(
        uiIcon("refresh", "hub-meta-icon spinning"),
        el(
          "span",
          "",
          aiEval
            ? "Re-evaluating relevance & priority against the repository…"
            : "Evaluating relevance & priority against the repository…",
        ),
      );
      evalCard.append(progress);
    } else if (item.aiEvalError) {
      const says = `Last AI evaluation failed: ${evalFailureSays(item)}`;
      const errRow = el("p", "hub-ai-eval-error", says);
      errRow.title = item.aiEvalError;
      evalCard.append(errRow);
    }

    triageSec.append(evalCard);

    return triageSec;
  }

  return { triagePeeks, factsOf, buildLastRun };
}
