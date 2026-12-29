// Pure logic for the multi-repo Agentic Developer Hub (filtering, priority grouping, lane
// summaries, PR readiness signals, and hippius-mem backend labels), tested directly with
// `node --test`.

import { countText } from "./dom.js";
import { carriedEffort, effortView } from "./effort.js";
import { checkState, isFailingCheck, prNumberOf } from "./runs-overview.js";

export const PRIORITY_META = {
  P0: { id: "P0", label: "P0 · Critical", tone: "attention" },
  P1: { id: "P1", label: "P1 · High", tone: "note" },
  P2: { id: "P2", label: "P2 · Medium", tone: "accent" },
  P3: { id: "P3", label: "P3 · Low", tone: "muted" },
};

export const LANES = ["easy", "middle", "hard", "custom"];

// Parses a comma-separated labels input into a deduplicated list of trimmed label names.
export function parseIssueLabels(raw) {
  if (!raw || typeof raw !== "string") return [];

  const seen = new Set();
  const labels = [];
  for (const part of raw.split(",")) {
    const trimmed = part.trim();
    if (!trimmed) continue;

    const key = trimmed.toLowerCase();
    if (seen.has(key)) continue;

    seen.add(key);
    labels.push(trimmed);
  }

  return labels;
}

// Filters Hub items by kind ("all" | "issue" | "pullRequest"), priority ("all" | "P0".."P3"),
// and a case-insensitive search query over title, repo name, number, and labels.
export function filterHubItems(items, { kind = "all", priority = "all", query = "" } = {}) {
  const needle = query.trim().toLowerCase();
  return items.filter((item) => {
    if (kind !== "all" && item.kind !== kind) return false;
    if (priority !== "all" && item.priority !== priority) return false;
    if (!needle) return true;

    const hay = [
      item.repoName,
      `#${item.number}`,
      item.title,
      item.priorityReason,
      ...(item.labels ?? []),
    ]
      .join(" ")
      .toLowerCase();

    return hay.includes(needle);
  });
}

// Concise description of what each lane runs for an issue or pull request.
export function laneSummary(lane, kind) {
  if (lane === "custom") {
    return "Customized stage roster · pick agent & model per stage";
  }

  if (kind === "pullRequest") {
    if (lane === "easy") return "1 Fast/Standard reviewer · no extra verification pass";
    if (lane === "middle") return "Primary reviewer + independent second-opinion verifier";

    return "Architecture context + 2 Frontier audits + synthesis judge";
  }

  if (lane === "easy") return "1 agent implements directly · no review stage";
  if (lane === "middle") return "Implementer + independent peer reviewer + judge";

  return "2 Frontier models plan & judge + impl + 2 reviews + final judge";
}

// Human-readable label for a lane chip.
export function laneLabel(lane) {
  if (lane === "easy") return "Easy";
  if (lane === "hard") return "Hard";
  if (lane === "custom") return "Custom";

  return "Middle";
}

// Returns a new stage list with stage `index` updated to `{ agent, model, effort }` and
// cross-model `diverse` flags recomputed against the preceding stage. Another agent goes back to
// the job's effort. Another model keeps the level picked only when it offers it, which `reports`
// (api/agents/models, by agent) say; until they do the stage is marked `effortUnsure`, for
// `settleEfforts`.
export function applyStageOverride(stages, index, { agent, model, effort }, reports = {}) {
  const next = stages.map((st, idx) => {
    if (idx !== index) return { ...st };

    const nextAgent = agent ?? st.agent;
    const nextModel =
      agent !== undefined && agent !== st.agent
        ? (model ?? null)
        : model === undefined
          ? st.model
          : model;

    const stage = { ...st, agent: nextAgent, model: nextModel || null };
    if (nextAgent !== st.agent) return { ...stage, effort: null, effortUnsure: false };
    if (effort !== undefined) return { ...stage, effort: effort || null, effortUnsure: false };
    if (stage.model === (st.model || null)) return stage;

    const carried = carriedEffort(st.effort, effortView(reports[nextAgent], stage.model));

    return { ...stage, effort: carried.effort, effortUnsure: carried.unsure };
  });
  for (let idx = 1; idx < next.length; idx += 1) {
    const prev = next[idx - 1];
    next[idx].diverse = next[idx].agent !== prev.agent || next[idx].model !== prev.model;
  }
  return next;
}

// Summarizes hippius-mem storage backend status for the Hub sidebar and Settings.
export function memoryBackendSummary(memoryView) {
  const state = memoryView?.state;
  const backend = memoryView?.backend;
  if (!state) {
    return { kind: "unchecked", storage: "unknown", title: "hippius-mem", detail: "Checking…" };
  }

  if (state.kind === "missing") {
    return {
      kind: "absent",
      storage: "unknown",
      title: "hippius-mem",
      detail: "Not installed on PATH",
    };
  }

  if (state.kind === "unconfigured") {
    const failed = Boolean(state.problem);

    return {
      kind: failed ? "missing" : "unchecked",
      storage: "unknown",
      title: "hippius-mem",
      detail: failed ? "Doctor check failed" : "Not configured yet",
    };
  }

  if (backend?.kind === "s3") {
    const where = backend.bucket ? `Remote S3 · ${backend.bucket}` : "Remote S3 (paid)";

    return { kind: "installed", storage: "s3", title: "hippius-mem", detail: where };
  }

  if (backend?.kind === "local") {
    return {
      kind: "installed",
      storage: "local",
      title: "hippius-mem",
      detail: "Local trial vault",
    };
  }

  return { kind: "installed", storage: "unknown", title: "hippius-mem", detail: "Ready" };
}

// Formats a Unix timestamp (seconds) or ISO date string as a compact relative age.
export function formatAge(value, nowMs = Date.now()) {
  if (!value) return "";

  const ms = typeof value === "number" ? value * 1000 : Date.parse(value);
  if (Number.isNaN(ms)) return "";

  const secs = Math.max(0, Math.floor((nowMs - ms) / 1000));
  if (secs < 60) return "just now";

  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m ago`;

  const hours = Math.floor(mins / 60);
  if (hours < 48) return `${hours}h ago`;

  const days = Math.floor(hours / 24);

  return `${days}d ago`;
}

// Stable unique key for an item in the Hub priority queue.
export function itemKey(item) {
  return `${item.repoPath}::${item.kind}::${item.number}`;
}

/**
 * `hub` with each pull request in `marked` (item key to the time, in seconds, it was marked
 * ready on this page) still drawn ready: a load that started before the sync that reads it
 * back serves the snapshot from before. A mark goes once a snapshot has the item ready, or
 * once its repository was synced after the mark, whatever that sync read: turned back into a
 * draft on GitHub since, it is a draft again here, and Mark ready comes back. An item a
 * snapshot leaves out keeps its mark until then. Returns `hub` itself when nothing is marked.
 */
export function keepMarkedReady(hub, marked) {
  if (marked.size === 0 || !hub?.items) return hub;

  const syncedAt = new Map((hub.repos ?? []).map((repo) => [repo.path, repo.lastSynced ?? 0]));
  const syncedSince = (key, item) =>
    (syncedAt.get(item?.repoPath ?? repoPathOf(key)) ?? 0) > marked.get(key);
  const items = hub.items.map((it) => {
    const key = itemKey(it);
    if (!marked.has(key)) return it;

    if (!it.isDraft || syncedSince(key, it)) {
      marked.delete(key);

      return it;
    }

    return { ...it, isDraft: false };
  });
  for (const key of marked.keys()) {
    if (syncedSince(key, null)) marked.delete(key);
  }

  return { ...hub, items };
}

// The repository path of an item key (`itemKey`): what is before its last two fields.
function repoPathOf(key) {
  return key.split("::").slice(0, -2).join("::");
}

// Pure Workbench lane selection state machine (`chosenLane`, `baseLane`, `laneCustomized`,
// `baseLaneCustomized`, `customStages`, `prMode`, `prModeChosen`), kept here so `node --test` tests
// every transition directly.
// The lane choices an item starts with. A pull request that `needsFix` starts in Fix: a review
// of red checks or a merge conflict is not what it waits for.
export function initialLaneState(recommendedLane, { needsFix = false } = {}) {
  return {
    chosenLane: recommendedLane,
    baseLane: recommendedLane,
    laneCustomized: false,
    baseLaneCustomized: false,
    customStages: null,
    prMode: needsFix ? "fix" : "review",
    prModeChosen: false,
  };
}

export function selectLaneOption(state, candidate, recommendedLane, previewStages = null) {
  if (candidate === "custom") {
    const customStages =
      state.customStages ?? (previewStages ? previewStages.map((st) => ({ ...st })) : null);
    const baseLane =
      state.chosenLane !== "custom"
        ? (state.chosenLane ?? recommendedLane)
        : (state.baseLane ?? recommendedLane);
    return {
      ...state,
      chosenLane: "custom",
      baseLane,
      laneCustomized: true,
      customStages,
    };
  }
  return {
    ...state,
    chosenLane: candidate,
    baseLane: candidate,
    laneCustomized: true,
    baseLaneCustomized: true,
    customStages: null,
  };
}

export function editCustomStage(state, currentStages, index, patch, recommendedLane, reports) {
  const baseLane =
    state.chosenLane !== "custom"
      ? (state.chosenLane ?? recommendedLane ?? "middle")
      : (state.baseLane ?? recommendedLane ?? "middle");
  return {
    ...state,
    chosenLane: "custom",
    baseLane,
    laneCustomized: true,
    customStages: applyStageOverride(currentStages, index, patch, reports),
  };
}

// Follows an updated backend `recommendedLane` (e.g. after background AI evaluation completes)
// ONLY when the engineer has not manually picked a lane or customized stages.
export function syncRecommendedLane(state, recommendedLane) {
  if (state.laneCustomized || state.customStages !== null) return state;
  if (state.chosenLane === recommendedLane && state.baseLane === recommendedLane) return state;
  return {
    ...state,
    chosenLane: recommendedLane,
    baseLane: recommendedLane,
  };
}

// Follows whether pull request `item`, the one open, still needs a fix: once one is pushed,
// another is not what it waits for. Not over a mode or stages the engineer picked, and not to
// Review while GitHub works out whether it still conflicts, as it does each time its base moves.
export function syncPrMode(state, item) {
  if (state.prModeChosen || state.chosenLane === "custom") return state;

  const prMode = prQuickFixAction(item) ? "fix" : "review";
  const isUnknown = !item?.settling && item?.mergeable === "UNKNOWN";
  if (state.prMode === prMode || (prMode === "review" && isUnknown)) return state;

  return { ...state, prMode };
}

// Adopts a refreshed recommendation after an explicit Re-evaluate click while keeping `prMode`.
export function reEvaluatedLaneState(state, recommendedLane) {
  return {
    ...state,
    chosenLane: recommendedLane,
    baseLane: recommendedLane,
    laneCustomized: false,
    baseLaneCustomized: false,
    customStages: null,
  };
}

export function resetCustomLane(state, recommendedLane) {
  const target = state.baseLane ?? recommendedLane;
  const keepLocked = Boolean(state.baseLaneCustomized) || target !== recommendedLane;
  return {
    ...state,
    chosenLane: target,
    baseLane: target,
    laneCustomized: keepLocked,
    baseLaneCustomized: keepLocked,
    customStages: null,
  };
}

export function switchPrMode(state, nextMode, recommendedLane) {
  if (state.prMode === nextMode) {
    return state.prModeChosen ? state : { ...state, prModeChosen: true };
  }

  const exitingCustom = state.chosenLane === "custom";
  const nextLane = exitingCustom ? (state.baseLane ?? recommendedLane) : state.chosenLane;
  const nextBase = exitingCustom ? nextLane : (state.baseLane ?? recommendedLane);
  const keepLocked = exitingCustom
    ? Boolean(state.baseLaneCustomized) || nextLane !== recommendedLane
    : Boolean(state.laneCustomized);

  return {
    ...state,
    prMode: nextMode,
    prModeChosen: true,
    chosenLane: nextLane,
    baseLane: nextBase,
    customStages: null,
    laneCustomized: keepLocked,
    baseLaneCustomized: exitingCustom ? keepLocked : Boolean(state.baseLaneCustomized),
  };
}

// What is said of `hubItem`, which closed on GitHub while Postil works on it. A pull request that
// left the list of open ones may as well have been merged, unless its thread read which.
export function closedWords(hubItem) {
  if (hubItem.kind !== "pullRequest") return "Issue closed on GitHub";

  const ended = { merged: "Merged on GitHub", closed: "Closed on GitHub" };

  return ended[hubItem.endedAs] ?? "No longer open on GitHub";
}

// Returns the open/merged PR info attached to an issue (either linked from open PRs in the same
// repo or attached to its local Postil pipeline), or `null` when none exists.
export function openPrInfo(item) {
  if (!item || item.kind !== "issue") return null;

  if (item.linkedPr) {
    return {
      number: item.linkedPr.number,
      url: item.linkedPr.url,
      state: "open",
      isDraft: Boolean(item.linkedPr.isDraft),
    };
  }

  const pr = item.pipeline?.pullRequest;
  if (pr && pr.state !== "closed") {
    const parsed = prNumberOf(pr.url);

    return {
      number: parsed ? Number(parsed) : null,
      url: pr.url,
      state: pr.state,
      isDraft: Boolean(pr.isDraft),
    };
  }

  return null;
}

// True when an open issue already has an open/merged PR — so Implement, Plan, and automatic
// re-evaluation are all skipped for that issue.
export function issueHasOpenPr(item) {
  return openPrInfo(item) !== null;
}

// True when an open issue already has an open/merged PR (linked from open repo PRs or attached to
// its pipeline), an active pipeline, or a completed pipeline ready to open a PR — so automatic
// background/on-open re-evaluation is skipped.
export function issueHasReadyPr(item) {
  if (!item || item.kind !== "issue") return false;
  if (issueHasOpenPr(item)) return true;

  const pipe = item.pipeline;
  if (!pipe) return false;
  if (pipe.status === "running" || pipe.status === "awaitingGate") return true;

  return pipe.status === "completed" && pipe.threadState === "open";
}

const E2E_CHECK_RE =
  /(?:^|[^a-z0-9])(e2e|end[-_\s]?to[-_\s]?end|playwright|cypress|selenium|browser[-_\s]?tests?)(?=$|[^a-z0-9])/i;
const TEST_CHECK_RE =
  /(?:^|[^a-z0-9])(tests?|unit|specs?|pytest|jest|vitest|mocha|cargo[-_\s]?test|rspec|junit|mutants?)(?=$|[^a-z0-9])/i;
const LINT_CHECK_RE =
  /(?:^|[^a-z0-9])(lint|clippy|fmt|format|typecheck|oxlint|eslint|prettier|shellcheck|actionlint|zizmor|check)(?=$|[^a-z0-9])/i;

// Classifies a CI check by its job name first (so e.g. a lint job inside a "Test & Lint" workflow
// stays "lint"), falling back to its workflow name when the job name does not match a category.
export function classifyCheck(check) {
  const job = check?.name ?? "";
  if (E2E_CHECK_RE.test(job)) return "e2e";
  if (LINT_CHECK_RE.test(job)) return "lint";
  if (TEST_CHECK_RE.test(job)) return "test";

  const workflow = check?.workflowName ?? "";
  if (E2E_CHECK_RE.test(workflow)) return "e2e";
  if (TEST_CHECK_RE.test(workflow)) return "test";
  if (LINT_CHECK_RE.test(workflow)) return "lint";

  return null;
}

const RUNNING_CHECK_STATES = new Set(["PENDING", "IN_PROGRESS", "QUEUED", "REQUESTED", "EXPECTED"]);

// Buckets a CI check into "failed", "action", "running", "passed", or "skipped" for sorting and
// counts. Completed checks without a conclusion (e.g. STALE or null conclusion) fall into
// "skipped" rather than appearing perpetually running, while ACTION_REQUIRED stays surfaced, and so
// does WAITING: a deployment that starts only once someone approves it.
export function checkBucket(check) {
  if (isFailingCheck(check)) return "failed";

  const state = checkState(check);
  if (state === "ACTION_REQUIRED" || state === "WAITING") return "action";
  if (RUNNING_CHECK_STATES.has(state)) return "running";
  if (state === "SUCCESS") return "passed";

  return "skipped";
}

const QUIET_STATES = new Set(["SUCCESS", "SKIPPED", "NEUTRAL"]);

// Whether there is nothing to do about `check`: it passed, or was skipped on purpose. One that was
// cancelled is to be run again, though it neither failed nor runs.
export const isQuietCheck = (check) => QUIET_STATES.has(checkState(check));

const BUCKET_RANK = { failed: 0, action: 1, running: 2, passed: 3, skipped: 4 };

function summarizeCheckGroup(group, { emptyLabel, emptyDetail, fallbackLabel }) {
  if (group.length === 0) {
    return { label: emptyLabel, detail: emptyDetail, tone: "muted" };
  }

  const active = group.filter((c) => checkBucket(c) !== "skipped");
  if (active.length === 0) {
    return {
      label: "Skipped",
      detail: group.length === 1 ? group[0].name : `${group.length} skipped`,
      tone: "muted",
    };
  }

  const failed = active.filter((c) => checkBucket(c) === "failed");
  if (failed.length > 0) {
    return {
      label: active.length === 1 ? "Failed" : `${failed.length}/${active.length} failed`,
      detail: failed[0].name,
      tone: "failed",
    };
  }

  const action = active.filter((c) => checkBucket(c) === "action");
  if (action.length > 0) {
    return {
      label: "Action required",
      detail: action[0].name,
      tone: "attention",
    };
  }

  const running = active.filter((c) => checkBucket(c) === "running");
  if (running.length > 0) {
    return {
      label: "Running…",
      detail: running[0].name,
      tone: "attention",
    };
  }

  const skippedCount = group.length - active.length;
  const detail =
    fallbackLabel ??
    (active.length === 1 && skippedCount === 0
      ? active[0].name
      : skippedCount > 0
        ? `${active.length} passed · ${skippedCount} skipped`
        : `${active.length}/${active.length} passed`);

  return {
    label: active.length === 1 ? "Passed" : `Passed (${active.length})`,
    detail,
    tone: "done",
  };
}

// Whether any check ran on pull request `item`. Most repositories run CI on drafts, so a draft
// whose checks ran does not start its CI when it is marked ready. A skipped check did not run:
// workflows that skip drafts, as Postil's own do, report every job of a draft skipped.
export function checksRanOn(item) {
  return (item?.checks ?? []).some((check) => checkBucket(check) !== "skipped");
}

// The light of checks that are still to be told, as their pull request is settling.
const AWAITED_LIGHT = {
  label: "Waiting",
  detail: "For the checks of what was just changed",
  tone: "attention",
};

// Summarizes the four PR triage signals engineers check first (review state, failures/conflicts,
// test execution, and E2E test coverage) plus counts and failure-first sorted CI checks: none
// while `item` is settling, as those the Hub holds are of before what was just changed.
export function summarizePrReadiness(item) {
  const settling = Boolean(item?.settling);
  const held = item?.checks ?? [];
  const checks = settling ? [] : held;
  const counts = { failed: 0, action: 0, running: 0, passed: 0, skipped: 0, total: checks.length };
  for (const check of checks) {
    counts[checkBucket(check)] += 1;
  }

  const sortedChecks = [...checks].sort(
    (a, b) => BUCKET_RANK[checkBucket(a)] - BUCKET_RANK[checkBucket(b)],
  );

  // 1. Review status
  const pipe = item?.pipeline ?? null;
  const own = ownReviewOf(item)?.verdict;
  let review;
  if (own === "requestChanges") {
    review = { label: "Changes requested", detail: "Requested by you", tone: "attention" };
  } else if (item?.reviewDecision === "APPROVED") {
    review = { label: "Approved", detail: "Approved on GitHub", tone: "done" };
  } else if (item?.reviewDecision === "CHANGES_REQUESTED") {
    review = { label: "Changes requested", detail: "Requested on GitHub", tone: "attention" };
  } else if ((pipe?.status === "running" || pipe?.status === "awaitingGate") && !pipe.writablePr) {
    review = { label: "Reviewing…", detail: `${pipe.id} in progress`, tone: "accent" };
  } else if (own === "approve") {
    // Where GitHub asks for more than one approval, it is not approved yet.
    const label = item.reviewDecision === "REVIEW_REQUIRED" ? "Approved by you" : "Approved";
    review = { label, detail: "Approved by you", tone: "done" };
  } else if (pipe?.prReviewSubmitted) {
    review = { label: "Reviewed", detail: "Submitted from Postil", tone: "done", submitted: true };
  } else if (pipe?.status === "completed" && !pipe.writablePr) {
    review = { label: "Review ready", detail: `${pipe.id} ready to submit`, tone: "accent" };
  } else {
    review = {
      label: "Not reviewed",
      detail: item?.isDraft ? "Draft PR · awaiting review" : "No review yet",
      tone: "attention",
      ...needLight(item),
      // Nothing is known of a review, which one on record elsewhere may speak for.
      none: true,
    };
  }

  // 2. Failures & mergeability
  const hasConflicts = isConflictingPr(item);
  const firstFailed = sortedChecks.find((c) => checkBucket(c) === "failed");
  const firstAction = sortedChecks.find((c) => checkBucket(c) === "action");
  let failures;
  if (settling) {
    failures = AWAITED_LIGHT;
  } else if (counts.failed > 0 && hasConflicts) {
    failures = {
      label: `${counts.failed} failing`,
      detail: `Merge conflicts · ${firstFailed?.name ?? ""}`,
      tone: "failed",
    };
  } else if (counts.failed > 0) {
    failures = {
      label: `${counts.failed} failing`,
      detail:
        counts.failed === 1 ? firstFailed.name : `${firstFailed.name} +${counts.failed - 1} more`,
      tone: "failed",
    };
  } else if (hasConflicts) {
    failures = {
      label: "Conflicts",
      detail: "Merge conflicts with base branch",
      tone: "failed",
    };
  } else if (counts.action > 0) {
    failures = {
      label: counts.action === 1 ? "Action required" : `${counts.action} need action`,
      detail:
        counts.action === 1 ? firstAction.name : `${firstAction.name} +${counts.action - 1} more`,
      tone: "attention",
    };
  } else if (counts.running > 0) {
    failures = {
      label: `${counts.running} running`,
      detail: counts.passed > 0 ? `${counts.passed} passed so far` : "Checks in progress",
      tone: "attention",
    };
  } else if (mergeHold(item)?.id === "checks") {
    const { value, says } = mergeHold(item);
    failures = { label: value, detail: says, tone: "attention" };
  } else if (counts.passed > 0) {
    failures = {
      label: "All clear",
      detail:
        counts.skipped > 0
          ? `${counts.passed} passed · ${counts.skipped} skipped`
          : `${counts.passed}/${counts.total} checks passing`,
      tone: "done",
    };
  } else if (counts.total > 0) {
    failures = { label: "No failures", detail: `${counts.skipped} skipped`, tone: "muted" };
  } else {
    failures = { label: "No checks", detail: "CI has not reported yet", tone: "muted" };
  }

  // 3. Tests & 4. E2E Tests
  const lightOf = (kind, words) => {
    const awaits = settling && held.some((check) => classifyCheck(check) === kind);

    return awaits
      ? AWAITED_LIGHT
      : summarizeCheckGroup(
          sortedChecks.filter((check) => classifyCheck(check) === kind),
          words,
        );
  };
  const noTests = { emptyLabel: "Not run", emptyDetail: "No test check in CI" };
  const hasTests = held.some((check) => classifyCheck(check) === "test");
  const tests = hasTests
    ? lightOf("test", noTests)
    : lightOf("e2e", { ...noTests, fallbackLabel: "Covered by E2E checks" });
  const e2e = lightOf("e2e", { emptyLabel: "No E2E", emptyDetail: "No E2E check in CI" });

  return { review, failures, tests, e2e, counts, sortedChecks };
}

// Collects all open/merged PR numbers known to be associated with `item` (both its GitHub
// closing-keyword `linkedPr` and any non-closed PR on its local Postil pipeline).
export function issueLinkedPrNumbers(item) {
  if (!item || item.kind !== "issue") return [];

  const nums = [];
  if (item.linkedPr?.number != null) nums.push(item.linkedPr.number);
  const pipePr = item.pipeline?.pullRequest;
  if (pipePr && pipePr.state !== "closed") {
    const parsed = prNumberOf(pipePr.url);
    const num = parsed ? Number(parsed) : null;
    if (num != null && !nums.includes(num)) nums.push(num);
  }

  return nums;
}

// Groups one repository's Hub items into a connected Issue -> Open PR tree on the `all` tab
// (and flat filtered lists on the `issue` / `pullRequest` tabs).
//
// Each returned node has `{ item, children, matchedSelf }`:
// - Open PRs that close (or were opened by a local pipeline for) an open issue in the same repo
//   nest under their highest-priority matching open issue.
// - Standalone PRs stay alongside issues in the same priority-sorted list.
// - Issue groups sort by the highest priority (earliest index in `allRepoItems`) among the issue
//   and its nested PRs so urgent PRs never sink beneath a lower-priority issue.
export function buildRepoHubTree(
  allRepoItems,
  { kind = "all", priority = "all", query = "" } = {},
) {
  const items = allRepoItems ?? [];
  if (kind !== "all") {
    return filterHubItems(items, { kind, priority, query }).map((item) => ({
      item,
      children: [],
      matchedSelf: true,
    }));
  }

  const orderIndex = new Map();
  const issueByNum = new Map();
  const issuesByPrNum = new Map();
  for (const [idx, item] of items.entries()) {
    orderIndex.set(itemKey(item), idx);
    if (item.kind === "issue") {
      issueByNum.set(item.number, item);
      for (const prNum of issueLinkedPrNumbers(item)) {
        const list = issuesByPrNum.get(prNum) ?? [];
        if (!list.includes(item.number)) list.push(item.number);
        issuesByPrNum.set(prNum, list);
      }
    }
  }

  const hasFilter = priority !== "all" || query.trim() !== "";
  const matchedKeys = hasFilter
    ? new Set(filterHubItems(items, { kind: "all", priority, query }).map(itemKey))
    : null;
  const matches = (item) => (matchedKeys ? matchedKeys.has(itemKey(item)) : true);

  const childrenByIssueNum = new Map();
  const attachedPrKeys = new Set();
  for (const item of items) {
    if (item.kind !== "pullRequest") continue;

    const candidates = [];
    for (const num of item.linkedIssues ?? []) {
      if (issueByNum.has(num) && !candidates.includes(num)) candidates.push(num);
    }

    for (const num of issuesByPrNum.get(item.number) ?? []) {
      if (issueByNum.has(num) && !candidates.includes(num)) candidates.push(num);
    }

    if (candidates.length === 0) continue;

    // Attach multi-issue PRs once under their highest-priority matching open issue (preferring
    // an issue that matches the active filter over one that does not).
    candidates.sort((a, b) => {
      const issueA = issueByNum.get(a);
      const issueB = issueByNum.get(b);
      if (hasFilter) {
        const matchDiff = Number(matches(issueB)) - Number(matches(issueA));
        if (matchDiff !== 0) return matchDiff;
      }

      return orderIndex.get(itemKey(issueA)) - orderIndex.get(itemKey(issueB));
    });
    const parentNum = candidates[0];
    const children = childrenByIssueNum.get(parentNum) ?? [];
    children.push(item);
    childrenByIssueNum.set(parentNum, children);
    attachedPrKeys.add(itemKey(item));
  }

  const entries = [];
  for (const item of items) {
    if (item.kind === "pullRequest") {
      if (attachedPrKeys.has(itemKey(item))) continue;
      if (matches(item)) entries.push({ item, children: [], matchedSelf: true });
      continue;
    }

    const allChildren = childrenByIssueNum.get(item.number) ?? [];
    const visibleChildren = hasFilter ? allChildren.filter(matches) : allChildren;
    const selfMatches = matches(item);
    if (selfMatches) {
      entries.push({ item, children: visibleChildren, matchedSelf: true });
    } else if (visibleChildren.length > 0) {
      entries.push({ item, children: visibleChildren, matchedSelf: false });
    }
  }

  const groupRank = (entry) => {
    let best = entry.matchedSelf
      ? (orderIndex.get(itemKey(entry.item)) ?? Number.MAX_SAFE_INTEGER)
      : Number.MAX_SAFE_INTEGER;
    for (const child of entry.children) {
      best = Math.min(best, orderIndex.get(itemKey(child)) ?? Number.MAX_SAFE_INTEGER);
    }
    return best;
  };
  entries.sort((a, b) => groupRank(a) - groupRank(b));

  return entries;
}

// What the team row says of who wrote pull request `item`, when Postil opened it and the
// stage preview (`api/lanes/preview`) names its authors: its review prefers other agents, for
// a second opinion. Null for an issue, a fix, a custom team whose agents the engineer chose
// (`customStages`; one left as its base lane's avoids the authors too), and a pull request
// Postil did not open.
export function reviewAuthorNote(item, lane, prMode, preview, customStages = null) {
  if (item?.kind !== "pullRequest" || prMode === "fix") return null;
  if (lane === "custom" && customStages?.length) return null;

  const authors = preview?.authors ?? [];

  return authors.length
    ? `Written by ${authors.join(" and ")}; reviewed by another agent when one is on`
    : null;
}

// What an issue's evaluation says of the issue it repeats, for the line under the
// evaluation's summary: null for anything but an issue whose evaluation, of the issue as it
// is now (as the server's `eval::duplicate_of`), names another issue that is among `items`,
// the open items of the Hub, in the same repository. One that closed since is no longer said.
export function duplicateNote(item, items) {
  const evaluation = item?.aiEvaluation;
  const older = evaluation?.duplicateOf;
  if (item?.kind !== "issue" || !Number.isInteger(older) || older <= 0) return null;
  if (!item.revision || evaluation.issueRevision !== item.revision) return null;

  const open = (items ?? []).some(
    (each) => each.kind === "issue" && each.number === older && each.repoPath === item.repoPath,
  );

  return open ? `Reads as a duplicate of #${older}` : null;
}

// The name of `item`'s author: `gh` gives a bot's as its app's ("app/dependabot").
export const authorOf = (item) => (item?.author ?? "").replace(/^app\//, "");

// What the evaluation of pull request `item` tells its reviewer (src/hub/brief.rs), or null while
// there is none of the commit it is at now.
export function briefOf(item) {
  const brief = item?.brief ?? null;

  return brief?.headOid && brief.headOid === item.headOid ? brief : null;
}

// Why the last evaluation of `item` failed, in words, or "" when it did not. An answer Postil
// could not read says only that: where its text broke off is for no reader of the page, and stays
// in `item.aiEvalError`, for a tooltip.
export function evalFailureSays(item) {
  const error = item?.aiEvalError ?? "";

  return error.startsWith("invalid evaluation JSON")
    ? "The agent's answer could not be read. Evaluate it again."
    : error;
}

// What the engineer said of pull request `item` from here, an approval or a request for changes, or
// null: one of an older commit says nothing of it as it is now.
export function ownReviewOf(item) {
  const own = item?.ownReview ?? null;

  return own?.headOid && own.headOid === item.headOid ? own : null;
}

// The same of an earlier commit of it: what they said, and new commits came since. Null while it
// settles, as its head is not known then.
export function pastOwnReviewOf(item) {
  const own = item?.ownReview ?? null;
  if (item?.settling || !own?.headOid || !item.headOid) return null;

  return own.headOid === item.headOid ? null : own;
}

// Whether someone waits for the engineer's own review of pull request `item`, asked by name. A
// draft is not to be reviewed yet.
export const isReviewAsked = (item) => Boolean(item?.reviewAsked && !item.isDraft);

// Whether pull request `item` needs a review, as its evaluation found: "review", "trivial" for one
// that can be merged without, "evaluating" while that is being found out, and "unknown".
export function reviewNeed(item) {
  const brief = briefOf(item);
  if (brief) return brief.needsReview ? "review" : "trivial";

  return item?.aiEvaluating ? "evaluating" : "unknown";
}

// What the Review light says of pull request `item`, which nobody reviewed, or null for a draft
// that was not evaluated, as none is by itself.
export function needLight(item) {
  const need = reviewNeed(item);
  if (item?.isDraft && need === "unknown") return null;

  if (isReviewAsked(item)) {
    return {
      label: "Asked of you",
      detail: briefOf(item)?.reason ?? "Someone waits for your review",
      tone: need === "review" ? "failed" : "attention",
    };
  }

  return {
    review: { label: "Needed", detail: briefOf(item)?.reason, tone: "failed" },
    trivial:
      item?.reviewDecision === "REVIEW_REQUIRED"
        ? { label: "Needs approval", detail: "GitHub asks for one", tone: "attention" }
        : {
            label: item?.isDraft ? "Trivial" : "Not needed",
            detail: briefOf(item)?.reason,
            tone: "done",
          },
    evaluating: { label: "Evaluating…", detail: "Whether it needs a review", tone: "accent" },
    unknown: { label: "Not evaluated", detail: "No review yet", tone: "muted" },
  }[need];
}

// Drafts a prefilled GitHub closing comment and default close reason (`completed` vs
// `not_planned`) from an issue's AI evaluation so the engineer can review/edit before posting.
export function draftCloseIssueComment(item) {
  const ai = item?.aiEvaluation ?? null;
  const isIrrelevant = ai?.relevance === "irrelevant";
  const reason = isIrrelevant ? "not_planned" : "completed";
  const parts = [
    isIrrelevant
      ? "Closing this issue as it no longer applies to the current codebase."
      : "Closing this issue as it appears to have already been fixed in the current codebase.",
  ];
  const summary = ai?.summary?.trim();
  if (summary) parts.push(summary);
  const notes = (ai?.considerations ?? [])
    .map((note) => (typeof note === "string" ? note.trim() : ""))
    .filter(Boolean);
  if (notes.length > 0) {
    const heading = isIrrelevant ? "Details:" : "What addressed this:";
    parts.push(`${heading}\n${notes.map((note) => `- ${note}`).join("\n")}`);
  }

  parts.push(
    isIrrelevant
      ? "Please reopen if this is still needed."
      : "Please reopen if you are still seeing this issue.",
  );

  return { reason, comment: parts.join("\n\n") };
}

// Returns true when GitHub reports merge conflicts on `item`. Not while it is settling: those are
// of before Postil's push, which may have resolved them.
export function isConflictingPr(item) {
  return !item?.settling && String(item?.mergeable ?? "").toUpperCase() === "CONFLICTING";
}

// Where the commits of a thread at `tip` stand against its pull request record `pr`, of which
// `item` is the Hub's copy: "none" when GitHub has them all (none made since the last push, or
// pushed from elsewhere: GitHub's head is the tip), "push", or "outdated" when they were made on
// a head the pull request moved on from, whose push, leased on the commit last pushed
// (`Runner::push_pull_request`), git refuses. GitHub's head (`headOid`) is believed only when
// it was read after the last push was recorded (`headAsOf`, `lastPushedAt`): a pipeline records
// the head `gh` gives as it starts, which the Hub may not have read yet, and none is believed
// while Postil's own change settles. As `thread::unpushed` in Rust.
export function unpushedState(pr, tip, item) {
  const pushed = pr?.lastPushed;
  const head = item?.headOid ?? null;
  if (!pushed || !tip || tip === pushed || tip === head) return "none";

  const read = item?.settling ? null : (item?.headAsOf ?? null);
  const readSince = read !== null && read >= (pr.lastPushedAt ?? 0);

  return readSince && head && head !== pushed ? "outdated" : "push";
}

// How Hub item `pull` is merged: with a merge commit, unless its repository allows none.
export const methodOf = (pull) => pull?.mergeMethod ?? "merge";

// Checks that ended with no result: they are run again before a merge.
const NO_RESULT = new Set(["CANCELLED", "STALE"]);

// What GitHub holds a pull request back for though its checks neither fail nor run and it does
// not conflict, from the Hub's `item` of it: `{ id, value, says, waits }`, or null when it can be
// merged, or when that is not known. `value` is its light's word, `says` the headline, and
// `waits` whether GitHub or someone else goes on with it, rather than the engineer. The ids:
// "queue", "review", "behind", "checks", "changes", "auto", "blocked", "checking" and "empty",
// of one that changes no file, which GitHub would merge all the same. What
// someone must do comes before auto-merge, which waits for it without a word. `answered` is
// whether a fix pushed from here dealt with the changes asked for: then only a rule holds it.
export function mergeHold(item, { answered = false } = {}) {
  if (!item || item.isDraft || item.settling || isConflictingPr(item)) return null;

  const hold = (id, value, says, waits) => ({ id, value, says, waits });
  if (item.inMergeQueue) {
    return hold("queue", "Queued", "In GitHub's merge queue", true);
  }

  if (item.reviewDecision === "REVIEW_REQUIRED") {
    const then = item.autoMerge ? ", then GitHub merges it" : "";

    return hold("review", "Needs approval", `Needs an approving review on GitHub${then}`, true);
  }

  const verdict = item.mergeState ?? "";
  if (verdict === "BEHIND") {
    const says = "Behind its base branch: update it on GitHub before the merge";

    return hold("behind", "Behind", says, false);
  }

  const ended = (item.checks ?? []).filter((check) => NO_RESULT.has(checkState(check))).length;
  if (ended > 0 && verdict !== "CLEAN") {
    const says = `${countText(ended, "check")} ended with no result: run again on GitHub`;

    return hold("checks", "Checks to run", says, false);
  }

  // Checks that fail, run or wait for someone say so themselves, and are what a rule waits for.
  const unsettled = (item.checks ?? []).some((check) =>
    ["failed", "action", "running"].includes(checkBucket(check)),
  );
  if (verdict === "UNSTABLE" && !unsettled) {
    return hold(
      "checks",
      "Check not passing",
      "A check does not pass on GitHub: look there",
      false,
    );
  }

  if (item.reviewDecision === "CHANGES_REQUESTED" && (verdict === "BLOCKED" || !answered)) {
    return hold("changes", "Changes requested", "Changes requested on GitHub", false);
  }

  if (item.autoMerge) {
    return hold("auto", "Auto-merge", "GitHub merges it once its rules allow it", true);
  }

  if (verdict === "BLOCKED" && !unsettled) {
    return hold("blocked", "Blocked", "A branch rule on GitHub holds the merge", false);
  }

  if ([item.mergeable, verdict].some((said) => String(said ?? "").toUpperCase() === "UNKNOWN")) {
    return hold("checking", "Checking", "GitHub is checking whether it merges", true);
  }

  if (item.changedFiles === 0) {
    return hold("empty", "No changes", "Changes no file: there is nothing to merge", false);
  }

  return null;
}

// What GitHub says of merging a pull request, from the Hub's `item` of it: "conflicts", "failing",
// "action" (a check waits for someone), "running" (so does one Postil just changed count, whose
// checks are still to be told: `settling`), "unknown" while GitHub works out whether it merges,
// "empty" for one that changes no file, "held" for another reason of GitHub's (`mergeHold`),
// "clear", or null when the Hub has no copy.
export function prStanding(item) {
  if (!item) return null;
  if (item.settling) return "running";
  if (isConflictingPr(item)) return "conflicts";

  const buckets = new Set((item.checks ?? []).map(checkBucket));
  if (buckets.has("failed")) return "failing";
  if (buckets.has("action")) return "action";
  if (buckets.has("running")) return "running";

  const hold = mergeHold(item);
  if (!hold) return "clear";

  if (hold.id === "empty") return "empty";

  return hold.id === "checking" ? "unknown" : "held";
}

// Returns the one-click writable PR remediation action when a non-fork PR has merge conflicts
// and/or failing CI checks, or `null` when no fix action applies.
export function prQuickFixAction(item) {
  if (item?.kind !== "pullRequest" || item.isFork || item.settling) return null;

  const hasConflicts = isConflictingPr(item);
  const hasFailingCi = (item.checks ?? []).some(isFailingCheck);
  if (!hasConflicts && !hasFailingCi) return null;

  if (hasConflicts && hasFailingCi) {
    // The conflicts first, and they alone: the checks run again on the merged branch, and
    // fixing what still fails is the next step, offered then.
    return {
      kind: "conflicts_and_ci",
      labelBase: "Resolve Conflicts",
      resolveConflicts: true,
      extraInstructions: `Resolve the merge conflicts with the base branch and fix the failing CI checks on PR #${item.number}, then verify locally with tests and lints so the PR is ready to merge.`,
    };
  }

  if (hasConflicts) {
    return {
      kind: "conflicts",
      labelBase: "Resolve Conflicts",
      resolveConflicts: true,
      extraInstructions: `Resolve the merge conflicts between PR #${item.number} and its base branch, and verify locally with tests and lints so the PR is ready to merge.`,
    };
  }

  return {
    kind: "ci",
    labelBase: "Fix Failing CI",
    resolveConflicts: false,
    extraInstructions: `Fix the failing CI checks on PR #${item.number}, and verify locally with tests and lints so the PR is ready to merge.`,
  };
}

// The request that resolves the merge conflicts of the Hub's pull request `item`. Its `action`
// sends it to the route that asks the thread already holding the pull request, or starts one
// run of one stage when none does (`laneRoute`): never the stages of `lane`, which only says
// whose implementing agent that one stage takes.
export function conflictRequest(item, lane) {
  return {
    action: "resolveConflicts",
    repoPath: item.repoPath,
    lane: lane === "custom" ? "easy" : lane,
    kind: "pullRequest",
    number: item.number,
    title: item.title,
    body: item.body ?? "",
    url: item.url ?? "",
    labels: item.labels ?? [],
    baseBranch: item.baseRef ?? null,
    headBranch: item.headRef ?? null,
    headOid: item.headOid ?? null,
    memories: item.memories ?? [],
    writablePr: true,
    resolveConflicts: true,
    isDraft: Boolean(item.isDraft),
  };
}

// Where a lane request goes, and the body it is sent with: a lane's start, unless its `action`
// names another route. The `action` is the page's own and never sent.
export function laneRoute(payload) {
  const { action, ...body } = payload;
  const path = action === "resolveConflicts" ? "api/lane/resolve-conflicts" : "api/lane/start";
  return { path, body };
}

// `route` addressed to the repository at `repoPath` (`?repo=`, `watched_runner` in
// src/site/projects.rs):
// the server acts in that repository's runner, open or in the background, so the open project
// stays as it is (issues #301, #302). A run is addressed by its repository and its id
// together: ids are each runner's own, and the same one names other runs elsewhere. Without
// `repoPath`, the route as it is: the open project's.
export function repoRoute(route, repoPath) {
  if (!repoPath) return route;
  const joiner = route.includes("?") ? "&" : "?";
  return `${route}${joiner}repo=${encodeURIComponent(repoPath)}`;
}

// Whether `a` and `b` are the path of one repository: macOS names a folder with `/private` before
// it or without (`/var`, `/private/var`), as `Repo::open` may.
export function sameRepoPath(a, b) {
  if (!a || !b) return false;

  const plain = (path) => path.replace(/^\/private(?=\/)/, "").replace(/\/+$/, "");

  return a === b || plain(a) === plain(b);
}

// The name of the repository at `path`: its last part.
export function repoNameOf(path) {
  return (
    String(path ?? "")
      .split("/")
      .filter(Boolean)
      .pop() ?? ""
  );
}

// What the confirmation says of lane `lane` started for item `number`: in the open project,
// "Started Easy lane for #7"; in another repository's background runner (`repoName`), the same
// with that repository and where it runs, "Started Easy lane for api #7 in the background". One
// form for both, the lane named as the lane picker names it (#341).
export function startedLaneSays(lane, number, repoName = "") {
  const where = repoName ? `${repoName} #${number}` : `#${number}`;
  const after = repoName ? " in the background" : "";
  return `Started ${laneLabel(lane)} lane for ${where}${after}`;
}

// What the confirmation says of work started in another repository's background runner
// (issue #301), from the request's `body`, the route's `path` and the server's `answer`.
export function backgroundStartSays(path, body, answer, repoName) {
  const where = repoName ? `${repoName} #${body.number}` : `#${body.number}`;
  if (path === "api/lane/resolve-conflicts") {
    return `Merging the base branch into ${where} in the background`;
  }

  if (path === "api/lane/retry") return `Retrying ${answer?.id ?? body.pipeline} in ${repoName}`;

  return startedLaneSays(answer?.lane ?? body.lane, body.number, repoName);
}

// What the page says once it switched to the repository `repoName` to show pipeline or thread
// `target` of it, as Open Pipeline on another repository's item does: never silently (#364).
export function switchedToShowSays(repoName, target) {
  return `Switched to ${repoName} to show ${target}`;
}

// Where work started in the background goes on, to open with Open: a start's or a retry's
// pipeline (`{ pipelineId }`), a conflict resolution's thread when that thread was asked
// (`{ threadId }`, a thread's id and no pipeline's), or the pipeline of its one stage; or null.
export function startedWorkOf(path, answer) {
  if (path === "api/lane/resolve-conflicts") {
    const threadId = answer?.followUp?.thread ?? null;
    if (threadId) return { pipelineId: null, threadId };

    const pipelineId = answer?.pipeline?.id ?? null;

    return pipelineId ? { pipelineId, threadId: null } : null;
  }
  return answer?.id ? { pipelineId: answer.id, threadId: null } : null;
}

// "1 file", "3 files".
export function filesLabel(count) {
  return count === 1 ? "1 file" : `${count} files`;
}
