// The Review stage of an item: how ready its pull request is, and what its review came to.

import { hero, lamps, pill, mainPill } from "./cockpit-parts.js";
import { checkLog } from "./check-log.js";
import { el, plainButton, webUrl } from "./dom.js";
import { plainTitle } from "./line-model.js";
import { uiIcon } from "./ui-icons.js";
import { written } from "./unseen.js";
import {
  checkBucket,
  checksRanOn,
  filesLabel,
  formatAge,
  isConflictingPr,
  isQuietCheck,
  isReviewAsked,
  laneLabel,
  needLight,
  prQuickFixAction,
  reviewNeed,
  summarizePrReadiness,
} from "./hub.js";
import { isPipelineActive, prNumberOf } from "./runs-overview.js";
import { isLive } from "./run.js";
import { summarizePostFixReview } from "./review-standing.js";
import { openFirst } from "./runs-view-findings.js";
import { effectiveStagePr, NO_REVIEW } from "./hub-stages.js";
import { saysOf, markReadyPill, markReadyArmKey } from "./mark-ready.js";

// From how many checks with nothing to do about them on they are one row, opened at a click: what
// is wrong, and what the pull request is about, are not to be looked for under them.
const QUIET_CHECKS_FOLDED = 4;
// The pull requests whose quiet checks were opened, as `repoPath` and number.
const openedChecks = new Set();

// How ready pull request `prItem` is: `lights`, one each for its review, checks, tests and E2E
// tests; `checks`, a row per check (one for the many that passed) and why CI failed; and `ran`,
// whether there is anything of its checks to say, those it waits for included. `reviewHere` is
// what the Review light says where GitHub and the pull request's own pipeline know of no review,
// and one is on record here (`reviewLightHere`).
function readinessOf(prItem, reviewHere = null) {
  const readiness = summarizePrReadiness(prItem);
  const { none, submitted } = readiness.review;
  if (reviewHere && (none || submitted)) readiness.review = reviewHere;
  const lamp = (label, icon, { label: value, detail, tone }) => ({
    label,
    icon,
    value,
    tone,
    title: [value, detail].filter(Boolean).join(", "),
  });
  // Each icon names the thing alone: a check mark would say that failed tests passed, and sparkles
  // are what Postil suggests.
  const lights = lamps([
    lamp("Review", "shieldCheck", readiness.review),
    lamp("Checks", "activity", readiness.failures),
    lamp("Tests", "flask", readiness.tests),
    lamp("E2E", "route", readiness.e2e),
  ]);

  const { sortedChecks } = readiness;
  const rowsOf = (check) => {
    const bucket = checkBucket(check);
    const log = bucket === "failed" ? checkLog(prItem, check) : null;
    const url = webUrl(check.detailsUrl);
    const row = checkRow(bucket, check.name, check.workflowName, url, log?.button);

    return log ? [row, log.box] : [row];
  };
  const quiet = sortedChecks.filter(isQuietCheck);
  const isFolded = quiet.length >= QUIET_CHECKS_FOLDED;
  const shown = isFolded ? sortedChecks.filter((check) => !isQuietCheck(check)) : sortedChecks;
  const rows = shown.flatMap(rowsOf);
  if (isFolded) rows.push(quietChecks(prItem, quiet, quiet.flatMap(rowsOf)));
  if (isConflictingPr(prItem)) {
    rows.unshift(checkRow("failed", "Merge conflicts", "with the base branch"));
  }

  const checks = [];
  if (rows.length > 0) {
    const card = el("div", "row-card check-rows");
    card.append(...rows);
    checks.push(card);
  }

  if (prItem.ciFailureExcerpt && !prItem.settling) {
    checks.push(el("pre", "hub-ci-excerpt", prItem.ciFailureExcerpt));
  }

  const awaits = Boolean(prItem.settling && prItem.checks?.length);

  return { lights, checks, ran: rows.length > 0 || awaits };
}

// The `rows` of the `checks` of `prItem` with nothing to do about them, under one that counts them.
function quietChecks(prItem, checks, rows) {
  const passed = checks.filter((check) => checkBucket(check) === "passed").length;
  const skipped = checks.length - passed;
  const says = [passed && `${passed} passed`, skipped && `${skipped} skipped`];
  const key = `${prItem.repoPath}\n${prItem.number}`;
  const bucket = passed > 0 ? "passed" : "skipped";
  const head = el("summary", `row-line tone-${CHECK_TONE[bucket]}`);
  head.dataset.focusKey = "quiet-checks";
  head.append(
    uiIcon(CHECK_ICON[bucket]),
    el("span", "row-name", says.filter(Boolean).join(", ")),
    uiIcon("chevronDown", "check-chevron"),
  );

  const fold = el("details", "check-quiet");
  fold.open = openedChecks.has(key);
  fold.append(head, ...rows);
  fold.addEventListener("toggle", () => {
    if (fold.open) openedChecks.add(key);
    else openedChecks.delete(key);
  });

  return fold;
}

// One check, how it stands (`bucket`, hub.js `checkBucket`), and the ways to its log: `logButton`,
// which shows it here, and its address on GitHub.
function checkRow(bucket, name, detail, logUrl = null, logButton = null) {
  const line = el("div", `row-line tone-${CHECK_TONE[bucket]}`);
  line.title = [name, detail, bucket].filter(Boolean).join(" · ");
  const end = el("span", "row-end");
  if (logButton) end.append(logButton);
  if (logUrl) {
    const log = el("a", "icon-button");
    log.href = logUrl;
    log.rel = "noopener noreferrer";
    log.title = "Open the log on GitHub";
    log.setAttribute("aria-label", `Open the log of ${name}`);
    log.append(uiIcon("externalLink"));
    end.append(log);
  }

  line.append(uiIcon(CHECK_ICON[bucket]), el("span", "row-name", name), end);

  return line;
}

// The quick fix of what is red on `prItem` (`prQuickFixAction`), or null with nothing to fix or
// a pipeline of it under way. `isMain`: named in full, as the dock's main action.
function fixPill(prItem, { activePipe, lane, launching, onFixCi }, isMain = false) {
  const action = !activePipe && onFixCi ? prQuickFixAction(prItem) : null;
  if (!action) return null;

  const ciLane = lane === "custom" ? "easy" : lane;
  const run = () => onFixCi(prItem, ciLane, action);
  const fix = isMain
    ? mainPill(launching ? "Starting…" : action.labelBase, "bolt", run, "run")
    : pill("Fix", run, { icon: "bolt", key: "fix-ci" });
  fix.disabled = launching;
  fix.title = `${action.labelBase} in ${laneLabel(ciLane)} Lane`;
  if (action.resolveConflicts) {
    const then =
      action.kind === "conflicts_and_ci" ? ". Fixing the failing checks is the next step" : "";
    fix.title = `Postil merges the base branch, and the pull request's own agent resolves the conflicts${then}`;
  }

  return fix;
}

// A pull request's readiness, with its quick fix and Mark ready; nothing for an issue.
// `standing` is where its review stands, `reviewed` whether that needs no other, and `next` what
// its Review stage waits for (`reviewStageOf`): Mark ready leads only when that is next, and asks
// once more unless the review is done.
export function buildPrReadiness(
  prItem,
  {
    activePipe = false,
    lane = "easy",
    launching = false,
    onFixCi,
    onMarkReady,
    standing = null,
    reviewed = false,
    next = null,
  },
) {
  if (prItem?.kind !== "pullRequest") return { nodes: [], acts: [] };

  const { lights, checks } = readinessOf(prItem, reviewLightHere(prItem, standing, reviewed));
  const acts = [];
  const fix = fixPill(prItem, { activePipe, lane, launching, onFixCi });
  if (fix) acts.push(fix);

  if (prItem.isDraft && onMarkReady) {
    const ready = markReadyPill({
      standing,
      main: next === "ready",
      checksRan: checksRanOn(prItem),
      armKey: markReadyArmKey(prItem),
      run: () => onMarkReady(prItem, ready),
    });
    acts.push(ready);
  }

  return { nodes: [lights, ...checks], acts };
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
  let wanted = next in STAGE_LEADS ? STAGE_LEADS[next] : "review";
  if (next === "wait" && standing.state !== "live") wanted = null;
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
  hold: null,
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
export function buildReviewStage(item, stage, can = {}) {
  const prHub = item.linkedPrItem ?? null;
  const pr = effectiveStagePr(item, item.pipeline);
  const about = {
    prHub,
    number: prHub?.number ?? prNumberOf(pr?.url),
    // A thread's pull request whose state is not known yet counts as a draft.
    isDraft: prHub ? Boolean(prHub.isDraft) : Boolean(pr) && pr.isDraft !== false,
    branch: prHub?.headRef
      ? written(`${prHub.headRef} → ${prHub.baseRef || "main"}`)
      : (item.thread?.branch ?? null),
    review: item.prPostFixReview ?? item.postFixReview ?? null,
    standing: stage?.review ?? NO_REVIEW,
    next: stage?.next ?? null,
  };
  const prState = stage?.prState ?? "open";
  const rows = el("div", "review-rows");
  if (prState !== "open") {
    rows.append(...changesRows(prHub, can.onChanges));

    return {
      nodes: [closedHead(about, prState), ...(rows.children.length ? [rows] : [])],
      acts: [],
    };
  }

  const { standing, isDraft } = about;
  const readiness =
    prHub?.kind === "pullRequest"
      ? readinessOf(prHub, reviewLightHere(prHub, standing, stage?.reviewed))
      : null;
  // A draft's checks have not run: one line says so, not a light each with nothing in it.
  const unrun = isDraft && !readiness?.ran;
  rows.append(
    ...reviewRows(item, about, can),
    ...findingRows(about, can.onOpenReview),
    ...changesRows(prHub, can.onChanges),
  );
  if (prHub && can.onOpenPr) {
    const title = plainTitle(prHub.title) || "Pull request";
    const icon = isDraft ? "prDraft" : "pr";
    rows.append(reviewRow("pr", icon, `PR #${prHub.number}`, title, "rest", can.onOpenPr));
  }

  if (unrun) {
    rows.append(reviewRow("checks", "activity", "Checks", `Not run · ${REVIEW_CI_WAITS}`, "rest"));
  }

  return {
    nodes: [
      openHead(about, stage),
      ...(readiness && !unrun ? [readiness.lights] : []),
      rows,
      ...(readiness?.checks ?? []),
    ],
    acts: reviewActs(item, about, can),
  };
}

// The head of the Review stage of a pull request that is merged or closed (`prState`).
function closedHead({ number, branch }, prState) {
  const merged = prState === "merged";
  const head = hero({
    tone: merged ? "done" : "rest",
    icon: merged ? "gitMerge" : "pr",
    title: `PR${number ? ` #${number}` : ""} · ${prState}`,
    sub: [branch, merged ? "nothing is left to review" : "closed on GitHub without a merge"],
  });
  head.classList.add("review-head");
  head.dataset.review = prState;

  return head;
}

// The head of the Review stage of an open pull request: where its review stands. Commits GitHub
// does not have come first, whatever was reviewed: the review may be of before them, which
// nothing here can tell.
function openHead({ prHub, number, isDraft, branch, standing, next }, stage) {
  const says = saysOf(standing);
  const unpushed = next === "push";
  let also = null;
  if (unpushed) also = says.title;
  else if (next === "respond") also = "a run waits for your answer";
  else if (next === "work") also = "a run is changing it";
  else if (isDraft && checksRanOn(prHub)) also = REVIEW_CI_RAN;
  else if (isDraft) also = next === "ready" ? "ready to start CI" : REVIEW_CI_WAITS;

  const name = `${isDraft ? "Draft PR" : "PR"}${number ? ` #${number}` : ""}`;
  const head = hero({
    tone: unpushed ? "you" : says.tone,
    icon: isDraft ? "prDraft" : "pr",
    title: `${name} · ${unpushed ? "commits not pushed" : says.title}`,
    sub: [branch, also],
    busy: standing.state === "live",
  });
  head.classList.add("review-head");
  head.dataset.review = standing.state;
  if (stage?.headline) head.title = stage.headline;

  return head;
}

// A row of the Review stage. One that leads somewhere (`run`) is a button and looks like one;
// one that only says is neither.
function reviewRow(key, icon, label, say, tone, run = null) {
  const line = run ? plainButton("sheet-row is-link") : el("div", "sheet-row");
  line.classList.add(`tone-${tone}`);
  if (run) {
    line.addEventListener("click", run);
    line.dataset.focusKey = `review-row:${key}`;
  }

  line.dataset.row = key;
  line.append(uiIcon(icon), el("span", "sheet-row-text", label), el("span", "sheet-row-say", say));

  return line;
}

// The review: what it came to, who made it and when. Empty when none is on record.
function reviewRows(item, { review, standing }, { onOpenReview, nowMs = Date.now() }) {
  const local = summarizePostFixReview(review);
  const ofHere = standing.source === "here" || (!standing.source && Boolean(review));
  const said = ofHere ? local.label : "";
  if (standing.state === "none" && !said) return [];

  const tone = local.failed && ofHere ? "fail" : saysOf(standing).tone;
  const say = [said || REVIEW_SAYS[standing.state], reviewBy(standing, item, nowMs)];

  return [
    reviewRow(
      "review",
      "shieldCheck",
      "Review",
      say.filter(Boolean).join(" · "),
      tone,
      onOpenReview,
    ),
  ];
}

// What a review made here found, a row each, the first of them: what is open before the rest.
function findingRows({ review, standing }, onOpenReview) {
  const live = Boolean(review?.stages?.some(isLive));
  const found = openFirst(standing.source === "here" ? (review?.findings ?? []) : [], live);
  const rows = found.slice(0, FINDINGS_SHOWN).map(({ id, text, path, line, verdict }) => {
    const where = path ? `${path}${line ? `:${line}` : ""}` : "";
    const row = reviewRow(
      `finding:${id}`,
      "alertCircle",
      `${id} · ${text ?? ""}`,
      [where, verdict?.word].filter(Boolean).join(" · "),
      { accepted: "done", rejected: "rest" }[verdict?.word] ?? "you",
    );
    row.title = [text, verdict?.text].filter(Boolean).join("\n");

    return row;
  });

  const more = found.length - FINDINGS_SHOWN;
  if (more > 0) {
    rows.push(
      reviewRow("findings-more", "alertCircle", `and ${more} more`, "", "rest", onOpenReview),
    );
  }

  for (const row of rows) row.classList.add("review-found");

  return rows;
}

// The changes and their size. Empty when nothing is known of them.
function changesRows(prHub, onChanges) {
  if (!onChanges && !prHub) return [];

  const size = prHub
    ? `+${prHub.additions ?? 0} −${prHub.deletions ?? 0} · ${filesLabel(prHub.changedFiles ?? 0)}`
    : "Open the diff";

  return [reviewRow("changes", "diff", "Changes", size, "rest", onChanges)];
}

// The dock's actions of the Review stage of an open pull request (`reviewStageActs`).
function reviewActs(item, { prHub, number, isDraft, standing, next }, can) {
  const { lane = "easy", launching = false, starting = false } = can;
  const { onReview, onOpenReview, onOpenWork, onMarkReady, onMerge } = can;
  const onReviewPr = prHub ? can.onReviewPr : null;
  const ofHere = standing.source === "here";
  const activePipe = isPipelineActive(item.prReviewPipeline);
  const fix = fixPill(prHub, { activePipe, lane, launching, onFixCi: can.onFixCi }, true);

  // The way to the review: the one that runs, a new one here, or the pull request's own item.
  let toReview = null;
  if (standing.state === "live") toReview = onOpenReview && "open";
  else if (onReview) toReview = "start";
  else if (onReviewPr) toReview = "pr";

  const toFindings = ofHere ? onOpenReview : onReviewPr;
  const plan = reviewStageActs({
    next,
    standing,
    isDraft,
    can: {
      work: Boolean(onOpenWork),
      review: Boolean(toReview),
      findings: Boolean(toFindings),
      pr: Boolean(onReviewPr),
      fix: Boolean(fix),
      ready: Boolean(onMarkReady),
      merge: Boolean(onMerge),
    },
  });

  const reviewAct = (main) => {
    if (toReview === "open") {
      return reviewPill("See the review", onOpenReview, main, "Open the review that runs");
    }

    const word = ["done", "stale", "open"].includes(standing.state) ? "Review again" : "Review";
    if (toReview === "pr") {
      const title = "Go to the pull request to start a review of it";

      return reviewPill(`${word} PR #${number}`, onReviewPr, main, title);
    }

    const title = "Review the pull request's changes with the reviewers of Settings";
    const button = reviewPill(starting ? "Starting…" : word, onReview, main, title);
    button.disabled = starting || launching;

    return button;
  };

  const readyAct = (main) => {
    // Until the Hub reads the pull request, the thread names it: the same key, so a redraw
    // between the two clicks, the Hub's read of it among them, still asks (issue #399).
    const armKey = markReadyArmKey(prHub ?? (number && { repoPath: item.repoPath, number }));
    const run = () => onMarkReady(button);
    const button = markReadyPill({ standing, main, checksRan: checksRanOn(prHub), armKey, run });

    return button;
  };

  const workAct = () => {
    const [label, icon, title] = WORK_SAYS[next];
    const button = mainPill(label, icon, onOpenWork, "run");
    button.title = title;

    return button;
  };

  const draw = {
    fix: () => fix,
    merge: () => mainPill("Merge…", "gitMerge", onMerge, "code"),
    work: workAct,
    findings: () =>
      reviewPill(
        ofHere ? "See the findings" : `Address in PR #${number}`,
        toFindings,
        true,
        "Go to what the review found, to have it fixed",
      ),
    pr: () =>
      reviewPill(
        `Submit in PR #${number}`,
        onReviewPr,
        true,
        "Go to the pull request, where its review waits to be posted",
      ),
    ready: readyAct,
    review: reviewAct,
  };

  return plan.map(({ id, main }) => draw[id](main));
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
// What the Review light of pull request `prItem` says of the reviews on record here, `{ label,
// detail, tone }`: null when none is. One of older work leaves it to who asks for the engineer's
// review, or to the evaluation, there or under way, to say whether it needs another.
export function reviewLightHere(prItem, standing, reviewed = false) {
  if (reviewed) return HERE_SAYS.done;

  const state = standing?.state;
  if (standing?.why === "unpushed") return HERE_SAYS.unpushed;

  const isPast = state === "stale" || state === "lane";
  const isAwaited = isReviewAsked(prItem) || reviewNeed(prItem) !== "unknown";
  if (isPast && isAwaited) return needLight(prItem);

  if (state === "stale" && standing.source === "you") {
    return { ...HERE_SAYS.stale, detail: "You reviewed it before the last commits" };
  }

  return HERE_SAYS[state] ?? null;
}

const HERE_SAYS = {
  live: { label: "Reviewing…", detail: "A review of it runs here", tone: "accent" },
  done: { label: "Reviewed", detail: "A review of it is on record here", tone: "done" },
  stale: {
    label: "Review is old",
    detail: "Reviewed here before the last commits",
    tone: "attention",
  },
  unpushed: {
    label: "Fixes not pushed",
    detail: "What a review here fixed is not on GitHub",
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
  if (standing.source === "you") return "by you";
  if (standing.source === "pr") return "of the pull request, not posted";

  return "";
}

export function reviewPill(label, run, isMain, title) {
  const button = isMain
    ? mainPill(label, "shieldCheck", run, "review")
    : pill(label, run, { icon: "shieldCheck", key: "review" });
  button.classList.add("review-act");
  button.title = title;

  return button;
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
