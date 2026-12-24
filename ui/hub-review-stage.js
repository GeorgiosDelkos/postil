// The Review stage of an item: how ready its pull request is, and what its review came to.

import { hero, lamps, pill, mainPill } from "./cockpit-parts.js";
import { el, webUrl } from "./dom.js";
import { uiIcon } from "./ui-icons.js";
import {
  checkBucket,
  checksRanOn,
  formatAge,
  isConflictingPr,
  laneLabel,
  prQuickFixAction,
  summarizePrReadiness,
} from "./hub.js";
import { isPipelineActive, prNumberOf } from "./runs-overview.js";
import { summarizePostFixReview } from "./timeline-model.js";
import { effectiveStagePr, NO_REVIEW } from "./hub-stages.js";
import { saysOf, markReadyPill, markReadyArmKey } from "./mark-ready.js";

// How ready a pull request is: a light each for its review, checks, tests and E2E tests, then
// a row per check.
export function buildPrReadiness(
  prItem,
  {
    activePipe = false,
    lane = "easy",
    launching = false,
    onFixCi,
    fixIsMain = false,
    onMarkReady,
    // Where its review stands and what its Review stage waits for (`reviewStageOf`): Mark
    // ready leads only when that is next, and asks once more unless the review is done.
    standing = NO_REVIEW,
    next = null,
    // What the Review light says where GitHub and the pull request's own pipeline know of no
    // review, and one is on record here: `{ label, detail, tone }`.
    reviewHere = null,
  },
) {
  if (!prItem || prItem.kind !== "pullRequest") {
    return { nodes: [], acts: [], ran: false, checksRan: false };
  }

  const readiness = summarizePrReadiness(prItem);
  if (reviewHere && readiness.review.none) readiness.review = reviewHere;
  const hasConflicts = isConflictingPr(prItem);
  const lamp = (label, icon, { label: value, detail, tone }) => ({
    label,
    icon,
    value,
    tone,
    title: [value, detail].filter(Boolean).join(", "),
  });
  const nodes = [
    lamps([
      lamp("Review", "shieldCheck", readiness.review),
      lamp("Checks", "activity", readiness.failures),
      lamp("Tests", "check", readiness.tests),
      lamp("E2E", "sparkles", readiness.e2e),
    ]),
  ];

  const acts = [];
  const fixAction = !activePipe ? prQuickFixAction(prItem) : null;
  let fix = null;
  if (fixAction && onFixCi) {
    const ciLane = lane === "custom" ? "easy" : lane;
    const run = () => onFixCi(prItem, ciLane, fixAction);
    fix = fixIsMain
      ? mainPill(launching ? "Starting…" : fixAction.labelBase, "bolt", run)
      : pill("Fix", run, { icon: "bolt", key: "fix-ci" });
    fix.disabled = launching;
    fix.title = fixAction.resolveConflicts
      ? fixAction.kind === "conflicts_and_ci"
        ? "Postil merges the base branch, and the pull request's own agent resolves the conflicts. Fixing the failing checks is the next step"
        : "Postil merges the base branch, and the pull request's own agent resolves the conflicts"
      : `${fixAction.labelBase} in ${laneLabel(ciLane)} Lane`;
    if (!fixIsMain) acts.push(fix);
  }

  let ready = null;
  if (prItem.isDraft && onMarkReady) {
    ready = markReadyPill({
      standing,
      main: next === "ready" && !(fix && fixIsMain),
      checksRan: checksRanOn(prItem),
      armKey: markReadyArmKey(prItem),
      run: () => onMarkReady(prItem, ready),
    });
  }

  if (ready && !ready.classList.contains("dock-main")) acts.push(ready);
  if (fix && fixIsMain) acts.push(fix);
  if (ready?.classList.contains("dock-main")) acts.push(ready);

  if (readiness.counts.total > 0 || hasConflicts) {
    const rows = el("div", "row-card check-rows");
    const row = (bucket, name, detail, end = []) => {
      const line = el("div", `row-line tone-${CHECK_TONE[bucket]}`);
      line.title = [name, detail, bucket].filter(Boolean).join(" · ");
      const right = el("span", "row-end");
      right.append(...end);
      line.append(uiIcon(CHECK_ICON[bucket]), el("span", "row-name", name), right);
      rows.append(line);
    };
    if (hasConflicts) row("failed", "Merge conflicts", "with the base branch");
    for (const chk of readiness.sortedChecks) {
      const end = [];
      if (webUrl(chk.detailsUrl)) {
        const log = el("a", "icon-button");
        log.href = webUrl(chk.detailsUrl);
        log.rel = "noopener noreferrer";
        log.title = "Open the log on GitHub";
        log.setAttribute("aria-label", `Open the log of ${chk.name}`);
        log.append(uiIcon("externalLink"));
        end.push(log);
      }
      row(checkBucket(chk), chk.name, chk.workflowName, end);
    }

    nodes.push(rows);
  }

  if (prItem.ciFailureExcerpt) {
    nodes.push(el("pre", "hub-ci-excerpt", prItem.ciFailureExcerpt));
  }

  return {
    nodes,
    acts,
    ran: readiness.counts.total > 0 || hasConflicts,
    checksRan: checksRanOn(prItem),
  };
}

// What the dock of an issue's Review stage offers, in order, the main one last and marked so:
// `[{ id, main }]`. `next` is what the stage waits for and `standing` where the review stands
// (`reviewStageOf`). The ids: "work" goes to the work, to answer a run, see it or push;
// "review" starts or shows a review; "findings" shows what one found; "pr" goes to the pull
// request's own item; "fix" is the checks' quick fix; "ready" marks the draft ready; "merge"
// goes on to the merge. `can` names the ones the item has a way to. Mark ready leads only when
// it is what is next, which it is only once the review is done; a pull request that is merged
// or closed, `prState`, offers nothing.
export function reviewStageActs({
  next = null,
  standing = NO_REVIEW,
  prState = "open",
  isDraft = false,
  can = {},
} = {}) {
  if (prState !== "open") return [];

  const toWork = ["respond", "work", "push"].includes(next);
  const wanted =
    next === "wait"
      ? standing.state === "live" && "review"
      : next in STAGE_LEADS
        ? STAGE_LEADS[next]
        : "review";
  const lead = wanted && can[wanted] && (wanted !== "ready" || isDraft) ? wanted : null;
  const acts = [];
  // New commits are reviewed before they are pushed; a run that asks is answered first.
  if (can.review && lead !== "review" && !["respond", "work"].includes(next)) {
    acts.push({ id: "review", main: false });
  }

  if (isDraft && can.ready && lead !== "ready" && !toWork) acts.push({ id: "ready", main: false });
  if (lead) acts.push({ id: lead, main: true });

  return acts;
}

// What leads the Review stage's dock for each thing the stage waits for; the review for the
// rest, and nothing while only the checks are waited for.
const STAGE_LEADS = {
  respond: "work",
  work: "work",
  push: "work",
  "fix-ci": "fix",
  fix: "findings",
  submit: "pr",
  ready: "ready",
  merge: "merge",
  checks: null,
};

const WORK_SAYS = {
  respond: ["Answer in Work", "terminal", "A run of the work waits for an answer"],
  work: ["See the work", "terminal", "A run changes the work"],
  push: ["Push…", "cloud", "Commits are not pushed yet: the work's own dock pushes them"],
};

// The Review stage of an issue whose pull request is open: the pull request and where its
// review stands, what the review found, how ready GitHub says it is with a row per check, and
// the ways into its review and its changes. The dock leads with what the stage waits for
// (`reviewStageActs`): the review of a draft none is done for, and Mark ready, which starts
// CI, only after one. A pull request that is merged or closed shows that, and offers nothing.
// Each `on…` is left out where the item has no such thing: `onReview` starts a review,
// `onOpenReview` shows the one there is, `onReviewPr` goes to the pull request's own item,
// `onChanges` shows the diff, `onOpenWork` the work that built it, and `onMerge` goes on to
// the merge.
export function buildReviewStage(
  item,
  stage,
  {
    lane = "easy",
    launching = false,
    starting = false,
    nowMs = Date.now(),
    onFixCi,
    onMarkReady,
    onReview = null,
    onOpenReview = null,
    onReviewPr = null,
    onChanges = null,
    onOpenPr = null,
    onOpenWork = null,
    onMerge = null,
  } = {},
) {
  const prHub = item.linkedPrItem ?? null;
  const pr = effectiveStagePr(item, item.pipeline);
  const number = prHub?.number ?? (pr ? prNumberOf(pr.url) : null);
  const isDraft = prHub ? Boolean(prHub.isDraft) : pr ? pr.isDraft !== false : false;
  const standing = stage?.review ?? NO_REVIEW;
  const next = stage?.next ?? null;
  const prState = stage?.prState ?? "open";
  const says = saysOf(standing);
  const review = item.prPostFixReview ?? item.postFixReview ?? null;
  const local = summarizePostFixReview(review);
  const branch = prHub?.headRef
    ? `${prHub.headRef} → ${prHub.baseRef || "main"}`
    : (item.thread?.branch ?? null);

  const rows = el("div", "review-rows");
  // A row that leads somewhere is a button and looks like one; one that only says is neither.
  const row = (key, icon, label, say, tone, run = null) => {
    const line = el(run ? "button" : "div", `sheet-row tone-${tone}${run ? " is-link" : ""}`);
    if (run) {
      line.type = "button";
      line.addEventListener("click", run);
      line.dataset.focusKey = `review-row:${key}`;
    }

    line.dataset.row = key;
    line.append(uiIcon(icon), el("span", "sheet-row-text", label));
    line.append(el("span", "sheet-row-say", say));
    rows.append(line);

    return line;
  };
  const changesRow = () => {
    if (!onChanges && !prHub) return;
    const size = prHub
      ? `+${prHub.additions ?? 0} −${prHub.deletions ?? 0} · ${filesWord(prHub.changedFiles ?? 0)}`
      : "Open the diff";
    row("changes", "diff", "Changes", size, "rest", onChanges);
  };

  if (prState !== "open") {
    const merged = prState === "merged";
    const head = hero({
      tone: merged ? "done" : "rest",
      icon: merged ? "gitMerge" : "pr",
      title: `PR${number ? ` #${number}` : ""} · ${prState}`,
      sub: [branch, merged ? "nothing is left to review" : "closed on GitHub without a merge"],
    });
    head.classList.add("review-head");
    head.dataset.review = prState;
    changesRow();

    return { nodes: [head, ...(rows.children.length ? [rows] : [])], acts: [], standing };
  }

  const name = `${isDraft ? "Draft PR" : "PR"}${number ? ` #${number}` : ""}`;

  // Commits GitHub does not have come first, whatever was reviewed: the review may be of
  // before them, which nothing here can tell.
  const unpushed = next === "push";
  const sub = [branch];
  if (unpushed) sub.push(says.title);
  else if (next === "respond") sub.push("a run waits for your answer");
  else if (next === "work") sub.push("a run is changing it");
  else if (isDraft && checksRanOn(prHub)) sub.push(REVIEW_CI_RAN);
  else if (isDraft) sub.push(next === "ready" ? "ready to start CI" : REVIEW_CI_WAITS);
  const head = hero({
    tone: unpushed ? "you" : says.tone,
    icon: isDraft ? "prDraft" : "pr",
    title: `${name} · ${unpushed ? "commits not pushed" : says.title}`,
    sub,
    busy: standing.state === "live",
  });
  head.classList.add("review-head");
  head.dataset.review = standing.state;
  if (stage?.headline) head.title = stage.headline;

  const readiness = buildPrReadiness(prHub, {
    activePipe: isPipelineActive(item.prReviewPipeline),
    lane,
    launching,
    onFixCi,
    fixIsMain: true,
    reviewHere: HERE_SAYS[standing.state] ?? null,
  });
  const fix = readiness.acts.find((act) => act.classList.contains("dock-main")) ?? null;

  // The review: what it came to, who made it and when, then what it found.
  const ofHere = standing.source === "here" || (!standing.source && Boolean(review));
  const said = ofHere ? local.label : "";
  if (standing.state !== "none" || said) {
    const tone = local.failed && ofHere ? "fail" : says.tone;
    const say = [said || REVIEW_SAYS[standing.state], reviewBy(standing, item, nowMs)];
    row("review", "shieldCheck", "Review", say.filter(Boolean).join(" · "), tone, onOpenReview);
  }

  const found = standing.source === "here" ? (review?.findings ?? []) : [];
  for (const finding of found.slice(0, FINDINGS_SHOWN)) {
    const where = finding.path ? `${finding.path}${finding.line ? `:${finding.line}` : ""}` : "";
    const line = row(
      `finding:${finding.id}`,
      "alertCircle",
      `${finding.id} · ${finding.text ?? ""}`,
      [where, finding.verdict?.word].filter(Boolean).join(" · "),
      finding.verdict?.word === "rejected" ? "rest" : "you",
    );
    line.classList.add("review-found");
    line.title = [finding.text, finding.verdict?.text].filter(Boolean).join("\n");
  }

  if (found.length > FINDINGS_SHOWN) {
    const more = found.length - FINDINGS_SHOWN;
    row("findings-more", "alertCircle", `and ${more} more`, "", "rest", onOpenReview).classList.add(
      "review-found",
    );
  }

  changesRow();
  if (prHub && onOpenPr) {
    const title = prHub.title || "Pull request";
    row("pr", isDraft ? "prDraft" : "pr", `PR #${prHub.number}`, title, "rest", onOpenPr);
  }

  // A draft's checks have not run: one line says so, not a light each with nothing in it.
  const unrun = isDraft && !readiness.ran;
  if (unrun) row("checks", "activity", "Checks", `Not run · ${REVIEW_CI_WAITS}`, "rest");

  const how =
    standing.state === "live"
      ? onOpenReview && "open"
      : onReview
        ? "start"
        : onReviewPr && prHub && "pr";
  const toFindings = standing.source === "here" ? onOpenReview : prHub && onReviewPr;
  const plan = reviewStageActs({
    next,
    standing,
    prState,
    isDraft,
    can: {
      work: Boolean(onOpenWork),
      review: Boolean(how),
      findings: Boolean(toFindings),
      pr: Boolean(prHub && onReviewPr),
      fix: Boolean(fix),
      ready: Boolean(onMarkReady),
      merge: Boolean(onMerge),
    },
  });
  const acts = plan.map(({ id, main }) => {
    if (id === "fix") return fix;
    if (id === "merge") return mainPill("Merge…", "gitMerge", onMerge, "cyan");

    if (id === "work") {
      const [label, icon, title] = WORK_SAYS[next];
      const button = mainPill(label, icon, onOpenWork, "cyan");
      button.title = title;

      return button;
    }

    if (id === "findings") {
      const label = standing.source === "here" ? "See the findings" : `Address in PR #${number}`;

      return reviewPill(label, toFindings, true, "Go to what the review found, to have it fixed");
    }

    if (id === "pr") {
      const title = "Go to the pull request, where its review waits to be posted";

      return reviewPill(`Submit in PR #${prHub.number}`, onReviewPr, true, title);
    }

    if (id === "ready") {
      const checksRan = readiness.checksRan;

      // Until the Hub reads the pull request, the thread names it: the same key, so a redraw
      // between the two clicks, the Hub's read of it among them, still asks (issue #399).
      const armKey = markReadyArmKey(prHub ?? (number && { repoPath: item.repoPath, number }));
      const run = () => onMarkReady(button);
      const button = markReadyPill({ standing, main, checksRan, armKey, run });

      return button;
    }

    const word = ["done", "stale", "open"].includes(standing.state) ? "Review again" : "Review";
    if (how === "open") {
      return reviewPill("See the review", onOpenReview, main, "Open the review that runs");
    }

    if (how === "pr") {
      const title = "Go to the pull request to start a review of it";

      return reviewPill(`${word} PR #${prHub.number}`, onReviewPr, main, title);
    }

    const title = "Review the pull request's changes with the reviewers of Settings";
    const button = reviewPill(starting ? "Starting…" : word, onReview, main, title);
    button.disabled = starting || launching;

    return button;
  });

  const [lights, ...checks] = readiness.nodes;

  return {
    nodes: [head, ...(lights && !unrun ? [lights] : []), rows, ...checks],
    acts,
    standing,
  };
}

// How many of a review's findings the Review stage lists; the rest are a click away.
const FINDINGS_SHOWN = 5;

const REVIEW_CI_WAITS = "CI starts when you mark it ready";
// Most repositories run CI on drafts: once a check ran, marking it ready starts none.
const REVIEW_CI_RAN = "its checks already ran";

// What the Review row says where the review itself gave no word for what it came to.
const REVIEW_SAYS = {
  live: "Reviewing…",
  done: "Clean",
  stale: "Of before the last commits",
  open: "Open",
  lane: "Reviewed in the lane",
};

// The Review light for a review GitHub does not know of.
const HERE_SAYS = {
  live: { label: "Reviewing…", detail: "A review of it runs here", tone: "accent" },
  done: { label: "Reviewed", detail: "A review of it is on record here", tone: "done" },
  stale: {
    label: "Review is old",
    detail: "Reviewed here before the last commits",
    tone: "attention",
  },
  open: { label: "Findings open", detail: "A review here found issues", tone: "attention" },
  lane: { label: "Lane only", detail: "Reviewed by the lane that built it", tone: "attention" },
};

// Who reviewed and when, for the Review row: the reviewers of a review made here and how long
// ago its last one started, else where the review is.
function reviewBy(standing, item, nowMs) {
  if (standing.source === "here") {
    const stages = (item.prPostFixReview ?? item.postFixReview)?.stages ?? [];
    const who = [...new Set(stages.map((each) => each.agent).filter(Boolean))].join(", ");
    const at = stages.at(-1)?.startedAt;

    return [who, at ? formatAge(at, nowMs) : ""].filter(Boolean).join(" · ");
  }

  if (standing.source === "lane") return (standing.by ?? []).join(", ");
  if (standing.source === "posted") return "posted to GitHub";
  if (standing.source === "github") return "on GitHub";
  if (standing.source === "pr") return "of the pull request, not posted";

  return "";
}

export function reviewPill(label, run, isMain, title) {
  const button = isMain
    ? mainPill(label, "shieldCheck", run, "cyan")
    : pill(label, run, { icon: "shieldCheck", key: "review" });
  button.classList.add("review-act");
  button.title = title;

  return button;
}

function filesWord(count) {
  return `${count} ${count === 1 ? "file" : "files"}`;
}

const CHECK_TONE = {
  failed: "fail",
  action: "you",
  running: "work",
  passed: "done",
  skipped: "rest",
};

const CHECK_ICON = {
  failed: "close",
  action: "alertCircle",
  running: "activity",
  passed: "check",
  skipped: "arrowRight",
};
