import assert from "node:assert/strict";
import test from "node:test";

import {
  REPO_HUES,
  byRepository,
  compareRepos,
  repoHue,
  repoHues,
  repoOf,
  repoSections,
} from "./line-groups.js";

const lane = (id, group, repoName, more = {}) => ({ id, group, repoName, ...more });
const ids = (lanes) => lanes.map((each) => each.id);

test("a repository's colour is one of the palette's and the same every time", () => {
  for (const name of ["postil", "hippius", "a", "", "Ünïcode"]) {
    const hue = repoHue(name);
    assert.ok(Number.isInteger(hue) && hue >= 1 && hue <= REPO_HUES, `${name}: ${hue}`);
    assert.equal(repoHue(name), hue);
  }
  // Not one colour for all: a few names spread over more than one.
  const hues = new Set(["postil", "hippius", "website", "infra", "docs", "api"].map(repoHue));
  assert.ok(hues.size > 1);
});

test("up to five repositories shown never share a colour, and keep theirs while the list does", () => {
  // Names whose own colours collide: the first by name keeps its own, the other gives way.
  const names = ["web", "api", "infra", "docs", "postil", "hippius", "site", "cli", "app"];
  const [a, b] = names.flatMap((x) =>
    names.filter((y) => x < y && repoHue(x) === repoHue(y)).map((y) => [x, y]),
  )[0];
  const pair = repoHues([b, a]);
  assert.equal(pair.get(a), repoHue(a));
  assert.notEqual(pair.get(b), pair.get(a));
  for (let count = 1; count <= REPO_HUES; count += 1) {
    const shown = names.slice(0, count);
    const hues = repoHues(shown);
    assert.equal(new Set(hues.values()).size, count, shown.join());
    assert.deepEqual(repoHues(shown.toReversed()), hues, "not by the order given");
    for (const hue of hues.values()) assert.ok(hue >= 1 && hue <= REPO_HUES);
  }

  assert.equal(repoHues([...names, "web"]).size, names.length);
});

test("a lane without a repository of its own is the open project's", () => {
  assert.equal(repoOf(lane("a", "done", ""), "postil"), "postil");
  assert.equal(repoOf(lane("a", "you", "web"), "postil"), "web");
  assert.equal(repoOf(lane("a", "done", undefined)), "");
});

test("the open project comes first, then the others by name", () => {
  const order = ["zeta", "Alpha", "postil", "beta"].toSorted((a, b) =>
    compareRepos(a, b, "postil"),
  );
  assert.deepEqual(order, ["postil", "Alpha", "beta", "zeta"]);
  assert.deepEqual(
    ["b", "a"].toSorted((a, b) => compareRepos(a, b)),
    ["a", "b"],
  );
});

test("lanes stand by group, then by repository, else in the order given", () => {
  const lanes = [
    lane("y1", "you", "web"),
    lane("y2", "you", "postil"),
    lane("y3", "you", "web"),
    lane("w1", "work", "api"),
    lane("w2", "work", "postil"),
    lane("d1", "done", ""),
  ];
  assert.deepEqual(ids(byRepository(lanes, "postil")), ["y2", "y1", "y3", "w2", "w1", "d1"]);
});

test("a lane that came from another stays under it, in the other's repository and group", () => {
  const lanes = [
    lane("p", "you", "web"),
    lane("c", "next", "api", { from: "p", shelf: "you" }),
    lane("q", "you", "api"),
  ];
  const ordered = byRepository(lanes, "postil");
  assert.deepEqual(ids(ordered), ["q", "p", "c"]);
  const sections = repoSections(ordered, "postil");
  assert.deepEqual(
    sections.map(({ repo, lanes: inside }) => [repo, ids(inside)]),
    [
      ["api", ["q"]],
      ["web", ["p", "c"]],
    ],
  );
  assert.equal(sections[1].hue, repoHue("web"));
  const hues = new Map([
    ["api", 3],
    ["web", 3],
  ]);
  assert.deepEqual(
    repoSections(ordered, "postil", hues).map(({ hue }) => hue),
    [3, 3],
    "the colours given",
  );
});

test("one repository gives one section, and no lanes none", () => {
  const lanes = [lane("a", "you", "postil"), lane("b", "you", "")];
  assert.deepEqual(
    repoSections(lanes, "postil").map(({ repo }) => repo),
    ["postil"],
  );
  assert.deepEqual(repoSections([], "postil"), []);
});
