// Pure unified Hub data model joining GitHub Issues & PRs (`api/hub`), local pipelines
// (`api/pipelines`), worktree threads (`api/thread`), live/recent runs (`api/runs`), Planning
// Mode sessions (`api/plans`), and open margin notes (`api/notes`) into one canonical item
// model powering the Left Bar, Middle Timeline, and Right Action Workbench.
// Kept completely free of DOM globals so `node --test` tests every join and filter directly.

import { buildRepoHubTree } from "./hub.js";
import { countItems, itemFilter } from "./hub-model-filter.js";
import {
  opensHere,
  outdatedOpenerOf,
  pickBestPipeline,
  pickFoundReview,
  pickReadOnlyReview,
  showsWithoutItem,
  unpushedFixOf,
} from "./hub-model-pipelines.js";
import { listsAll, planIsOver, planIssueNumbers, shownOnHub } from "./hub-model-plans.js";
import {
  followUpParentOf,
  indexRuns,
  pipelineRunIds,
  pipelineWork,
  reviewTargetOf,
  runNumber,
  threadWork,
  waitingRunOf,
} from "./hub-model-runs.js";
import { waitsToSend } from "./run.js";
import { prNumberOf } from "./runs-overview.js";
import { buildItemTimeline } from "./timeline-model.js";
import {
  isDecisionAnswered,
  isItemLaneDiscarded,
  keepsUnpushed,
  mergesElsewhere,
} from "./pipeline-rules.js";

// The id of the Hub's item that is GitHub's `item`, an issue or a pull request.
export function hubItemId({ kind, repoPath, number }) {
  return unifiedItemId(kind === "pullRequest" ? "pr" : "issue", repoPath, number);
}

// Where issue `number` of the repository at `repoPath` stands in `model`: "lane" while a lane not
// discarded works on it, "pull" when a pull request does, "open" before either, and null when the
// Hub does not list it as open: closed, or not read yet.
export function issueStanding(model, repoPath, number) {
  const item = model?.byId.get(unifiedItemId("issue", repoPath, number));
  if (!item || item.hubItem?.closedOnGitHub) return null;
  if (item.pipeline && !isItemLaneDiscarded(item)) return "lane";

  return item.linkedPrItem || item.hubItem?.linkedPr ? "pull" : "open";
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

function standaloneThreadTitle(run) {
  if (run.title?.trim()) return run.title.trim();
  if (run.notes?.length) return run.notes.join(" · ");
  return run.id;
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

// The number of the pull request at `url`, or null.
function pullNumber(url) {
  return url ? Number(prNumberOf(url)) || null : null;
}

// The ids of the work whose page is open or that holds an unsaved draft, by kind, from `keys`
// (`pipeline:ID…`, `thread:ID…`, `plan:ID`): it stays on the Hub.
function pinnedIds(keys) {
  const pinned = { pipeline: new Set(), thread: new Set(), plan: new Set() };
  for (const key of keys ?? []) {
    if (typeof key !== "string") continue;

    if (key.startsWith("plan:")) {
      pinned.plan.add(key.slice("plan:".length));
      continue;
    }

    const [kind, id] = key.split(":");
    if (id && (kind === "pipeline" || kind === "thread")) pinned[kind].add(id);
  }

  return pinned;
}

function pipelinesByItem(pipelines) {
  const byItem = new Map();
  for (const pipe of pipelines) {
    if (!pipe?.id) continue;

    const key = `${pipe.kind}::${pipe.number}`;
    const list = byItem.get(key);
    if (list) list.push(pipe);
    else byItem.set(key, [pipe]);
  }

  return byItem;
}

function repoEntry(repo) {
  return {
    path: repo.path,
    name: repo.name || repoBaseName(repo.path),
    selected: repo.selected !== false,
    syncing: Boolean(repo.syncing),
    error: repo.error ?? null,
    lastSynced: repo.lastSynced ?? null,
    cutLists: repo.cutLists ?? [],
    rawItems: [],
  };
}

// Whether pipeline `pipe`, whose item the list of `repo` lacks, works on one that closed on GitHub
// since: a read after the pipeline began gave the whole list without it.
function closedSince(pipe, repo) {
  if (!((repo.lastSynced ?? 0) > (pipe.createdAt ?? Infinity))) return false;

  return listsAll(repo, pipe.kind);
}

// How the pull request pipeline `pipe` works on ended, as its thread's record says ("merged" or
// "closed"), or "gone" when only GitHub's list tells that it is open no more; else null.
function endedAs(pipe, thread, repo) {
  if (pipe.kind !== "pullRequest") return null;

  const state = thread?.pullRequest?.state;
  if (state === "merged" || state === "closed") return state;

  return closedSince(pipe, repo) ? "gone" : null;
}

// The item of a local pipeline GitHub's list lacks, as `api/hub` would give it.
function syntheticItem(pipe, thread, repo) {
  return {
    repoPath: repo.path,
    repoName: repo.name,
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
    closedOnGitHub: closedSince(pipe, repo),
    endedAs: endedAs(pipe, thread, repo),
  };
}

// The repositories by path, each with GitHub's items of it (`rawItems`): those `api/hub` lists,
// and the open project's while work of it is to show before the Hub first read it.
function collectRepos({ hubView, pipelines, threads, activeRepoPath, byItem, pinned }) {
  const repos = new Map((hubView?.repos ?? []).map((repo) => [repo.path, repoEntry(repo)]));
  const shows = (pipe) => showsWithoutItem(pipe, threads[pipe.id] ?? null, pinned.pipeline);
  if (activeRepoPath && !repos.has(activeRepoPath) && pipelines.some((p) => p && shows(p))) {
    repos.set(activeRepoPath, repoEntry({ path: activeRepoPath }));
  }

  // An item of a repository the Hub does not list (one removed since, whose snapshot a reply
  // still carried) has no lane: the Hub shows the repositories it watches (#298).
  for (const item of hubView?.items ?? []) {
    const repo = item?.repoPath ? repos.get(item.repoPath) : null;
    if (repo?.selected) repo.rawItems.push(item);
  }

  const active = activeRepoPath ? repos.get(activeRepoPath) : null;
  if (!active?.selected) return repos;

  const listed = new Set(active.rawItems.map((item) => `${item.kind}::${item.number}`));
  for (const [key, list] of byItem) {
    const pipe = pickBestPipeline(list, threads);
    if (listed.has(key) || !shows(pipe)) continue;

    active.rawItems.push(syntheticItem(pipe, threads[pipe.id] ?? null, active));
  }

  return repos;
}

// The item of GitHub's `hubItem`, in repository `repo`: with the pipeline it stands for, that
// one's thread and runs. Only the open project's are read here; of another repository the
// server's summary of the pipeline is all there is.
function githubItem(hubItem, { repo, parentIssueId, isActiveRepo, byItem, threads, runIndex }) {
  const kind = hubItem.kind === "pullRequest" ? "pr" : "issue";
  const localList = isActiveRepo ? byItem.get(`${hubItem.kind}::${hubItem.number}`) : null;
  // On an item GitHub lists, work kept from a pull request that ended never hides newer work.
  const localPipeline = pickBestPipeline(localList, hubItem.synthetic ? threads : {});
  const review = kind === "pr" && localPipeline?.writablePr ? pickReadOnlyReview(localList) : null;
  const pipeline = localPipeline ?? hubItem.pipeline ?? null;
  const work = isActiveRepo
    ? pipelineWork(localPipeline, runIndex)
    : { liveRun: waitingRunOf(pipeline), latestRun: null, postFixReview: null, workAt: 0 };

  return {
    id: hubItemId({ kind: hubItem.kind, repoPath: repo.path, number: hubItem.number }),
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
    prReviewPipeline: review,
    foundReview: kind === "pr" ? pickFoundReview(localList) : null,
    submittedPrReview: review?.prReviewSubmitted ?? pipeline?.prReviewSubmitted ?? null,
    thread: isActiveRepo && pipeline?.id ? (threads[pipeline.id] ?? null) : null,
    unpushedFix:
      kind === "pr" && isActiveRepo
        ? unpushedFixOf(localList, threads, localPipeline, hubItem)
        : null,
    plan: null,
    ...work,
    // Told before a linked pull request's run, or another thread's, is joined to it.
    isAnswered: isDecisionAnswered(pipeline, work.liveRun),
    timeline: null,
  };
}

// An item that is not GitHub's: a plan, the open notes, or a thread. `fields` say the rest.
function localItem(repoPath, fields) {
  return {
    repoPath,
    repoName: repoBaseName(repoPath),
    isActiveRepo: true,
    number: null,
    hubItem: null,
    linkedPrItem: null,
    parentIssueId: null,
    pipeline: null,
    prReviewPipeline: null,
    foundReview: null,
    thread: null,
    plan: null,
    liveRun: null,
    latestRun: null,
    postFixReview: null,
    isAnswered: false,
    timeline: null,
    ...fields,
  };
}

// Puts on issue `parent` what its linked pull requests (`children`) say: of several, the one its
// own work opened, else the one the server names (src/hub/links.rs, `keep_best`), else the first.
function joinPullRequest(parent, children) {
  const openedNumber = pullNumber(
    parent.thread?.pullRequest?.url ?? parent.pipeline?.pullRequest?.url,
  );
  const opened = children.find((child) => child.number === openedNumber);
  const named = children.find((child) => child.number === parent.hubItem.linkedPr?.number);
  const primary = opened ?? named ?? children[0];

  // The pull request the issue's own thread opened is merged and pushed from that thread,
  // unless a writable pipeline of the pull request's own works on it: only while the thread is
  // here and still works (not applied or discarded, which it can be with its pull request
  // open), as its page offers the merge only then.
  if (opened && opensHere(parent.pipeline, parent.thread)) {
    opened.openedBy = parent.pipeline;
    if (!opened.pipeline?.writablePr) {
      opened.prThread = parent.thread;
      opened.unpushedFix ??= outdatedOpenerOf(parent.pipeline, parent.thread, opened.hubItem);
    }
  } else if (opened && !parent.isActiveRepo && mergesElsewhere(parent.pipeline)) {
    // In a repository not open, no thread is read: its pipeline's summary says the same.
    opened.openedBy = parent.pipeline;
  }

  parent.linkedPrItem = primary.hubItem;
  parent.prReviewPipeline = primary.pipeline;
  parent.foundReview = primary.foundReview;
  parent.submittedPrReview = primary.submittedPrReview;
  parent.prWorkAt = primary.workAt;
  if (primary.pipeline?.writablePr) {
    if (primary.thread) parent.prThread = primary.thread;
    if (primary.postFixReview) parent.prPostFixReview = primary.postFixReview;
  }

  parent.thread ||= primary.thread;
  // Told before the pull request's run is joined to it.
  parent.ownRunAsks = parent.liveRun?.status === "waiting";
  if (!parent.liveRun && primary.liveRun) {
    parent.liveRun = primary.liveRun;
    parent.postFixReview ||= primary.postFixReview;
  }
}

// The item of a plan that stands on no open issue.
function planItem(plan, activeRepoPath) {
  const repoPath = plan.repoPath ?? activeRepoPath ?? "";
  return localItem(repoPath, {
    id: unifiedItemId("plan", plan.id),
    kind: "plan",
    repoName: plan.repoName || repoBaseName(repoPath),
    isActiveRepo: plan.repoPath === activeRepoPath,
    title: plan.title || `Plan ${plan.id}`,
    plan,
  });
}

function openNotesItem(openNotes, activeRepoPath) {
  return localItem(activeRepoPath ?? "", {
    id: unifiedItemId("open-notes"),
    kind: "open-notes",
    title: openNotes.length === 1 ? "1 Open Margin Note" : `${openNotes.length} Open Margin Notes`,
    openNotes,
  });
}

// The runs that begin a thread of their own, a note's or a question's, the newest first.
function threadRoots(runIndex, pipelines) {
  const ofPipelines = new Set();
  for (const pipe of pipelines) {
    if (!pipe?.id) continue;
    for (const id of pipelineRunIds(pipe, runIndex)) ofPipelines.add(id);
  }

  return runIndex.all
    .filter(
      (run) =>
        run?.id &&
        !run.analysis &&
        !run.remember &&
        !run.plan &&
        !reviewTargetOf(run) &&
        !followUpParentOf(run) &&
        !ofPipelines.has(run.id),
    )
    .sort((a, b) => runNumber(b.id) - runNumber(a.id));
}

// Whether the thread of run `root` is over: its pull request merged or closed with nothing left
// to push, its changes applied or discarded, or it only answered a question. A failed answer is
// not.
function threadIsOver(root, thread, latestRun) {
  if (["merged", "closed"].includes(thread?.pullRequest?.state)) return !keepsUnpushed(thread);
  if (["applied", "discarded"].includes(thread?.state)) return true;

  return Boolean(root.readOnly || thread?.mode === "read") && latestRun.status !== "failed";
}

// Repository `repo` with those of its entries that pass: an issue also stays for a pull request
// under it that does.
function visibleRepo(repo, passes) {
  const entries = repo.entries
    .map(({ item, children }) => ({
      item,
      children: children.filter(passes),
      matchedSelf: passes(item),
    }))
    .filter((entry) => entry.matchedSelf || entry.children.length > 0);
  return { ...repo, entries };
}

function badgeTone(counts) {
  if (counts.attention > 0) return "attention";

  return counts.active > 0 ? "live" : "idle";
}

// Builds the unified Hub model for the 3-column layout (Left Bar, Middle Timeline, Workbench).
export function buildUnifiedHubModel({
  hubView = null,
  pipelines: givenPipelines = [],
  threads: givenThreads = {},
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
  const pipelines = givenPipelines ?? [];
  const threads = givenThreads ?? {};
  const pinned = pinnedIds(pinnedWorkKeys);
  const runIndex = indexRuns(runs);
  const byItem = pipelinesByItem(pipelines);
  const repos = collectRepos({ hubView, pipelines, threads, activeRepoPath, byItem, pinned });

  // Every item, and those that stand on their own: a pull request under its issue does not.
  const allItems = [];
  const topLevelItems = [];
  const byId = new Map();
  const add = (item) => {
    byId.set(item.id, item);
    allItems.push(item);
    if (!item.parentIssueId) topLevelItems.push(item);

    return item;
  };

  // The repositories, each with its issues and the pull requests under them.
  const builtRepos = [...repos.values()].map(({ rawItems, ...repo }) => {
    const isActiveRepo = repo.path === activeRepoPath;
    const addGithub = (hubItem, parentIssueId = null) =>
      add(githubItem(hubItem, { repo, parentIssueId, isActiveRepo, byItem, threads, runIndex }));
    const tree = repo.selected ? buildRepoHubTree(rawItems, { kind: "all" }) : [];
    const entries = tree.map((node) => {
      const item = addGithub(node.item);
      const children = (node.children ?? []).map((child) => addGithub(child, item.id));
      if (item.kind === "issue" && children.length > 0) joinPullRequest(item, children);

      return { item, children };
    });

    return { ...repo, isActiveRepo, entries };
  });

  // A plan of an open issue goes on that issue, the last changed of several; the others are
  // items of their own.
  const draftPlans = [];
  for (const plan of plans ?? []) {
    if (!plan?.id) continue;

    // A plan still planning, or the one whose page is open, stays until its run ends or the
    // page is left, so that a repository taken off the Hub meanwhile strands no agent.
    const kept = plan.activeRunId || pinned.plan.has(plan.id);
    if (!kept && !shownOnHub(plan.repoPath, repos, activeRepoPath)) continue;

    const issue = planIssueNumbers(plan)
      .map((number) => byId.get(unifiedItemId("issue", plan.repoPath, number)))
      .find(Boolean);
    if (issue) {
      if (!issue.plan || (plan.updatedAt ?? 0) > (issue.plan.updatedAt ?? 0)) issue.plan = plan;
      continue;
    }

    if (!kept && planIsOver(plan, repos.get(plan.repoPath))) continue;

    draftPlans.push(add(planItem(plan, activeRepoPath)));
  }

  // The open project's own work: its open margin notes, then the threads of notes and questions
  // that are not over.
  const localWork = [];
  const openNotes = (notes ?? []).filter(waitsToSend);
  if (openNotes.length > 0) localWork.push(add(openNotesItem(openNotes, activeRepoPath)));

  for (const root of threadRoots(runIndex, pipelines)) {
    const thread = threads[root.id] ?? null;
    const work = threadWork(root, runIndex);
    const kept = work.liveRun || pinned.thread.has(root.id);
    if (!kept && threadIsOver(root, thread, work.latestRun)) continue;

    // A thread whose open pull request GitHub's list has goes on that item, not beside it.
    const pull = thread?.pullRequest;
    const number = pull?.state === "open" ? pullNumber(pull.url) : null;
    const pr = number && byId.get(unifiedItemId("pr", activeRepoPath, number));
    if (pr) {
      pr.thread ||= thread;
      pr.liveRun ||= work.liveRun;
      pr.postFixReview ||= work.postFixReview;
      continue;
    }

    localWork.push(
      add(
        localItem(activeRepoPath ?? "", {
          id: unifiedItemId("thread", root.id),
          kind: "thread",
          threadId: root.id,
          title: standaloneThreadTitle(root),
          thread,
          ...work,
        }),
      ),
    );
  }

  // The timelines last: each reads what was joined to its item above.
  for (const item of allItems) item.timeline = buildItemTimeline(item, { nowMs });

  const counts = countItems(allItems, topLevelItems);
  const passes = itemFilter({ filter, priority, query });
  const visibleRepos = builtRepos.map((repo) => visibleRepo(repo, passes));
  const visibleDraftPlans = draftPlans.filter(passes);
  const visibleLocalWork = localWork.filter(passes);

  return {
    repos: visibleRepos,
    draftPlans: visibleDraftPlans,
    localWork: visibleLocalWork,
    // In the order the Left Bar draws them.
    flatItems: [
      ...visibleRepos.flatMap((repo) =>
        repo.entries.flatMap((entry) => [entry.item, ...entry.children]),
      ),
      ...visibleDraftPlans,
      ...visibleLocalWork,
    ],
    byId,
    counts,
    badge: {
      openCount: topLevelItems.length,
      attentionCount: counts.attention,
      activeCount: counts.active,
      tone: badgeTone(counts),
    },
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
