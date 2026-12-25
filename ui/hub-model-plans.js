// The plans of the Hub's items (hub-model.js): the open issue one belongs to, whether one is over,
// and whether its repository shows.

import { selectedUnpublishedSubIssues } from "./plan-helpers.js";

// How long after a plan's last change GitHub's list may still lack the issue it became.
const PUBLISHED_GRACE_SECS = 60;
// The most issues, and the most pull requests, one read of a repository gives whole
// (src/github.rs, `LIST_LIMIT`): a longer list was cut.
export const LIST_READ = 100;

// How many of `items`, a repository's on the Hub, are of `kind` and in GitHub's list: not one made
// up for a pipeline, or created here since.
export function listedCount(items, kind) {
  return items.filter((item) => item.kind === kind && !item.synthetic && !item.createdHere).length;
}

// Whether `items` surely has every open item of `kind`: one that closed here since may have made
// a list that was cut as short as a whole one.
export function listsAll(items, kind) {
  return listedCount(items, kind) < LIST_READ;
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
// issue closed. Not known while the repository was never read, nor when the list is as long as
// one read gives and may lack an open one. An issue it was published as may also not be listed
// yet just after.
export function planIsOver(plan, repo) {
  const read = repo?.selected ? (repo.lastSynced ?? 0) : 0;
  const listed = () => listsAll(repo.rawItems, "issue");
  // Its issue was open before the plan was made: not listed by a read since, it closed
  // (#297). A read from before the plan may predate the issue itself.
  if (plan.sourceIssue?.number != null) return read > (plan.createdAt ?? Infinity) && listed();
  if (!plan.publishedIssues?.length || selectedUnpublishedSubIssues(plan).length > 0) return false;
  if (read <= (plan.updatedAt ?? 0) + PUBLISHED_GRACE_SECS) return false;

  return listed();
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
