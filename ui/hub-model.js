// Pure unified Hub data model joining GitHub Issues & PRs (`api/hub`), local pipelines
// (`api/pipelines`), worktree threads (`api/thread`), live/recent runs (`api/runs`), Planning
// Mode sessions (`api/plans`), and open margin notes (`api/notes`) into one canonical item
// model powering the Left Bar, Middle Timeline, and Right Action Workbench.
// Kept completely free of DOM globals so `node --test` tests every join and filter directly.

import { buildRepoHubTree } from "./hub.js";
import { isLive } from "./run.js";
import { isPipelineActive } from "./runs-overview.js";
import { reviewOf } from "./status.js";
import { buildItemTimeline } from "./timeline-model.js";

export const HUB_FILTERS = [
  { id: "all", label: "All" },
  { id: "attention", label: "Needs you" },
  { id: "active", label: "Active" },
  { id: "github", label: "Issues & PRs" },
  { id: "plans", label: "Plans" },
  { id: "local", label: "Local" },
];

const MAX_CHAIN_STEPS = 64;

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

// Collects every run ID associated with `pipeline` (root, stages, implementRunId, history, and
// any follow-up chain descending from those runs).
function collectPipelineRunIds(pipeline, followUpsByOf) {
  const ids = new Set();
  if (!pipeline) return ids;
  const seed = (id) => {
    if (!id || ids.has(id)) return;
    let cur = id;
    for (let step = 0; step < MAX_CHAIN_STEPS && cur; step += 1) {
      if (ids.has(cur)) break;
      ids.add(cur);
      const next = followUpsByOf.get(cur);
      cur = next?.id ?? null;
    }
  };
  seed(pipeline.id);
  seed(pipeline.implementRunId);
  for (const st of pipeline.stages ?? []) seed(st.runId);
  for (const hist of pipeline.historyRunIds ?? []) seed(hist);
  return ids;
}

// Picks the best matching pipeline for a Hub item (active > awaitingGate/needsDecision > newest).
function pickBestPipeline(list) {
  if (!list || list.length === 0) return null;
  const rank = (p) => {
    if (isPipelineActive(p)) return 3;
    if (p.status === "awaitingGate" || p.status === "needsDecision") return 2;
    if (p.status === "failed") return 1;
    return 0;
  };
  return [...list].sort((a, b) => rank(b) - rank(a) || (b.createdAt ?? 0) - (a.createdAt ?? 0))[0];
}

// Picks the newest live run (or newest overall run) among `runIds` in `runById`.
function resolvePipelineRuns(pipeline, runById, followUpsByOf, allRuns) {
  if (!pipeline)
    return { liveRun: null, latestRun: null, postFixReview: null, ownedIds: new Set() };
  const ownedIds = collectPipelineRunIds(pipeline, followUpsByOf);
  let liveRun = null;
  let latestRun = null;
  for (const id of ownedIds) {
    const run = runById.get(id);
    if (!run) continue;
    if (!latestRun || runNumber(run.id) > runNumber(latestRun.id)) latestRun = run;
    if (isLive(run) && (!liveRun || runNumber(run.id) > runNumber(liveRun.id))) liveRun = run;
  }
  const latestId = latestRun?.id ?? pipeline.implementRunId ?? pipeline.id;
  const postFixReview = latestId ? reviewOf(latestId, allRuns) : null;
  // If a post-fix review stage is live, surface that run as `liveRun` when no turn is live.
  if (!liveRun && postFixReview?.stages?.length) {
    liveRun = postFixReview.stages.find((stage) => isLive(stage)) ?? null;
  }
  return { liveRun, latestRun, postFixReview, ownedIds };
}

function planMatchesOpenIssue(plan, openIssuesByRepoNum) {
  if (!plan?.repoPath) return null;
  const candidates = [];
  if (plan.sourceIssue?.number != null) candidates.push(plan.sourceIssue.number);
  for (const pub of plan.publishedIssues ?? []) {
    if (pub?.number != null && !candidates.includes(pub.number)) candidates.push(pub.number);
  }
  for (const num of candidates) {
    const key = `${plan.repoPath}::${num}`;
    const issue = openIssuesByRepoNum.get(key);
    if (issue) return issue;
  }
  return null;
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
  const firstLine = run.prompt?.trim().split("\n")[0]?.trim();
  if (firstLine) return firstLine;
  if (run.notes?.length) return run.notes.join(" · ");
  return run.id;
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
  filter = "all",
  priority = "all",
  query = "",
  nowMs = Date.now(),
} = {}) {
  const allRuns = runs ?? [];
  const runById = new Map();
  const followUpsByOf = new Map();
  for (const run of allRuns) {
    if (!run?.id) continue;
    runById.set(run.id, run);
    if (run.followUp?.of) {
      const prev = followUpsByOf.get(run.followUp.of);
      if (!prev || runNumber(run.id) > runNumber(prev.id)) {
        followUpsByOf.set(run.followUp.of, run);
      }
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
    for (const id of collectPipelineRunIds(pipe, followUpsByOf)) {
      pipelineOwnedRunIds.add(id);
    }
  }

  // Collect monitored repos (plus `activeRepoPath` if local pipelines exist before Hub sync).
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
  if (activeRepoPath && !repoMap.has(activeRepoPath) && (pipelines?.length ?? 0) > 0) {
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

  const matchedPipelineIds = new Set();
  for (const item of hubView?.items ?? []) {
    if (!item?.repoPath) continue;
    if (!repoMap.has(item.repoPath)) {
      repoMap.set(item.repoPath, {
        path: item.repoPath,
        name: item.repoName || repoBaseName(item.repoPath),
        selected: true,
        syncing: false,
        error: null,
        lastSynced: null,
        rawItems: [],
      });
    }
    repoMap.get(item.repoPath).rawItems.push(item);
  }

  // Synthesize Hub items for active-repo local pipelines not yet present in `hubView.items`
  // (offline, unsynced, or past GitHub list limit) unless already cleanly retired.
  if (activeRepoPath && repoMap.has(activeRepoPath)) {
    const existingKeys = new Set(
      repoMap.get(activeRepoPath).rawItems.map((it) => `${it.kind}::${it.number}`),
    );
    for (const [key, list] of pipelinesByKey.entries()) {
      if (existingKeys.has(key)) continue;
      const pipe = pickBestPipeline(list);
      if (!pipe) continue;
      const thread = threads?.[pipe.id] ?? null;
      const prState = thread?.pullRequest?.state ?? null;
      const isRetired =
        prState === "merged" ||
        (thread?.state === "discarded" &&
          pipe.status !== "failed" &&
          pipe.status !== "awaitingGate" &&
          pipe.status !== "needsDecision");
      if (isRetired) continue;
      repoMap.get(activeRepoPath).rawItems.push({
        repoPath: activeRepoPath,
        repoName: repoMap.get(activeRepoPath).name,
        kind: pipe.kind,
        number: pipe.number,
        title: pipe.title || `${pipe.kind === "pullRequest" ? "PR" : "Issue"} #${pipe.number}`,
        body: pipe.body ?? "",
        url: pipe.url ?? "",
        labels: pipe.labels ?? [],
        priority: "P2",
        priorityScore: 50,
        recommendedLane: pipe.lane ?? "middle",
        isDraft: thread?.pullRequest?.isDraft !== false,
        checks: [],
        synthetic: true,
      });
    }
  }

  // Build unified items per repo, preserving the Issue -> Linked PR tree.
  const openIssuesByRepoNum = new Map();
  const allUnfilteredItems = [];
  const byId = new Map();
  const builtRepos = [];

  for (const repo of repoMap.values()) {
    const isActiveRepo = repo.path === activeRepoPath;
    const rawTree = buildRepoHubTree(repo.rawItems, { kind: "all" });

    const makeGithubItem = (hubItem, parentIssueId = null) => {
      const kind = hubItem.kind === "pullRequest" ? "pr" : "issue";
      const localList = isActiveRepo
        ? pipelinesByKey.get(`${hubItem.kind}::${hubItem.number}`)
        : null;
      const localPipeline = pickBestPipeline(localList);
      if (localPipeline) matchedPipelineIds.add(localPipeline.id);
      const pipeline = localPipeline ?? hubItem.pipeline ?? null;
      const thread = isActiveRepo && pipeline?.id ? (threads?.[pipeline.id] ?? null) : null;
      const runInfo = isActiveRepo
        ? resolvePipelineRuns(localPipeline, runById, followUpsByOf, allRuns)
        : { liveRun: null, latestRun: null, postFixReview: null };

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
        prReviewPipeline: null,
        thread,
        plan: null,
        liveRun: runInfo.liveRun,
        latestRun: runInfo.latestRun,
        postFixReview: runInfo.postFixReview,
        timeline: null,
      };
      if (kind === "issue") {
        openIssuesByRepoNum.set(`${repo.path}::${hubItem.number}`, unified);
      }
      byId.set(unified.id, unified);
      allUnfilteredItems.push(unified);
      return unified;
    };

    const entries = rawTree.map((node) => {
      const parent = makeGithubItem(node.item, null);
      const children = (node.children ?? []).map((childHub) => makeGithubItem(childHub, parent.id));
      if (parent.kind === "issue" && children.length > 0) {
        // Attach the primary linked open PR (and its review pipeline) onto the parent issue so
        // selecting the issue renders the full 6-stage Triage -> Merge timeline.
        const primaryPr = children[0];
        parent.linkedPrItem = primaryPr.hubItem;
        parent.prReviewPipeline = primaryPr.pipeline;
        if (!parent.thread && primaryPr.thread) parent.thread = primaryPr.thread;
        if (!parent.liveRun && primaryPr.liveRun) parent.liveRun = primaryPr.liveRun;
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
    const attachedIssue = planMatchesOpenIssue(plan, openIssuesByRepoNum);
    if (attachedIssue) {
      if (!attachedIssue.plan || (plan.updatedAt ?? 0) > (attachedIssue.plan.updatedAt ?? 0)) {
        attachedIssue.plan = plan;
      }
      continue;
    }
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
    draftPlans.push(unified);
  }

  // Build Local Work: Open Margin Notes + active/unapplied standalone Note/Ask threads.
  const localWork = [];
  const openNotes = (notes ?? []).filter((n) => !n.sent && !n.resolved);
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
    localWork.push(notesItem);
  }

  const standaloneRoots = allRuns
    .filter(
      (r) =>
        r?.id &&
        !r.analysis &&
        !r.remember &&
        !r.plan &&
        !r.review &&
        !r.followUp &&
        !pipelineOwnedRunIds.has(r.id),
    )
    .sort((a, b) => runNumber(b.id) - runNumber(a.id));

  for (const root of standaloneRoots) {
    let latest = root;
    let liveRun = isLive(root) ? root : null;
    for (let step = 0; step < MAX_CHAIN_STEPS; step += 1) {
      const next = followUpsByOf.get(latest.id);
      if (!next) break;
      latest = next;
      if (isLive(next)) liveRun = next;
    }
    const thread = threads?.[root.id] ?? null;
    const postFixReview = reviewOf(latest.id, allRuns);
    const reviewLive = Boolean(postFixReview?.stages?.some((s) => isLive(s)));
    const isAnyLive = Boolean(liveRun) || reviewLive;
    const prState = thread?.pullRequest?.state ?? null;
    // Skip cleanly retired standalone threads (merged PR, applied locally, or discarded) when idle.
    const retired =
      !isAnyLive &&
      (prState === "merged" || thread?.state === "applied" || thread?.state === "discarded");
    if (retired) continue;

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
    localWork.push(unified);
  }

  // Compute rich timeline for every item once all cross-links (PRs, Plans, Pipelines) are joined.
  for (const item of allUnfilteredItems) {
    item.timeline = buildItemTimeline(item, { nowMs });
  }

  // Compute unfiltered pill counts & unified top-nav badge state.
  const counts = { all: 0, attention: 0, active: 0, github: 0, plans: 0, local: 0 };
  for (const item of allUnfilteredItems) {
    counts.all += 1;
    if (item.timeline?.needsAttention) counts.attention += 1;
    if (item.timeline?.isActive) counts.active += 1;
    if (item.kind === "issue" || item.kind === "pr") counts.github += 1;
    if (item.kind === "plan" || item.plan) counts.plans += 1;
    if (item.kind === "thread" || item.kind === "open-notes") counts.local += 1;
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
    openCount: counts.all,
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
