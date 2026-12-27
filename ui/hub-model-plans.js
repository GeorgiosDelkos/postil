// The plans of the Hub's items (hub-model.js): the open issue one belongs to, whether one is over,
// and whether its repository shows.

import { selectedUnpublishedSubIssues } from "./plan-helpers.js";

// How long after a plan's last change GitHub's list may still lack the issue it became.
const PUBLISHED_GRACE_SECS = 60;

// Whether `repo`, one of `api/hub`'s, has every open item of `kind`: GitHub's list of them was not
// cut (src/hub/events.rs, `ListCut`).
export function listsAll(repo, kind) {
  return !repo.cutLists?.includes(kind);
}

// The numbers of the issues `plan` may stand on: the one it was made for, then those it was
// published as, a parent or a lone issue before sub-issues (as `primaryPublishedIssue`).
export function planIssueNumbers(plan) {
  const isSub = (entry) => entry?.role !== "parent" && entry?.role !== "issue";
  const published = (plan.publishedIssues ?? []).toSorted((a, b) => isSub(a) - isSub(b));

  return [plan.sourceIssue, ...published]
    .map((issue) => issue?.number)
    .filter((number) => number != null);
}

// Whether the issue `plan` was made for, or those it was published as, are all closed, as far
// as `repo` (an entry of the model's repositories) tells: the plan went where its issue did, and
// is not to start again; the server retires it so too (src/plans.rs,
// `retire_for_closed_issues`), though the page may read its plans only after the Hub said the
// issue closed. Not known while the repository was never read, nor when GitHub's list was cut
// and may lack an open one. An issue it was published as may also not be listed yet just after.
export function planIsOver(plan, repo) {
  const read = repo?.selected ? (repo.lastSynced ?? 0) : 0;
  // Its issue was open before the plan was made: not listed by a read since, it closed
  // (#297). A read from before the plan may predate the issue itself.
  if (plan.sourceIssue?.number != null) {
    return read > (plan.createdAt ?? Infinity) && listsAll(repo, "issue");
  }
  if (!plan.publishedIssues?.length || selectedUnpublishedSubIssues(plan).length > 0) return false;

  return listsIssuesSince(repo, plan.updatedAt ?? 0);
}

// Whether `repo` was read since an issue was made at `since` (seconds), long enough after for
// GitHub to list it, and lists every open issue: one it lacks is closed.
export function listsIssuesSince(repo, since) {
  const read = repo?.selected ? (repo.lastSynced ?? 0) : 0;

  return read > since + PUBLISHED_GRACE_SECS && listsAll(repo, "issue");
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
