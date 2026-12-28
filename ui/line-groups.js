// The repositories inside each of the timeline's groups (line-view.js): with more than one
// repository, a group's lanes stand together by repository, the open project's first and the
// others by name, each under a small head in the repository's own colour. The colour names a
// repository, never a state: it is a muted hue that does not glow (cockpit.css, `.repo-hue-N`).

import { LINE_GROUPS } from "./line-model.js";

// How many colours a repository can have: `--repo-1` to `--repo-5` in app.css.
export const REPO_HUES = 5;

const byName = (a, b) =>
  a.localeCompare(b, undefined, { sensitivity: "base" }) || (a < b ? -1 : a > b ? 1 : 0);

// A repository's own colour, 1 to REPO_HUES, from its name alone, so it stays the same from one
// start to the next and on every machine. Five colours from a hash collide often, though (two
// repositories share one two times in ten), so what is drawn takes repoHues' instead.
export function repoHue(name) {
  // FNV-1a over the name's UTF-16 units.
  let hash = 0x811c9dc5;
  for (let at = 0; at < name.length; at += 1) {
    hash = Math.imul(hash ^ name.charCodeAt(at), 0x01000193) >>> 0;
  }
  return (hash % REPO_HUES) + 1;
}

// The colours of the repositories shown, by name: each takes its own colour (repoHue) unless a
// repository before it by name took that, and then the next one free, so up to REPO_HUES of them
// never share one. The price is that a colour is no longer the name's alone: one that gives way
// keeps its colour only while the list does, and a repository added or dropped can move the
// colour of one after it by name. Past REPO_HUES, colours are shared again.
export function repoHues(names) {
  const hues = new Map();
  const taken = new Set();
  for (const name of [...new Set(names)].toSorted(byName)) {
    let hue = repoHue(name);
    for (let step = 0; step < REPO_HUES && taken.has(hue); step += 1) {
      hue = (hue % REPO_HUES) + 1;
    }

    taken.add(hue);
    hues.set(name, hue);
  }

  return hues;
}

// The repository a lane is of: a finished one from the open project's work tree has no name of
// its own.
export function repoOf(lane, openRepo = "") {
  return lane.repoName || openRepo || "";
}

// The order of the repositories in a group: the open project first, then the others by name, so
// a repository keeps its place while its lanes change state.
export function compareRepos(a, b, openRepo = "") {
  if (a === b) return 0;
  if (openRepo && a === openRepo) return -1;
  if (openRepo && b === openRepo) return 1;

  return byName(a, b);
}

// The repository each of `lanes` stands under, in their order: its own, or that of the lane before
// it that it came from (`from`), whatever its own, so a piece of work is never split.
function reposUnder(lanes, openRepo) {
  const repoById = new Map();

  return lanes.map((lane) => {
    const repo = (lane.from && repoById.get(lane.from)) ?? repoOf(lane, openRepo);
    repoById.set(lane.id, repo);

    return repo;
  });
}

// The lanes as they are drawn and stepped through: by group, then by repository, and otherwise in
// the order given.
export function byRepository(lanes, openRepo = "") {
  const rank = new Map(LINE_GROUPS.map((group, index) => [group.id, index]));
  const repos = reposUnder(lanes, openRepo);
  const keyed = lanes.map((lane, index) => ({
    lane,
    index,
    repo: repos[index],
    group: rank.get(lane.shelf ?? lane.group) ?? LINE_GROUPS.length,
  }));

  return keyed
    .toSorted(
      (a, b) => a.group - b.group || compareRepos(a.repo, b.repo, openRepo) || a.index - b.index,
    )
    .map(({ lane }) => lane);
}

// A group's lanes, already in byRepository's order, cut where the repository changes: one
// section per repository that has a lane there, none empty. `hues` are repoHues'.
export function repoSections(lanes, openRepo = "", hues = new Map()) {
  const sections = [];
  const repos = reposUnder(lanes, openRepo);
  for (const [index, lane] of lanes.entries()) {
    const repo = repos[index];
    const last = sections.at(-1);
    if (last && last.repo === repo) last.lanes.push(lane);
    else sections.push({ repo, hue: hues.get(repo) ?? repoHue(repo), lanes: [lane] });
  }

  return sections;
}
