// Pure unified Hub data model joining GitHub Issues & PRs (`api/hub`), local pipelines
// (`api/pipelines`), worktree threads (`api/thread`), live/recent runs (`api/runs`), Planning
// Mode sessions (`api/plans`), and open margin notes (`api/notes`) into one canonical item
// model powering the Left Bar, Middle Timeline, and Right Action Workbench.
// Kept completely free of DOM globals so `node --test` tests every join and filter directly.

import { buildRepoHubTree, unpushedState } from "./hub.js";
import { selectedUnpublishedSubIssues } from "./plan-helpers.js";
import { isLive, waitsToSend } from "./run.js";
import { isPipelineActive, prNumberOf } from "./runs-overview.js";
import { reviewOf } from "./run-review.js";
import { buildItemTimeline } from "./timeline-model.js";
import { mergesElsewhere } from "./pipeline-rules.js";

export { mergesElsewhere };

const MAX_CHAIN_NODES = 256;

// How long after a plan's last change GitHub's list may still lack the issue it became.
const PUBLISHED_GRACE_SECS = 60;
// The most issues one read of a repository gives (src/github.rs, `LIST_LIMIT`).
const ISSUES_READ = 100;

// The id of the Hub's item that is GitHub's `item`, an issue or a pull request.
export function hubItemId({ kind, repoPath, number }) {
  return unifiedItemId(kind === "pullRequest" ? "pr" : "issue", repoPath, number);
}

// Canonical stable ID for every selectable item in the Unified Hub Left Bar.
export function unifiedItemId(kind, ...parts) {
  switch (kind) {
    case "issue":
      return `issue:${parts[0]}::${parts[1]}`;
    case "pr":
      return `pr:${parts[0]}::${parts[1]}`;
    case "plan":
      return `plan:${parts[0]}`;
    case "thread":
      return `thread:${parts[0]}`;
    case "open-notes":
      return "open-notes";
    default:
      return `${kind}:${parts.join("::")}`;
  }
}

function repoBaseName(path) {
  if (!path) return "";

  const trimmed = String(path).replace(/\/+$/, "");
  const slash = trimmed.lastIndexOf("/");

  return slash >= 0 ? trimmed.slice(slash + 1) : trimmed;
}

function runNumber(id) {
  const n = Number(/^R(\d+)$/.exec(id ?? "")?.[1]);
  return Number.isFinite(n) ? n : 0;
}

// Normalizes `RunView` (`followUp.of`) and `RunIndexEntry` (`followUpOf`).
function followUpParentOf(run) {
  return run?.followUp?.of ?? run?.followUpOf ?? null;
}

// Normalizes `RunView` (`review.of`) and `RunIndexEntry` (`reviewOf`).
function reviewTargetOf(run) {
  return run?.review?.of ?? run?.reviewOf ?? null;
}

// BFS over branched follow-up chains (`childrenByParent: Map<id, Run[]>`) so sibling retries and
// multi-stage follow-up branches are all captured cleanly.
function collectPipelineRunIds(pipeline, childrenByParent) {
  const ids = new Set();
  if (!pipeline) return ids;

  const queue = [];
  const enqueue = (id) => {
    if (id && !ids.has(id)) {
      ids.add(id);
      queue.push(id);
    }
  };
  enqueue(pipeline.id);
  enqueue(pipeline.implementRunId);
  enqueue(pipeline.activeRunId);
  for (const st of pipeline.stages ?? []) enqueue(st.runId);
  for (const hist of pipeline.historyRunIds ?? []) enqueue(hist);

  let steps = 0;
  while (queue.length > 0 && steps < MAX_CHAIN_NODES) {
    const cur = queue.shift();
    steps += 1;
    for (const child of childrenByParent.get(cur) ?? []) {
      enqueue(child.id);
    }
  }

  return ids;
}

// Picks the most relevant read-only PR review alongside a newer writable Fix PR: prefers the
// newest submitted review (so an older failed review never hides a posted review), else the
// newest read-only review by creation time.
function pickLatestReadOnlyPrReview(list) {
  const readOnly = (list ?? []).filter((p) => !p.writablePr);
  if (readOnly.length === 0) return null;

  const submitted = readOnly.filter((p) => Boolean(p.prReviewSubmitted));
  if (submitted.length > 0) {
    return [...submitted].sort(
      (a, b) =>
        (b.prReviewSubmitted?.submittedAt ?? 0) - (a.prReviewSubmitted?.submittedAt ?? 0) ||
        (b.createdAt ?? 0) - (a.createdAt ?? 0),
    )[0];
  }

  return [...readOnly].sort((a, b) => (b.createdAt ?? 0) - (a.createdAt ?? 0))[0];
}

// The work of another pipeline of the same pull request that GitHub does not have: of `list`,
// the pull request's pipelines, the newest that may write, is not `shown` (the one the item
// stands for, whose own thread the item already reads) and is not at work, whose thread holds
// commits GitHub lacks (`unpushedState`, of `item`, the Hub's copy of the pull request).
// `{ pipelineId, threadId, agent, outdated }`, or null. A review started after a fix takes the
// fix's place on the item, and the fix's commits would otherwise wait where nothing says so.
// `outdated` when they were made on a head the pull request moved on from: their push would be
// refused, so a fix that may still be pushed is told of before a newer one that is out of date.
export function unpushedFixOf(list, threads, shown = null, item = null) {
  const waiting = (list ?? [])
    .filter((pipe) => pipe.writablePr && pipe.id !== shown?.id && !isPipelineActive(pipe))
    .map((pipe) => {
      const thread = threads?.[pipe.id] ?? null;
      const pr = thread?.pullRequest ?? null;
      const open = thread && thread.state !== "discarded" && pr?.state === "open";

      return { pipe, state: open ? unpushedState(pr, thread.tip, item) : "none" };
    })
    .filter(({ state }) => state !== "none")
    .map(({ pipe, state }) => ({ pipe, outdated: state === "outdated" }))
    .toSorted(
      (a, b) =>
        Number(a.outdated) - Number(b.outdated) ||
        (b.pipe.createdAt ?? 0) - (a.pipe.createdAt ?? 0),
    );
  if (waiting.length === 0) return null;

  const { pipe, outdated } = waiting[0];
  const agent = (pipe.stages ?? []).findLast((stage) => !stage.readOnly && stage.agent)?.agent;

  return { pipelineId: pipe.id, threadId: pipe.id, agent: agent ?? "", outdated };
}

// Picks the best matching pipeline for a Hub item (active > awaitingGate/needsDecision > newest).
function pickBestPipeline(list) {
  if (!list || list.length === 0) return null;
  const rank = (p) => {
    if (isPipelineActive(p)) return 3;
    if (p.status === "awaitingGate" || p.status === "needsDecision") return 2;
    return 0;
  };
  return [...list].sort((a, b) => rank(b) - rank(a) || (b.createdAt ?? 0) - (a.createdAt ?? 0))[0];
}

// Safely resolves the latest peer review for thread root `rootId` across both full `RunView`
// entries (via `reviewOf`) and `RunIndexEntry` summaries (which omit `.entries`).
function resolveThreadReview(rootId, fullRuns, allRuns) {
  if (!rootId) return null;

  const fullReview = reviewOf(rootId, fullRuns);
  if (fullReview) return fullReview;

  const indexStages = allRuns
    .filter((r) => reviewTargetOf(r) === rootId)
    .sort((a, b) => runNumber(a.id) - runNumber(b.id));
  if (indexStages.length === 0) return null;

  const live = indexStages.some((s) => isLive(s));
  const stopped = indexStages.some(
    (s) => (!isLive(s) && s.status !== "ended") || (s.endReason && s.endReason !== "end_turn"),
  );

  return {
    stages: indexStages,
    live,
    stopped,
    findings: [],
    findingsCount: 0,
  };
}

// Picks the newest live run (or newest overall run) among `pipeline`'s run IDs and resolves any
// post-fix peer review attached to `pipeline.id` (Rust always sets `review.of` to thread root).
function resolvePipelineRuns(pipeline, runById, childrenByParent, fullRuns, allRuns) {
  if (!pipeline) {
    return { liveRun: null, latestRun: null, postFixReview: null, ownedIds: new Set(), workAt: 0 };
  }

  const ownedIds = collectPipelineRunIds(pipeline, childrenByParent);

  // The number of the last run that could change the work: none of a pipeline that only
  // reads, of a stage that only reads, or of a review. A review before it is of older work.
  const changes = pipeline.kind === "issue" || Boolean(pipeline.writablePr);
  const readers = new Set(
    (pipeline.stages ?? []).filter((st) => st.readOnly).map((st) => st.runId),
  );
  let workAt = 0;
  let liveRun = null;
  let latestRun = null;
  for (const id of ownedIds) {
    const run = runById.get(id);
    if (!run) continue;

    if (changes && !reviewTargetOf(run) && !run.readOnly && !readers.has(id)) {
      workAt = Math.max(workAt, runNumber(run.id));
    }

    if (!latestRun || runNumber(run.id) > runNumber(latestRun.id)) latestRun = run;
    if (isLive(run) && (!liveRun || runNumber(run.id) > runNumber(liveRun.id))) liveRun = run;
  }

  const postFixReview = resolveThreadReview(pipeline.id, fullRuns, allRuns);
  if (!liveRun && postFixReview?.stages?.length) {
    liveRun = postFixReview.stages.find((stage) => isLive(stage)) ?? null;
  }

  return { liveRun, latestRun, postFixReview, ownedIds, workAt };
}

// The run of another repository's pipeline that waits for the engineer's answer, as the Hub
// says of it (`waiting`, src/hub/pipelines.rs): the page reads no run of that repository, and
// would show the pipeline as at work. Null when none waits.
export function waitingRunOf(pipeline) {
  const waiting = pipeline?.waiting;
  if (!waiting?.runId) return null;
  return {
    id: waiting.runId,
    status: "waiting",
    needsAttention: true,
    agent: waiting.agent ?? null,
    startedAt: waiting.startedAt ?? null,
    waitingFor: { kind: waiting.kind, title: waiting.title ?? "" },
  };
}

function planMatchesOpenIssue(plan, openIssuesByRepoNum) {
  if (!plan?.repoPath) return null;

  const candidates = [];
  if (plan.sourceIssue?.number != null) candidates.push(plan.sourceIssue.number);
  // Prefer parent/primary issue role over sub-issues (matching `primaryPublishedIssue`).
  const published = [...(plan.publishedIssues ?? [])].sort((a, b) => {
    const prio = (entry) => (entry?.role === "parent" || entry?.role === "issue" ? 0 : 1);
    return prio(a) - prio(b);
  });
  for (const pub of published) {
    if (pub?.number != null && !candidates.includes(pub.number)) candidates.push(pub.number);
  }

  for (const num of candidates) {
    const issue = openIssuesByRepoNum.get(`${plan.repoPath}::${num}`);
    if (issue) return issue;
  }

  return null;
}

// Whether the issue `plan` was made for, or those it was published as, are all closed, as far
// as `repo` (an entry of the model's repositories) tells: the plan went where its issue did, and
// is not to start again; the server retires it so too (src/plans.rs,
// `retire_for_closed_issues`), though the page may read its plans only after the Hub said the
// issue closed. Not known while the repository was never read, nor when the list is as long as
// one read gives and may lack an open one. An issue it was published as may also not be listed
// yet just after.
function planIsOver(plan, repo) {
  const read = repo?.selected ? (repo.lastSynced ?? 0) : 0;
  const listed = () => repo.rawItems.filter((item) => item.kind === "issue").length < ISSUES_READ;
  // Its issue was open before the plan was made: not listed by a read since, it closed
  // (#297). A read from before the plan may predate the issue itself.
  if (plan.sourceIssue?.number != null) return read > (plan.createdAt ?? Infinity) && listed();
  if (!plan.publishedIssues?.length || selectedUnpublishedSubIssues(plan).length > 0) return false;
  if (read <= (plan.updatedAt ?? 0) + PUBLISHED_GRACE_SECS) return false;

  return listed();
}

function itemMatchesQuery(item, needle) {
  if (!needle) return true;
  const parts = [
    item.title,
    item.repoName,
    item.number != null ? `#${item.number}` : "",
    item.hubItem?.priorityReason,
    item.hubItem?.headRef,
    ...(item.hubItem?.labels ?? []),
    item.plan?.id,
    item.plan?.goal,
    item.thread?.branch,
    item.threadId,
    ...(item.openNotes ?? []).map((n) => n.body),
  ];
  return parts.filter(Boolean).join(" ").toLowerCase().includes(needle);
}

function itemMatchesFilter(item, filter, priority) {
  if (priority && priority !== "all") {
    if (item.kind !== "issue" && item.kind !== "pr") return false;
    if (item.hubItem?.priority !== priority) return false;
  }
  switch (filter) {
    case "attention":
      return Boolean(item.timeline?.needsAttention);
    case "active":
      return Boolean(item.timeline?.isActive);
    case "github":
      return item.kind === "issue" || item.kind === "pr";
    case "plans":
      return item.kind === "plan" || Boolean(item.plan);
    case "local":
      return item.kind === "thread" || item.kind === "open-notes";
    default:
      return true;
  }
}

function standaloneThreadTitle(run) {
  if (run.title?.trim()) return run.title.trim();
  if (run.notes?.length) return run.notes.join(" · ");
  return run.id;
}

// Whether a local pipeline not found in `hubView.items` is actively in flight or needs action
// (and therefore should be synthesized rather than resurrecting historical finished pipelines).
function shouldSynthesizeMissingPipeline(pipe, thread, pinnedPipelineIds = null) {
  if (!pipe) return false;
  if (pinnedPipelineIds?.has(pipe.id)) return true;

  const prState = thread?.pullRequest?.state ?? null;
  if (prState === "merged" || prState === "closed") return false;
  if (isPipelineActive(pipe)) return true;

  if (
    pipe.status === "awaitingGate" ||
    pipe.status === "needsDecision" ||
    pipe.status === "failed"
  ) {
    return true;
  }

  if (prState === "open") return true;

  if (pipe.status === "completed") {
    if (
      pipe.kind === "pullRequest" &&
      !pipe.writablePr &&
      !pipe.prReviewSubmitted &&
      thread?.state !== "discarded"
    ) {
      return true;
    }
    if (thread?.state === "open" || thread?.state === "evicted") return true;
  }

  return false;
}

// Whether `pipeline`, whose thread is `thread`, is at hand here to push and merge the pull
// request its thread opened: a pipeline of this Postil, its thread open or evicted.
export function opensHere(pipeline, thread) {
  if (!pipeline?.id || pipeline.runsElsewhere || thread?.id !== pipeline.id) return false;
  return Boolean(thread.pullRequest) && ["open", "evicted"].includes(thread.state);
}

// Whether the open project, `open` (`api/repo`'s reply), is off the Hub that lists `repos`
// (`api/hub`'s), so that the page says why its issues are not there: opening it did not list
// it, having no remote on GitHub, or being the last project, reopened at start after it was
// removed. Not when a repository of its `origin` is listed (a worktree of a listed clone), nor
// on a Hub listing none, which asks for a repository anyway.
export function openProjectOffHub(repos, open) {
  if (!open?.root || !repos?.length) return false;
  return !repos.some(
    (repo) => repo.path === open.root || (open.memoryRepo && repo.memoryRepo === open.memoryRepo),
  );
}

// Whether work of the repository at `path` shows on the Hub: the open project's (`active`), and
// a repository the Hub watches (`repos`, the model's, of `api/hub`), not one taken off it. Plans
// are kept for every repository in one file (src/plans.rs): one for a clone the Hub does not
// watch is left out, and comes back once that clone is added (#298). Work that names no
// repository is the open project's.
export function shownOnHub(path, repos, active) {
  if (!path || path === active) return true;
  return repos.get(path)?.selected === true;
}

// Builds the unified Hub model for the 3-column layout (Left Bar, Middle Timeline, Workbench).
export function buildUnifiedHubModel({
  hubView = null,
  pipelines = [],
  threads = {},
  runs = [],
  plans = [],
  notes = [],
  activeRepoPath = null,
  pinnedWorkKeys = null,
  filter = "all",
  priority = "all",
  query = "",
  nowMs = Date.now(),
} = {}) {
  const pinnedPipelineIds = new Set();
  const pinnedThreadIds = new Set();
  const pinnedPlanIds = new Set();
  for (const key of pinnedWorkKeys ?? []) {
    if (typeof key !== "string") continue;
    if (key.startsWith("pipeline:")) {
      const pid = key.split(":")[1];
      if (pid) pinnedPipelineIds.add(pid);
    } else if (key.startsWith("thread:")) {
      const tid = key.split(":")[1];
      if (tid) pinnedThreadIds.add(tid);
    } else if (key.startsWith("plan:")) {
      pinnedPlanIds.add(key.slice("plan:".length));
    }
  }

  const allRuns = runs ?? [];
  const fullRuns = allRuns.filter((r) => Array.isArray(r?.entries));
  const runById = new Map();
  const childrenByParent = new Map();
  for (const run of allRuns) {
    if (!run?.id) continue;

    runById.set(run.id, run);
    const parent = followUpParentOf(run);
    if (parent) {
      const list = childrenByParent.get(parent) ?? [];
      list.push(run);
      childrenByParent.set(parent, list);
    }
  }

  // Index local pipelines for `activeRepoPath` by kind + number.
  const pipelinesByKey = new Map();
  const pipelineOwnedRunIds = new Set();
  for (const pipe of pipelines ?? []) {
    if (!pipe?.id) continue;

    const key = `${pipe.kind}::${pipe.number}`;
    const list = pipelinesByKey.get(key) ?? [];
    list.push(pipe);
    pipelinesByKey.set(key, list);
    for (const id of collectPipelineRunIds(pipe, childrenByParent)) {
      pipelineOwnedRunIds.add(id);
    }
  }

  // Collect monitored repos (plus `activeRepoPath` if active/gated local pipelines exist before
  // Hub sync completes).
  const repoMap = new Map();
  for (const repo of hubView?.repos ?? []) {
    repoMap.set(repo.path, {
      path: repo.path,
      name: repo.name || repoBaseName(repo.path),
      selected: repo.selected !== false,
      syncing: Boolean(repo.syncing),
      error: repo.error ?? null,
      lastSynced: repo.lastSynced ?? null,
      rawItems: [],
    });
  }

  const hasSynthesizableLocal = (pipelines ?? []).some((pipe) =>
    shouldSynthesizeMissingPipeline(pipe, threads?.[pipe.id] ?? null, pinnedPipelineIds),
  );
  if (activeRepoPath && !repoMap.has(activeRepoPath) && hasSynthesizableLocal) {
    repoMap.set(activeRepoPath, {
      path: activeRepoPath,
      name: repoBaseName(activeRepoPath),
      selected: true,
      syncing: false,
      error: null,
      lastSynced: null,
      rawItems: [],
    });
  }

  // An item of a repository the Hub does not list (one removed since, whose snapshot a reply
  // still carried) has no lane: the Hub shows the repositories it watches (#298).
  for (const item of hubView?.items ?? []) {
    const repo = item?.repoPath ? repoMap.get(item.repoPath) : null;
    if (repo?.selected) repo.rawItems.push(item);
  }

  // Synthesize Hub items ONLY for active/gated/failed/open-PR local pipelines in the selected
  // active repo not yet present in `hubView.items` (never resurrecting historical finished runs).
  const activeRepo = activeRepoPath ? repoMap.get(activeRepoPath) : null;
  if (activeRepo?.selected) {
    const existingKeys = new Set(activeRepo.rawItems.map((it) => `${it.kind}::${it.number}`));
    for (const [key, list] of pipelinesByKey.entries()) {
      if (existingKeys.has(key)) continue;

      const pipe = pickBestPipeline(list);
      const thread = pipe ? (threads?.[pipe.id] ?? null) : null;
      if (!shouldSynthesizeMissingPipeline(pipe, thread, pinnedPipelineIds)) continue;

      activeRepo.rawItems.push({
        repoPath: activeRepoPath,
        repoName: activeRepo.name,
        kind: pipe.kind,
        number: pipe.number,
        title: pipe.title || `${pipe.kind === "pullRequest" ? "PR" : "Issue"} #${pipe.number}`,
        body: pipe.body ?? "",
        url: pipe.url ?? "",
        labels: pipe.labels ?? [],
        priority: "P2",
        priorityScore: 50,
        recommendedLane: pipe.lane ?? "middle",
        isDraft: thread?.pullRequest ? thread.pullRequest.isDraft !== false : false,
        checks: [],
        synthetic: true,
      });
    }
  }

  // Build unified items per repo, preserving the Issue -> Linked PR tree.
  const openIssuesByRepoNum = new Map();
  const openPrsByActiveNum = new Map();
  const allUnfilteredItems = [];
  const topLevelItems = [];
  const byId = new Map();
  const builtRepos = [];

  for (const repo of repoMap.values()) {
    const isActiveRepo = repo.path === activeRepoPath;
    const rawTree = repo.selected ? buildRepoHubTree(repo.rawItems, { kind: "all" }) : [];

    const makeGithubItem = (hubItem, parentIssueId = null) => {
      const kind = hubItem.kind === "pullRequest" ? "pr" : "issue";
      const localList = isActiveRepo
        ? pipelinesByKey.get(`${hubItem.kind}::${hubItem.number}`)
        : null;
      const localPipeline = pickBestPipeline(localList);
      const readOnlyPrReview =
        kind === "pr" && localPipeline?.writablePr && localList?.length
          ? pickLatestReadOnlyPrReview(localList)
          : null;
      const pipeline = localPipeline ?? hubItem.pipeline ?? null;
      const thread = isActiveRepo && pipeline?.id ? (threads?.[pipeline.id] ?? null) : null;
      const runInfo = isActiveRepo
        ? resolvePipelineRuns(localPipeline, runById, childrenByParent, fullRuns, allRuns)
        : { liveRun: waitingRunOf(pipeline), latestRun: null, postFixReview: null, workAt: 0 };

      const unified = {
        id: unifiedItemId(kind, repo.path, hubItem.number),
        kind,
        repoPath: repo.path,
        repoName: repo.name,
        isActiveRepo,
        number: hubItem.number,
        title: hubItem.title,
        hubItem,
        linkedPrItem: null,
        parentIssueId,
        pipeline,
        prReviewPipeline: readOnlyPrReview,
        submittedPrReview:
          readOnlyPrReview?.prReviewSubmitted ?? pipeline?.prReviewSubmitted ?? null,
        thread,
        unpushedFix:
          kind === "pr" && isActiveRepo
            ? unpushedFixOf(localList, threads, localPipeline, hubItem)
            : null,
        plan: null,
        liveRun: runInfo.liveRun,
        latestRun: runInfo.latestRun,
        workAt: runInfo.workAt,
        postFixReview: runInfo.postFixReview,
        timeline: null,
      };
      if (kind === "issue") {
        openIssuesByRepoNum.set(`${repo.path}::${hubItem.number}`, unified);
      } else if (isActiveRepo) {
        openPrsByActiveNum.set(hubItem.number, unified);
      }

      byId.set(unified.id, unified);
      allUnfilteredItems.push(unified);

      return unified;
    };

    const entries = rawTree.map((node) => {
      const parent = makeGithubItem(node.item, null);
      topLevelItems.push(parent);
      const children = (node.children ?? []).map((childHub) => makeGithubItem(childHub, parent.id));
      if (parent.kind === "issue" && children.length > 0) {
        // Match the parent's own opened PR first when multiple PRs reference one issue.
        const parentPrUrl =
          parent.thread?.pullRequest?.url ?? parent.pipeline?.pullRequest?.url ?? null;
        const parentPrNum = parentPrUrl ? Number(prNumberOf(parentPrUrl)) || null : null;
        const primaryPr =
          (parentPrNum != null ? children.find((c) => c.number === parentPrNum) : null) ??
          children[0];
        // The pull request the issue's own thread opened is merged and pushed from that thread,
        // unless a writable pipeline of the pull request's own works on it: only while the
        // thread is here and still works (not applied or discarded, which it can be with its
        // pull request open), as its page offers the merge only then.
        if (parentPrNum === primaryPr.number && opensHere(parent.pipeline, parent.thread)) {
          primaryPr.openedBy = parent.pipeline;
          if (!primaryPr.pipeline?.writablePr) primaryPr.prThread = parent.thread;
        } else if (
          !isActiveRepo &&
          parentPrNum === primaryPr.number &&
          mergesElsewhere(parent.pipeline)
        ) {
          // In a repository not open, no thread is read: its pipeline's summary says the same.
          primaryPr.openedBy = parent.pipeline;
        }

        parent.linkedPrItem = primaryPr.hubItem;
        parent.prReviewPipeline = primaryPr.pipeline;
        parent.submittedPrReview = primaryPr.submittedPrReview ?? null;
        parent.prWorkAt = primaryPr.workAt ?? 0;
        if (primaryPr.pipeline?.writablePr) {
          if (primaryPr.thread) parent.prThread = primaryPr.thread;
          if (primaryPr.postFixReview) parent.prPostFixReview = primaryPr.postFixReview;
        }

        if (!parent.thread && primaryPr.thread) parent.thread = primaryPr.thread;
        if (!parent.liveRun && primaryPr.liveRun) {
          parent.liveRun = primaryPr.liveRun;
          if (!parent.postFixReview && primaryPr.postFixReview) {
            parent.postFixReview = primaryPr.postFixReview;
          }
        }
      }

      return { item: parent, children };
    });

    builtRepos.push({
      path: repo.path,
      name: repo.name,
      selected: repo.selected,
      syncing: repo.syncing,
      error: repo.error,
      lastSynced: repo.lastSynced,
      isActiveRepo,
      entries,
    });
  }

  // Attach Plans linked to open GitHub Issues directly onto those issues; remaining sessions
  // become top-level Draft Plans.
  const draftPlans = [];
  for (const plan of plans ?? []) {
    if (!plan?.id) continue;

    // A plan still planning, or the one whose page is open, stays until its run ends or the
    // page is left, so that a repository taken off the Hub meanwhile strands no agent.
    const kept = plan.activeRunId || pinnedPlanIds.has(plan.id);
    if (!kept && !shownOnHub(plan.repoPath, repoMap, activeRepoPath)) continue;

    const attachedIssue = planMatchesOpenIssue(plan, openIssuesByRepoNum);
    if (attachedIssue) {
      if (!attachedIssue.plan || (plan.updatedAt ?? 0) > (attachedIssue.plan.updatedAt ?? 0)) {
        attachedIssue.plan = plan;
      }
      continue;
    }

    if (!kept && planIsOver(plan, repoMap.get(plan.repoPath))) continue;

    const unified = {
      id: unifiedItemId("plan", plan.id),
      kind: "plan",
      repoPath: plan.repoPath ?? activeRepoPath ?? "",
      repoName: plan.repoName || repoBaseName(plan.repoPath ?? activeRepoPath ?? ""),
      isActiveRepo: plan.repoPath === activeRepoPath,
      number: null,
      title: plan.title || `Plan ${plan.id}`,
      hubItem: null,
      linkedPrItem: null,
      parentIssueId: null,
      pipeline: null,
      prReviewPipeline: null,
      thread: null,
      plan,
      liveRun: null,
      latestRun: null,
      postFixReview: null,
      timeline: null,
    };
    byId.set(unified.id, unified);
    allUnfilteredItems.push(unified);
    topLevelItems.push(unified);
    draftPlans.push(unified);
  }

  // Build Local Work: Open Margin Notes (real `waitsToSend` contract) + active/unapplied
  // standalone Note/Ask threads.
  const localWork = [];
  const openNotes = (notes ?? []).filter(waitsToSend);
  if (openNotes.length > 0) {
    const notesItem = {
      id: unifiedItemId("open-notes"),
      kind: "open-notes",
      repoPath: activeRepoPath ?? "",
      repoName: repoBaseName(activeRepoPath ?? ""),
      isActiveRepo: true,
      number: null,
      title:
        openNotes.length === 1 ? "1 Open Margin Note" : `${openNotes.length} Open Margin Notes`,
      hubItem: null,
      linkedPrItem: null,
      parentIssueId: null,
      pipeline: null,
      prReviewPipeline: null,
      thread: null,
      plan: null,
      liveRun: null,
      latestRun: null,
      postFixReview: null,
      openNotes,
      timeline: null,
    };
    byId.set(notesItem.id, notesItem);
    allUnfilteredItems.push(notesItem);
    topLevelItems.push(notesItem);
    localWork.push(notesItem);
  }

  const standaloneRoots = allRuns
    .filter(
      (r) =>
        r?.id &&
        !r.analysis &&
        !r.remember &&
        !r.plan &&
        !reviewTargetOf(r) &&
        !followUpParentOf(r) &&
        !pipelineOwnedRunIds.has(r.id),
    )
    .sort((a, b) => runNumber(b.id) - runNumber(a.id));

  for (const root of standaloneRoots) {
    // BFS all descendants so branched follow-ups are included cleanly.
    const seen = new Set([root.id]);
    const queue = [root];
    let latest = root;
    let liveRun = isLive(root) ? root : null;
    let steps = 0;
    while (queue.length > 0 && steps < MAX_CHAIN_NODES) {
      const cur = queue.shift();
      steps += 1;
      for (const child of childrenByParent.get(cur.id) ?? []) {
        if (seen.has(child.id)) continue;

        seen.add(child.id);
        queue.push(child);
        if (runNumber(child.id) > runNumber(latest.id)) latest = child;
        if (isLive(child) && (!liveRun || runNumber(child.id) > runNumber(liveRun.id))) {
          liveRun = child;
        }
      }
    }

    const thread = threads?.[root.id] ?? null;
    const postFixReview = resolveThreadReview(root.id, fullRuns, allRuns);
    const reviewLive = Boolean(postFixReview?.stages?.some((s) => isLive(s)));
    const isAnyLive = Boolean(liveRun) || reviewLive;
    const prState = thread?.pullRequest?.state ?? null;
    const isReadOnlyAsk = Boolean(root.readOnly || thread?.mode === "read");

    // Retire completed read-only Asks (unless live/failed/pinned) and merged/applied/discarded
    // threads (unless pinned for an active unsaved draft or explicit Work Tree open).
    const retired =
      !isAnyLive &&
      !pinnedThreadIds.has(root.id) &&
      (prState === "merged" ||
        prState === "closed" ||
        thread?.state === "applied" ||
        thread?.state === "discarded" ||
        (isReadOnlyAsk && latest.status !== "failed"));
    if (retired) continue;

    // If this standalone thread opened a GitHub PR already listed in Hub, attach its thread/runs
    // onto that PR item instead of duplicating it in Local Work.
    const prNum = thread?.pullRequest?.url
      ? Number(prNumberOf(thread.pullRequest.url)) || null
      : null;
    const matchingPr = prState === "open" && prNum != null ? openPrsByActiveNum.get(prNum) : null;
    if (matchingPr) {
      if (!matchingPr.thread) matchingPr.thread = thread;
      if (!matchingPr.liveRun && (liveRun || reviewLive)) {
        matchingPr.liveRun = liveRun ?? postFixReview.stages.find((s) => isLive(s)) ?? null;
      }

      if (!matchingPr.postFixReview && postFixReview) matchingPr.postFixReview = postFixReview;
      continue;
    }

    const unified = {
      id: unifiedItemId("thread", root.id),
      kind: "thread",
      threadId: root.id,
      repoPath: activeRepoPath ?? "",
      repoName: repoBaseName(activeRepoPath ?? ""),
      isActiveRepo: true,
      number: null,
      title: standaloneThreadTitle(root),
      hubItem: null,
      linkedPrItem: null,
      parentIssueId: null,
      pipeline: null,
      prReviewPipeline: null,
      thread,
      plan: null,
      liveRun: liveRun ?? (reviewLive ? postFixReview.stages.find((s) => isLive(s)) : null),
      latestRun: latest,
      postFixReview,
      timeline: null,
    };
    byId.set(unified.id, unified);
    allUnfilteredItems.push(unified);
    topLevelItems.push(unified);
    localWork.push(unified);
  }

  // Compute rich timeline for every item once all cross-links (PRs, Plans, Pipelines, Threads)
  // are attached.
  for (const item of allUnfilteredItems) {
    item.timeline = buildItemTimeline(item, { nowMs });
  }

  // Compute unfiltered pill counts & unified top-nav badge state.
  // Count `attention` and `active` across top-level items (nested child PRs already reflect on
  // their parent Issue's timeline, preventing double-counting a single failing/live linked PR).
  const counts = { all: 0, attention: 0, active: 0, github: 0, plans: 0, local: 0 };
  for (const item of allUnfilteredItems) {
    counts.all += 1;
    if (item.kind === "issue" || item.kind === "pr") counts.github += 1;
    if (item.kind === "plan" || item.plan) counts.plans += 1;
    if (item.kind === "thread" || item.kind === "open-notes") counts.local += 1;
  }

  for (const item of topLevelItems) {
    if (item.timeline?.needsAttention) counts.attention += 1;
    if (item.timeline?.isActive) counts.active += 1;
  }

  // Apply filter, priority, and search query.
  const needle = String(query ?? "")
    .trim()
    .toLowerCase();
  const passes = (item) =>
    itemMatchesFilter(item, filter, priority) && itemMatchesQuery(item, needle);

  const visibleRepos = builtRepos.map((repo) => {
    const visibleEntries = [];
    for (const entry of repo.entries) {
      const parentOk = passes(entry.item);
      const visibleChildren = entry.children.filter(passes);
      if (parentOk || visibleChildren.length > 0) {
        visibleEntries.push({
          item: entry.item,
          children: visibleChildren,
          matchedSelf: parentOk,
        });
      }
    }
    return { ...repo, entries: visibleEntries };
  });

  const visibleDraftPlans = draftPlans.filter(passes);
  const visibleLocalWork = localWork.filter(passes);

  // Visual traversal order matching the rendered Left Bar (repos -> draft plans -> local work).
  const flatItems = [];
  for (const repo of visibleRepos) {
    for (const entry of repo.entries) {
      flatItems.push(entry.item);
      for (const child of entry.children) flatItems.push(child);
    }
  }

  for (const planItem of visibleDraftPlans) flatItems.push(planItem);
  for (const localItem of visibleLocalWork) flatItems.push(localItem);

  const badge = {
    openCount: topLevelItems.length,
    attentionCount: counts.attention,
    activeCount: counts.active,
    tone: counts.attention > 0 ? "attention" : counts.active > 0 ? "live" : "idle",
  };

  return {
    repos: visibleRepos,
    draftPlans: visibleDraftPlans,
    localWork: visibleLocalWork,
    flatItems,
    byId,
    counts,
    badge,
  };
}

const READ_NAMES = {
  hub: "the Hub",
  autopilot: "Autopilot",
  projects: "your projects",
  pipelines: "the open project's pipelines",
};

/**
 * What the page says while a background read fails (`reads`, a map of what could not be read to
 * the reason): "" for none.
 */
export function staleText(reads) {
  if (reads.size === 0) return "";

  const names = Object.keys(READ_NAMES)
    .filter((what) => reads.has(what))
    .map((what) => READ_NAMES[what]);
  const last = names.pop();
  const named = names.length > 0 ? `${names.join(", ")} and ${last}` : last;
  const why = [...new Set(reads.values())].filter(Boolean).join("; ");
  const says = `Postil could not read ${named}, so what you see may be old or missing. It keeps trying.`;

  return why ? `${says} (${why})` : says;
}
