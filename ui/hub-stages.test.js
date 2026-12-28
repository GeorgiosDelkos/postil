import assert from "node:assert/strict";
import test from "node:test";

import { ARMED_FOR_MS, forgetArmed } from "./second-click.js";
import {
  availableEmbeddedKeyForStage,
  commitsSettled,
  endedStageError,
  endedBeforeElsewhere,
  endedElsewhere,
  endedStageElsewhere,
  fixNoticeOf,
  hasDualPlanModes,
  hasUnpushedStageCommits,
  issueNoticeOf,
  stageCommitsState,
  itemHasPr,
  lastRunSummary,
  ownFixNoticeOf,
  planGateOf,
  prArrivals,
  resolveEmbeddedTarget,
  runToStopOf,
  reviewEmbedsBuild,
  reviewEmbedsWork,
  reviewStageOf,
  reviewStandingOf,
  reviewSubModeFor,
} from "./hub-stages.js";
import { elsewhereMergeId } from "./pipeline-rules.js";
import { buildMergeChecklistStage, summarizeMergeCodeReview } from "./hub-merge-stage.js";
import {
  buildPlanBridgeStage,
  buildEndedBeforeCard,
  buildEndedElsewhereCard,
  buildRunsElsewhereCard,
  buildWaitsElsewhereCard,
  stopElsewhereActs,
} from "./hub-stage-cards.js";
import {
  buildPrReadiness,
  buildReviewStage,
  reviewLightHere,
  reviewStageActs,
} from "./hub-review-stage.js";
import {
  CONFIRM_AFTER_MS,
  markReadyArmKey,
  markReadyAsk,
  markReadyPill,
  markReadyTitle,
  MARK_READY_LABEL,
  MARK_READY_RAN_LABEL,
} from "./mark-ready.js";

// Enough of a page for the builders to draw into: elements that keep their classes, their
// children and their listeners, and say their text. Put in place for `run`, then taken away.
function withPage(run) {
  class FakeNode extends EventTarget {
    constructor(tag) {
      super();
      this.tagName = tag;
      this.children = [];
      this.dataset = {};
      this.style = {};
      this.names = new Set();
      this.said = "";
      this.attrs = {};
    }
    get className() {
      return [...this.names].join(" ");
    }
    set className(value) {
      this.names = new Set(String(value).split(/\s+/).filter(Boolean));
    }
    get classList() {
      const names = this.names;
      return {
        add: (...more) => more.forEach((name) => names.add(name)),
        remove: (...gone) => gone.forEach((name) => names.delete(name)),
        toggle: (name, on) => (on ? names.add(name) : names.delete(name)),
        contains: (name) => names.has(name),
      };
    }
    get textContent() {
      return this.said + this.children.map((child) => child.textContent).join("");
    }
    set textContent(value) {
      this.children = [];
      this.said = String(value);
    }
    get firstChild() {
      return this.children[0] ?? null;
    }
    get lastChild() {
      return this.children.at(-1) ?? null;
    }
    get childNodes() {
      return this.children;
    }
    append(...nodes) {
      for (const node of nodes) {
        this.children.push(typeof node === "string" ? { textContent: node, children: [] } : node);
      }
    }
    prepend(node) {
      this.children.unshift(node);
    }
    setAttribute(name, value) {
      this.attrs[name] = String(value);
    }
    getAttribute(name) {
      return this.attrs[name] ?? null;
    }
    cloneNode() {
      return new FakeNode(this.tagName);
    }
  }
  const saved = [globalThis.document, globalThis.DOMParser];
  globalThis.document = {
    createElement: (tag) => new FakeNode(tag),
    createElementNS: (_space, tag) => new FakeNode(tag),
    importNode: (node) => node,
  };
  globalThis.DOMParser = class {
    parseFromString() {
      return { documentElement: { childNodes: [] } };
    }
  };
  try {
    return run();
  } finally {
    [globalThis.document, globalThis.DOMParser] = saved;
  }
}

// Every node under `node` with class `name`, itself included.
function withClass(node, name) {
  const found = node.names?.has(name) ? [node] : [];
  return found.concat((node.children ?? []).flatMap((child) => withClass(child, name)));
}

const click = (node) => node.dispatchEvent(new Event("click"));

// What a dock offers, the main action marked: its words as they show before it is asked.
const dockOf = (acts) =>
  acts.map((act) => {
    const say = withClass(act, "mark-ready-say")[0]?.textContent ?? act.textContent;
    return act.names.has("dock-main") ? `${say}!` : say;
  });

test("resolveEmbeddedTarget routes local open-notes, plans, and thread stages cleanly", () => {
  const notesItem = { id: "open-notes", kind: "open-notes", isActiveRepo: true };
  assert.deepEqual(resolveEmbeddedTarget(notesItem, { id: "notes" }), {
    kind: "runs",
    key: "open-notes",
    prViewTab: null,
  });

  const planItem = { id: "plan:P1", kind: "plan", plan: { id: "P1" }, isActiveRepo: false };
  assert.deepEqual(resolveEmbeddedTarget(planItem, { id: "draft" }), {
    kind: "plan",
    key: "P1",
    prViewTab: null,
  });

  const issueWithPlan = {
    id: "issue:/other::10",
    kind: "issue",
    isActiveRepo: false,
    plan: { id: "P2" },
  };
  assert.deepEqual(resolveEmbeddedTarget(issueWithPlan, { id: "plan" }), {
    kind: "plan",
    key: "P2",
    prViewTab: null,
  });

  const threadItem = {
    id: "thread:R12",
    kind: "thread",
    threadId: "R12",
    isActiveRepo: true,
    postFixReview: { stages: [{ id: "R13" }] },
  };
  assert.equal(resolveEmbeddedTarget(threadItem, { id: "run" })?.key, "thread:R12");
  assert.equal(resolveEmbeddedTarget(threadItem, { id: "peer_review" })?.key, "thread:R12:review");
  assert.equal(resolveEmbeddedTarget(threadItem, { id: "apply_or_pr" })?.key, "thread:R12");
});

test("resolveEmbeddedTarget mounts active-repo Issue stages and falls back for other repos", () => {
  const issue = {
    id: "issue:/repo::42",
    kind: "issue",
    isActiveRepo: true,
    hubItem: { kind: "issue", number: 42 },
    linkedPrItem: { kind: "pullRequest", number: 99 },
    pipeline: {
      id: "R10",
      status: "awaitingGate",
      stages: [{ kind: "plan" }, { kind: "planJudge" }, { kind: "implement" }],
      pullRequest: { url: "https://github.com/o/r/pull/99", state: "open" },
    },
    prReviewPipeline: { id: "R20", status: "completed", writablePr: false },
  };

  assert.equal(resolveEmbeddedTarget(issue, { id: "triage" }), null);
  assert.equal(resolveEmbeddedTarget(issue, { id: "plan" })?.key, "pipeline:R10");
  assert.equal(resolveEmbeddedTarget(issue, { id: "implement" })?.key, "pipeline:R10");
  // Already has a linkedPrItem -> open_pr stays native summary card.
  assert.equal(resolveEmbeddedTarget(issue, { id: "open_pr" }), null);
  // review_ci embeds PR review pipeline with review tab unless user toggled to "ci": a review of
  // the pull request is the review, so Review opens on it.
  assert.equal(reviewSubModeFor(issue, { id: "review_ci" }), "embedded");
  assert.equal(reviewEmbedsBuild(issue), false);
  const rev = resolveEmbeddedTarget(issue, { id: "review_ci" });
  assert.equal(rev?.key, "pipeline:R20");
  assert.equal(rev?.prViewTab, "review");
  assert.equal(resolveEmbeddedTarget(issue, { id: "review_ci" }, { reviewSubMode: "ci" }), null);

  // One that does not run here cannot be shown: Review then opens on its own page, not on the
  // build that would be embedded in its place.
  const elsewhere = { localPipelineIds: new Set(["R10"]) };
  assert.equal(reviewEmbedsBuild(issue, elsewhere), true);
  assert.equal(reviewSubModeFor(issue, { id: "review_ci" }, elsewhere), "ci");

  // merge defaults to native checklist, switches to embedded PR controls on demand.
  assert.equal(resolveEmbeddedTarget(issue, { id: "merge" }), null);
  assert.equal(
    resolveEmbeddedTarget(issue, { id: "merge" }, { mergeSubMode: "embedded" })?.key,
    "pipeline:R10",
  );
  assert.equal(availableEmbeddedKeyForStage(issue, { id: "merge" }), "pipeline:R10");

  // Non-active repository never mounts active-repo runsView.
  const remoteIssue = { ...issue, isActiveRepo: false };
  assert.equal(resolveEmbeddedTarget(remoteIssue, { id: "plan" }), null);
  assert.equal(resolveEmbeddedTarget(remoteIssue, { id: "implement" }), null);
  assert.equal(resolveEmbeddedTarget(remoteIssue, { id: "review_ci" }), null);
  assert.equal(availableEmbeddedKeyForStage(remoteIssue, { id: "review_ci" }), null);
});

test("resolveEmbeddedTarget routes PR fix, review_ci, and merge stages cleanly", () => {
  const pr = {
    id: "pr:/repo::7",
    kind: "pr",
    isActiveRepo: true,
    hubItem: { kind: "pullRequest", number: 7 },
    pipeline: { id: "R30", status: "running", writablePr: true },
  };
  assert.equal(resolveEmbeddedTarget(pr, { id: "fix" })?.key, "pipeline:R30");
  const rev = resolveEmbeddedTarget(pr, { id: "review_ci" });
  assert.equal(rev?.key, "pipeline:R30");
  assert.equal(rev?.prViewTab, null);
  assert.equal(
    resolveEmbeddedTarget(pr, { id: "merge" }, { mergeSubMode: "embedded" })?.key,
    "pipeline:R30",
  );
});

test("a pull request an issue's pipeline opened is merged from that pipeline, never from a read-only review", () => {
  const merge = { id: "merge" };
  const embedded = { mergeSubMode: "embedded" };

  // Autopilot built it from the issue and then reviewed it, read-only.
  const pr = {
    id: "pr:/repo::23",
    kind: "pr",
    isActiveRepo: true,
    hubItem: { kind: "pullRequest", number: 23, url: "https://github.com/o/r/pull/23" },
    pipeline: { id: "R58", status: "completed", writablePr: false },
    thread: { id: "R58", mode: "read" },
    openedBy: { id: "R57", status: "completed" },
  };
  assert.equal(availableEmbeddedKeyForStage(pr, merge), "pipeline:R57");
  assert.equal(resolveEmbeddedTarget(pr, merge, embedded)?.key, "pipeline:R57");

  // With nothing that can merge it here, there is no work side to merge from.
  const alone = { ...pr, openedBy: null };
  assert.equal(availableEmbeddedKeyForStage(alone, merge), null);
  assert.equal(resolveEmbeddedTarget(alone, merge, embedded), null);

  // A writable pipeline of its own still comes first.
  const fixing = { ...pr, pipeline: { id: "R60", status: "completed", writablePr: true } };
  assert.equal(availableEmbeddedKeyForStage(fixing, merge), "pipeline:R60");

  // A thread of its own that was discarded or applied merges nothing either.
  const discarded = { ...alone, thread: { id: "R61", mode: "work", state: "discarded" } };
  assert.equal(availableEmbeddedKeyForStage(discarded, merge), null);
  const working = { ...alone, thread: { id: "R61", mode: "work", state: "evicted" } };
  assert.equal(availableEmbeddedKeyForStage(working, merge), "thread:R61");
});

test("the Merge stage leads with one way to merge, and links to GitHub beside it", () => {
  const hubItem = {
    kind: "pullRequest",
    number: 23,
    url: "https://github.com/o/r/pull/23",
    isDraft: false,
    mergeable: "MERGEABLE",
    headOid: "b",
    brief: { headOid: "b", needsReview: false, reason: "A patch update" },
    checks: [{ name: "unit", status: "COMPLETED", conclusion: "SUCCESS" }],
  };
  const pr = {
    id: "pr:/repo::23",
    kind: "pr",
    isActiveRepo: true,
    hubItem,
    prThread: {
      id: "R57",
      state: "open",
      pullRequest: { url: hubItem.url, state: "open", isDraft: false, lastPushed: "a" },
    },
  };
  withPage(() => {
    const merging = buildMergeChecklistStage(pr, {
      canOpenEmbedded: true,
      onOpenEmbeddedControls: () => {},
    });
    assert.deepEqual(dockOf(merging.acts), ["View on GitHub", "Merge…!"]);

    // With the work's merge at hand, Merge merges from here: no way to the work first.
    const direct = buildMergeChecklistStage(pr, {
      canOpenEmbedded: true,
      merge: { id: "R57", record: null, failure: "", run: () => {} },
      onOpenEmbeddedControls: () => {},
    });
    assert.deepEqual(dockOf(direct.acts), ["View on GitHub", "Merge!"]);

    // What needs a review, or was not evaluated, is reviewed first: Merge stays at hand.
    const needed = { ...hubItem.brief, needsReview: true, reason: "Changes a workflow" };
    const older = { ...hubItem.brief, headOid: "a" };
    for (const [brief, light] of [
      [needed, "Needed"],
      [older, "Not evaluated"],
    ]) {
      const first = buildMergeChecklistStage(
        { ...pr, hubItem: { ...hubItem, brief } },
        { merge: { id: "R57", record: null, failure: "", run: () => {} }, onReview: () => {} },
      );
      assert.deepEqual(dockOf(first.acts), ["View on GitHub", "Merge", "Review!"]);
      const values = first.nodes.flatMap((node) => withClass(node, "lamp-value"));
      assert.equal(values[1].textContent, light);
    }

    // An approval GitHub waits for is a review to make, and holds the merge.
    const required = { ...hubItem, brief: needed, reviewDecision: "REVIEW_REQUIRED" };
    const asks = buildMergeChecklistStage(
      { ...pr, hubItem: required },
      { merge: { id: "R57", record: null, failure: "", run: () => {} }, onReview: () => {} },
    );
    assert.deepEqual(dockOf(asks.acts), ["View on GitHub", "Merge", "Review!"]);

    // Reviewed here, the light no longer says that a review is needed.
    const reviewed = {
      ...pr,
      hubItem: { ...hubItem, brief: needed },
      postFixReview: {
        stages: [{ id: "R60", status: "ended", endReason: "end_turn" }],
        outcome: { tone: "done", label: "No findings" },
        findings: [],
      },
    };
    const done = buildMergeChecklistStage(reviewed, {
      merge: { id: "R57", record: null, failure: "", run: () => {} },
    });
    assert.deepEqual(dockOf(done.acts), ["View on GitHub", "Merge!"]);
    const says = done.nodes.flatMap((node) => withClass(node, "lamp-value"));
    assert.equal(says[1].textContent, "Reviewed");

    // Held by GitHub, the merge stays at hand and leads no more.
    const blocked = { ...pr, hubItem: { ...hubItem, mergeState: "BLOCKED" } };
    const held = buildMergeChecklistStage(blocked, {
      merge: { id: "R57", record: null, failure: "", run: () => {} },
    });
    assert.deepEqual(dockOf(held.acts), ["View on GitHub", "Merge"]);

    // No work of Postil's at hand: it is merged from here all the same, by its number.
    const byNumber = { id: "#23", head: "b", record: null, failure: "", run: () => {} };
    const alone = { ...pr, prThread: null };
    const listed = (item, extra) =>
      buildMergeChecklistStage(item, {
        canOpenEmbedded: false,
        merge: byNumber,
        onFixConflicts: () => {},
        ...extra,
      });
    assert.deepEqual(dockOf(listed(alone).acts), ["View on GitHub", "Merge!"]);

    // Conflicts are fixed first, and commits of a thread that is not at hand are not left out.
    const conflicting = { ...alone, hubItem: { ...hubItem, mergeable: "CONFLICTING" } };
    assert.deepEqual(dockOf(listed(conflicting).acts), ["View on GitHub", "Fix conflicts"]);
    const over = { ...conflicting, hubItem: { ...conflicting.hubItem, endedAs: "closed" } };
    assert.deepEqual(dockOf(listed(over).acts), []);
    const unpushed = { ...pr, prThread: { ...pr.prThread, tip: "c" } };
    assert.deepEqual(dockOf(listed(unpushed).acts), []);

    // Merged, as its thread knows before the Hub's list does: no Merge, and no way to one.
    const pullRequest = { ...pr.prThread.pullRequest, state: "merged" };
    const merged = { ...pr, prThread: { ...pr.prThread, pullRequest } };
    assert.deepEqual(dockOf(listed(merged).acts), []);
    assert.deepEqual(dockOf(listed(merged, { canOpenEmbedded: true }).acts), [
      "View on GitHub",
      "Open the work…",
    ]);

    // Nothing to merge it with: the link is under the lights, and never the main action.
    const unlisted = buildMergeChecklistStage(alone, { canOpenEmbedded: false });
    assert.deepEqual(dockOf(unlisted.acts), []);
    const link = unlisted.nodes.flatMap((node) => withClass(node, "pill"));
    assert.deepEqual(dockOf(link), ["View on GitHub"]);
  });
});

test("the Merge stage's Merge merges at its second click, holds back as the thread's does, and says in place why it did not", async () => {
  const hubItem = {
    kind: "pullRequest",
    number: 23,
    url: "https://github.com/o/r/pull/23",
    isDraft: false,
    mergeable: "MERGEABLE",
    headOid: "b",
    brief: { headOid: "b", needsReview: false, reason: "A patch update" },
    checks: [{ name: "unit", status: "COMPLETED", conclusion: "SUCCESS" }],
  };
  const pr = (hub = hubItem, extra = {}) => ({
    id: "pr:/repo::23",
    kind: "pr",
    isActiveRepo: true,
    hubItem: hub,
    prThread: {
      id: "R57",
      state: "open",
      pullRequest: { url: hub.url, state: "open", isDraft: hub.isDraft, lastPushed: "a" },
    },
    ...extra,
  });
  const merges = [];
  const merge = (extra = {}) => ({
    id: "R57",
    record: null,
    failure: "",
    run: () => merges.push("R57"),
    ...extra,
  });
  const build = (item, given = merge()) =>
    buildMergeChecklistStage(item, {
      canOpenEmbedded: true,
      merge: given,
      onMarkReady: () => {},
      onReview: () => {},
      onOpenEmbeddedControls: () => {},
    });
  const mergeOf = (stage) => stage.acts.find((act) => act.textContent.endsWith("Merge"));
  const banners = (stage) => stage.nodes.flatMap((node) => withClass(node, "hub-banner"));

  // One click arms it ("Confirm merge"); the second, once it may be, merges.
  const button = withPage(() => mergeOf(build(pr())));
  assert.equal(button.dataset.focusKey, "dock-main");
  click(button);
  assert.deepEqual(merges, []);
  assert.equal(button.lastChild.textContent, "Confirm merge");

  // A double click's second click is too soon: it merges nothing.
  click(button);
  assert.deepEqual(merges, []);
  await new Promise((done) => setTimeout(done, 450));
  click(button);
  assert.deepEqual(merges, ["R57"]);

  withPage(() => {
    // Failing checks: at hand, not leading, as the thread's Merge while its checks fail.
    const failing = { name: "unit", status: "COMPLETED", conclusion: "FAILURE" };
    const red = build(pr({ ...hubItem, checks: [failing] }));
    assert.deepEqual(dockOf(red.acts), ["View on GitHub", "Merge"]);
    assert.equal(mergeOf(red).disabled, false);

    // Checks still running: the same.
    const running = { name: "unit", status: "IN_PROGRESS", conclusion: null };
    assert.deepEqual(dockOf(build(pr({ ...hubItem, checks: [running] })).acts), [
      "View on GitHub",
      "Merge",
    ]);

    // A draft is marked ready first: Merge waits, disabled, and Mark ready stands by it.
    const draft = build(pr({ ...hubItem, isDraft: true, reviewDecision: "APPROVED" }));
    assert.deepEqual(dockOf(draft.acts), ["View on GitHub", "Merge", "Mark ready!"]);
    assert.equal(mergeOf(draft).disabled, true);
    assert.match(mergeOf(draft).title, /marked ready before it is merged/);

    // Not reviewed either, its three actions leave the dock no room: the link is on the page.
    const unread = build(pr({ ...hubItem, isDraft: true }));
    assert.deepEqual(dockOf(unread.acts), ["Merge", "Mark ready", "Review!"]);
    const links = unread.nodes.flatMap((node) => withClass(node, "pill"));
    assert.deepEqual(dockOf(links), ["View on GitHub"]);

    // Commits to push, or conflicts: the work's dock deals with them, as before.
    const conflicting = build(pr({ ...hubItem, mergeable: "CONFLICTING" }));
    assert.equal(mergeOf(conflicting), undefined);
    assert.deepEqual(dockOf(conflicting.acts), [
      "View on GitHub",
      "Fix conflicts",
      "Merge or push!",
    ]);

    // A refusal from here, and a merge GitHub refused, are said in the stage itself.
    const refused = build(
      pr(),
      merge({ failure: "R57 has commits its pull request does not have" }),
    );
    assert.deepEqual(
      banners(refused).map((node) => node.textContent),
      ["R57 has commits its pull request does not have"],
    );
    const record = { pullRequestWork: { kind: "failed", error: "required checks failed" } };
    const failed = build(pr(), merge({ record }));
    assert.deepEqual(
      banners(failed).map((node) => node.textContent),
      ["PR error: required checks failed"],
    );

    // While it merges, it says so, and Merge waits.
    const merging = build(pr(), merge({ record: { pullRequestWork: { kind: "merging" } } }));
    assert.deepEqual(
      banners(merging).map((node) => node.textContent),
      ["Merging the pull request on GitHub…"],
    );
    assert.equal(mergeOf(merging).disabled, true);
  });
});

test("resolveEmbeddedTarget handles real active-repo PipelineRun (PR on thread) and refuses runsElsewhere/stale pipelines", () => {
  // Real active-repo PipelineRun omits `.pullRequest`; PR metadata lives on `item.thread`.
  const activeIssue = {
    id: "issue:/repo::55",
    kind: "issue",
    isActiveRepo: true,
    hubItem: { kind: "issue", number: 55 },
    linkedPrItem: { kind: "pullRequest", number: 120 },
    pipeline: { id: "R55", status: "completed", stages: [{ kind: "implement" }] },
    thread: {
      id: "R55",
      state: "open",
      tip: "deadbeef",
      pullRequest: {
        url: "https://github.com/o/r/pull/120",
        state: "open",
        isDraft: false,
        lastPushed: "cafebabe",
      },
    },
  };
  const localIds = new Set(["R55"]);
  assert.equal(
    availableEmbeddedKeyForStage(activeIssue, { id: "merge" }, { localPipelineIds: localIds }),
    "pipeline:R55",
  );
  assert.equal(
    resolveEmbeddedTarget(
      activeIssue,
      { id: "merge" },
      { mergeSubMode: "embedded", localPipelineIds: localIds },
    )?.key,
    "pipeline:R55",
  );

  // With only the build to embed, Review opens on its own page: the pull request, not the build
  // again. The build stays one choice away, on the same key the Build stage shows.
  const review = { id: "review_ci" };
  const opens = reviewSubModeFor(activeIssue, review, { localPipelineIds: localIds });
  assert.equal(opens, "ci");
  assert.equal(
    resolveEmbeddedTarget(activeIssue, review, {
      reviewSubMode: opens,
      localPipelineIds: localIds,
    }),
    null,
  );
  const work = resolveEmbeddedTarget(activeIssue, review, {
    reviewSubMode: "embedded",
    localPipelineIds: localIds,
  });
  assert.equal(work?.key, "pipeline:R55");
  assert.equal(
    resolveEmbeddedTarget(activeIssue, { id: "implement" }, { localPipelineIds: localIds })?.key,
    "pipeline:R55",
  );
  assert.equal(hasUnpushedStageCommits(activeIssue), true);

  // `runsElsewhere` or missing from local `pipelineGate` refuses embedding.
  const remoteProcIssue = {
    ...activeIssue,
    pipeline: { id: "R99", status: "running", runsElsewhere: true },
  };
  assert.equal(
    resolveEmbeddedTarget(remoteProcIssue, { id: "implement" }, { localPipelineIds: localIds }),
    null,
  );
  assert.equal(
    resolveEmbeddedTarget(activeIssue, { id: "implement" }, { localPipelineIds: new Set() }),
    null,
  );

  // Dual plan modes: issue with both Hard-Lane Plan Gate and attached Draft Plan switches cleanly.
  const dualPlanIssue = {
    id: "issue:/repo::77",
    kind: "issue",
    isActiveRepo: true,
    plan: { id: "P77" },
    pipeline: { id: "R77", status: "awaitingGate", stages: [{ kind: "plan" }] },
  };
  const dualIds = new Set(["R77"]);
  assert.equal(
    hasDualPlanModes(dualPlanIssue, { id: "plan" }, { localPipelineIds: dualIds }),
    true,
  );
  assert.equal(
    resolveEmbeddedTarget(
      dualPlanIssue,
      { id: "plan" },
      { planSubMode: "gate", localPipelineIds: dualIds },
    )?.kind,
    "runs",
  );
  assert.deepEqual(
    resolveEmbeddedTarget(
      dualPlanIssue,
      { id: "plan" },
      { planSubMode: "plan", localPipelineIds: dualIds },
    ),
    { kind: "plan", key: "P77", prViewTab: null },
  );

  // Issue whose linked PR was opened by a standalone thread (no pipeline) still embeds thread.
  const threadBackedIssue = {
    id: "issue:/repo::88",
    kind: "issue",
    isActiveRepo: true,
    linkedPrItem: { kind: "pullRequest", number: 89 },
    thread: { id: "R88", state: "open" },
  };
  const none = { localPipelineIds: new Set() };
  assert.equal(reviewSubModeFor(threadBackedIssue, { id: "review_ci" }, none), "ci");
  assert.equal(
    resolveEmbeddedTarget(
      threadBackedIssue,
      { id: "review_ci" },
      { reviewSubMode: "embedded", ...none },
    )?.key,
    "thread:R88",
  );
  assert.equal(
    availableEmbeddedKeyForStage(
      threadBackedIssue,
      { id: "review_ci" },
      { localPipelineIds: new Set() },
    ),
    "thread:R88",
  );
});

test("hasUnpushedStageCommits pairs tip with the thread that owns pullRequest and ignores discarded threads", () => {
  const mismatchedPrThread = {
    thread: {
      id: "R1",
      state: "open",
      tip: "same-sha",
      pullRequest: { url: "https://github.com/o/r/pull/1", state: "open", lastPushed: "same-sha" },
    },
    prThread: {
      id: "R2",
      state: "open",
      tip: "unrelated-review-sha",
    },
  };
  assert.equal(hasUnpushedStageCommits(mismatchedPrThread), false);

  const discardedPrThread = {
    prThread: {
      id: "R3",
      state: "discarded",
      tip: "new-local-sha",
      pullRequest: { url: "https://github.com/o/r/pull/1", state: "open", lastPushed: "old-sha" },
    },
  };
  assert.equal(hasUnpushedStageCommits(discardedPrThread), false);

  const activePrThread = {
    prThread: {
      id: "R4",
      state: "open",
      tip: "new-local-sha",
      pullRequest: { url: "https://github.com/o/r/pull/1", state: "open", lastPushed: "old-sha" },
    },
  };
  assert.equal(hasUnpushedStageCommits(activePrThread), true);

  // Pushed onto "old-sha", which GitHub's head still is; moved on from it, read since the
  // push, nothing can be pushed; at the tip, pushed from elsewhere.
  const at = (headOid, headAsOf = 1) => ({
    ...activePrThread,
    kind: "pr",
    hubItem: { headOid, headAsOf },
  });
  assert.equal(stageCommitsState(at("old-sha")), "push");
  assert.equal(stageCommitsState(at("moved-sha")), "outdated");
  assert.equal(hasUnpushedStageCommits(at("moved-sha")), false);
  assert.equal(stageCommitsState(at("moved-sha", null)), "push", "not read since");
  assert.equal(stageCommitsState(at("new-local-sha")), "none");
  const issue = {
    ...activePrThread,
    kind: "issue",
    linkedPrItem: { headOid: "moved-sha", headAsOf: 1 },
  };
  assert.equal(stageCommitsState(issue), "outdated");

  // Another repository's pipeline: its summary says so.
  const summary = (pullRequest) => ({ kind: "pr", pipeline: { pullRequest } });
  assert.equal(stageCommitsState(summary({ state: "open", outOfDate: true })), "outdated");
  assert.equal(stageCommitsState(summary({ state: "open", hasUnpushedCommits: true })), "push");
  assert.equal(stageCommitsState(summary({ state: "open" })), "none");
});

test("summarizeMergeCodeReview requires clean or pushed-fix review before marking green", () => {
  const prHub = { kind: "pullRequest", number: 42, reviewDecision: null, headOid: "sha-2" };
  const prThread = { url: "https://github.com/o/r/pull/42", state: "open", lastPushed: "sha-2" };

  // Post Only with 2 findings (no fix yet) stays attention, never green.
  const postedFindings = summarizeMergeCodeReview(
    {
      submittedPrReview: { verdict: "comment", commentsCount: 2, submittedAt: 100 },
    },
    { prHub, prThread, unpushed: false },
  );
  assert.deepEqual(postedFindings, {
    value: "Review posted · 2 findings",
    tone: "attention",
  });

  // Locally requested changes without a pushed fix stays attention.
  const localRequestChanges = summarizeMergeCodeReview(
    {
      submittedPrReview: { verdict: "requestChanges", commentsCount: 1, submittedAt: 100 },
    },
    { prHub, prThread, unpushed: false },
  );
  assert.deepEqual(localRequestChanges, {
    value: "Changes requested",
    tone: "attention",
  });

  // Clean zero-finding comment review or approve marks done.
  assert.deepEqual(
    summarizeMergeCodeReview(
      { submittedPrReview: { verdict: "comment", commentsCount: 0, submittedAt: 100 } },
      { prHub, prThread, unpushed: false },
    ),
    { value: "Review posted", tone: "done" },
  );

  // Completed & pushed Fix PR after posted review clears findings to done.
  const fixedAndPushed = summarizeMergeCodeReview(
    {
      submittedPrReview: { verdict: "comment", commentsCount: 2, submittedAt: 100 },
      pipeline: { id: "R5", writablePr: true, status: "completed", createdAt: 150 },
      thread: { id: "R5", state: "open", fork: "sha-1", tip: "sha-2", pullRequest: prThread },
    },
    { prHub, prThread, unpushed: false },
  );
  assert.deepEqual(fixedAndPushed, {
    value: "Review posted & fixes pushed",
    tone: "done",
  });

  // Running Fix PR still holds attention until completed and pushed.
  const stillFixing = summarizeMergeCodeReview(
    {
      submittedPrReview: { verdict: "comment", commentsCount: 2, submittedAt: 100 },
      pipeline: { id: "R5", writablePr: true, status: "running", createdAt: 150 },
      thread: { id: "R5", state: "open", fork: "sha-1", tip: "sha-1", pullRequest: prThread },
    },
    { prHub, prThread, unpushed: false },
  );
  assert.deepEqual(stillFixing, {
    value: "Review posted · 2 findings",
    tone: "attention",
  });
});

test("the Review stage opens on the checks when they hold something to fix", () => {
  const failed = { id: "review_ci", state: "failed", byChecks: true };
  const pr = { kind: "pullRequest", number: 7, mergeable: "CONFLICTING", headRefName: "topic" };
  assert.equal(reviewSubModeFor({ kind: "issue", linkedPrItem: pr }, failed), "ci");
  assert.equal(reviewSubModeFor({ kind: "pr", hubItem: pr }, failed), "ci");
  const clear = { ...pr, mergeable: "MERGEABLE" };
  assert.equal(reviewSubModeFor({ kind: "pr", hubItem: clear }, failed), "embedded");
  // An issue with nothing of the pull request's to embed opens on its own page either way.
  assert.equal(reviewSubModeFor({ kind: "issue", linkedPrItem: null }, failed), "ci");
  const reviewedApart = { kind: "issue", linkedPrItem: clear, prReviewPipeline: { id: "R2" } };
  assert.equal(reviewSubModeFor(reviewedApart, failed), "embedded");
  assert.equal(reviewSubModeFor({ ...reviewedApart, linkedPrItem: pr }, failed), "ci");
  const run = { ...failed, byChecks: false };
  assert.equal(reviewSubModeFor({ kind: "pr", hubItem: pr }, run), "embedded", "a run failed");
  assert.equal(reviewSubModeFor({ kind: "pr", hubItem: pr }, undefined), "embedded");
});

test("a pull request that opens for an issue is noticed once, and not on first sight", () => {
  const thread = (pullRequest) => ({ id: "R1", state: "open", pullRequest });
  const issue = (extra = {}) => ({ id: "issue:/r::1", kind: "issue", ...extra });
  const open = { url: "https://github.com/o/r/pull/9", state: "open", isDraft: true };
  assert.equal(itemHasPr(issue()), false);
  assert.equal(itemHasPr(issue({ thread: thread(open) })), true);
  assert.equal(itemHasPr(issue({ linkedPrItem: { kind: "pullRequest", number: 9 } })), true);
  assert.equal(itemHasPr({ id: "pr:/r::9", kind: "pr" }), true);

  const had = new Map();
  // Seen with its pull request already: nothing was shown of it without one.
  assert.deepEqual(prArrivals(had, [issue({ thread: thread(open) })]), []);
  had.clear();
  assert.deepEqual(prArrivals(had, [issue({ thread: thread(null) })]), []);
  assert.deepEqual(prArrivals(had, [issue({ thread: thread(null) })]), []);
  assert.deepEqual(prArrivals(had, [issue({ thread: thread(open) })]), ["issue:/r::1"]);
  assert.deepEqual(prArrivals(had, [issue({ thread: thread(open) })]), [], "once");

  // Its thread forgotten to be read again shows no pull request for a moment: no second arrival.
  const reading = () => true;
  assert.deepEqual(prArrivals(had, [issue({ thread: null })], reading), []);
  assert.deepEqual(prArrivals(had, [issue({ thread: thread(open) })], reading), []);
  // An item gone from the Hub is forgotten, and a pull request's own item never arrives.
  assert.deepEqual(prArrivals(had, [{ id: "pr:/r::9", kind: "pr" }]), []);
  assert.equal(had.size, 0);
});

test("commits GitHub took are told of once, by the thread that held them", () => {
  const pull = (tip, { id = "R3", ...thread } = {}) => ({
    id: "pr:/r::9",
    kind: "pr",
    isActiveRepo: true,
    hubItem: { kind: "pullRequest", number: 9 },
    pipeline: { id, writablePr: true, status: "completed" },
    thread: {
      id,
      state: "open",
      tip,
      pullRequest: { url: "https://github.com/o/r/pull/9", state: "open", lastPushed: "a" },
      ...thread,
    },
  });
  const had = new Map();
  assert.deepEqual(commitsSettled(had, [pull("a")]), [], "nothing waited");
  assert.deepEqual(commitsSettled(had, [pull("b")]), []);
  assert.deepEqual(commitsSettled(had, [{ ...pull("b"), thread: null }]), [], "read again");
  assert.deepEqual(commitsSettled(had, [pull("a")]), ["pr:/r::9"]);
  assert.deepEqual(commitsSettled(had, [pull("a")]), [], "once");

  // Another thread in its place says nothing of it; one discarded has nothing left to push.
  commitsSettled(had, [pull("b")]);
  assert.deepEqual(commitsSettled(had, [pull("a", { id: "R5" })]), []);
  assert.deepEqual(commitsSettled(had, [pull("a")]), ["pr:/r::9"]);
  commitsSettled(had, [pull("b")]);
  assert.deepEqual(commitsSettled(had, [pull("b", { state: "discarded" })]), ["pr:/r::9"]);

  // So does one that was out of date all along.
  const hubItem = { headOid: "c", headAsOf: 1 };
  assert.deepEqual(commitsSettled(had, [{ ...pull("b"), hubItem }]), []);
  assert.deepEqual(commitsSettled(had, [{ ...pull("b", { state: "discarded" }), hubItem }]), [
    "pr:/r::9",
  ]);

  // The commits are of the thread that opened the pull request, whatever became of its review.
  const review = { id: "R5", state: "discarded" };
  const opened = (tip) => ({ ...pull(tip), thread: review, prThread: pull(tip).thread });
  assert.deepEqual(commitsSettled(had, [opened("b")]), []);
  assert.deepEqual(commitsSettled(had, [{ ...opened("b"), prThread: null }]), [], "read again");
  assert.deepEqual(commitsSettled(had, [opened("a")]), ["pr:/r::9"]);

  // Of another repository there is the summary alone, and an issue's work is pushed too.
  const away = (hasUnpushedCommits) => ({
    id: "issue:/api::4",
    kind: "issue",
    isActiveRepo: false,
    pipeline: { id: "R7", pullRequest: { url: "u", state: "open", hasUnpushedCommits } },
  });
  assert.deepEqual(commitsSettled(had, [away(true)]), []);
  assert.deepEqual(commitsSettled(had, [away(false)]), ["issue:/api::4"]);
});

const PR9 = "https://github.com/o/r/pull/9";
const draft9 = { kind: "pullRequest", number: 9, isDraft: true, checks: [], additions: 4 };
// An issue whose thread R1 opened draft #9.
const issue9 = (extra = {}) => ({
  id: "issue:/r::1",
  kind: "issue",
  number: 1,
  isActiveRepo: true,
  linkedPrItem: draft9,
  thread: {
    id: "R1",
    state: "open",
    branch: "postil/r1",
    tip: "b",
    fork: "a",
    pullRequest: { url: PR9, state: "open", isDraft: true, lastPushed: "b" },
  },
  ...extra,
});
const reviewerRun = (id = "R2", status = "ended", entries = []) => ({
  id,
  status,
  agent: "Fake",
  startedAt: 1000,
  entries,
  review: { of: "R1", reviewer: 1, reviewers: 1 },
});
const chainOf = (stage, extra = {}) => ({ stages: [stage], findings: [], ...extra });
const finding = (id, text, word = "not judged") => ({
  id,
  path: "src/a.rs",
  line: 3,
  text,
  verdict: { word, text: "" },
});

test("a review stands as done only when it is of the work as it is and found nothing open", () => {
  const state = (item) => reviewStandingOf(item).state;
  assert.equal(state(null), "none");
  assert.equal(state(issue9()), "none");

  // The work alone, however it ended, is no review of it.
  const built = {
    id: "R1",
    kind: "issue",
    status: "completed",
    stages: [{ kind: "implement", status: "completed" }],
  };
  assert.equal(state(issue9({ pipeline: built })), "none");
  // The settings' reviewers: running, ended, and stopped halfway.
  assert.equal(state(issue9({ postFixReview: chainOf(reviewerRun("R2", "running")) })), "live");
  assert.equal(state(issue9({ postFixReview: chainOf(reviewerRun()) })), "done");
  assert.equal(state(issue9({ postFixReview: chainOf(reviewerRun(), { stopped: true }) })), "none");
  assert.equal(state(issue9({ postFixReview: chainOf(reviewerRun("R2", "failed")) })), "none");

  // Known only by its runs' summaries, its findings were not read: not done yet.
  const unread = chainOf({ id: "R2", status: "ended" });
  assert.equal(state(issue9({ postFixReview: unread })), "none");

  // A turn after the review changed the work: the review is of before it.
  const reviewed = issue9({ postFixReview: chainOf(reviewerRun("R2")) });
  assert.equal(state({ ...reviewed, workAt: 1 }), "done");
  assert.equal(state({ ...reviewed, workAt: 3 }), "stale");

  // What it found is open, until the work is changed after it.
  const found = chainOf(reviewerRun("R2"), { findings: [finding("F1", "too short")] });
  assert.deepEqual(reviewStandingOf(issue9({ postFixReview: found })), {
    state: "open",
    source: "here",
    findings: 1,
    why: "findings",
  });
  assert.equal(state(issue9({ postFixReview: found, workAt: 3 })), "stale");

  // Its judge fixed the ones it accepted, and said why not for the others.
  const judged = (...words) => {
    const findings = words.map((word, at) => finding(`F${at + 1}`, "too short", word));
    return issue9({ postFixReview: chainOf(reviewerRun("R2"), { findings }) });
  };
  assert.equal(state(judged("accepted", "rejected")), "done");
  assert.equal(reviewStandingOf(judged("accepted", "no word", "answered")).findings, 2);
  assert.equal(reviewStandingOf(judged("accepted", "open")).findings, 1);

  // What it fixed is not on GitHub: nothing is done, unless it fixed nothing.
  const moved = { headOid: "c", headAsOf: 9 };
  const elsewhere = (item) => ({
    ...item,
    thread: {
      ...item.thread,
      tip: "b",
      pullRequest: { ...item.thread.pullRequest, lastPushed: "a" },
    },
    linkedPrItem: { ...item.linkedPrItem, ...moved },
  });
  const kept = reviewStandingOf(elsewhere(judged("accepted")));
  assert.deepEqual([kept.state, kept.why], ["open", "unpushed"]);
  assert.equal(state(elsewhere(judged("rejected"))), "done");

  // One reviewer could not be read: what it found is not known.
  const unreadable = judged("accepted");
  unreadable.postFixReview.problems = ["R2: no JSON"];
  assert.equal(state(unreadable), "none");

  // A lane that reviews its own work has not checked it: it is named, and counts for least.
  const reviewedLane = {
    ...built,
    stages: [...built.stages, { kind: "reviewPropose", status: "completed" }],
  };
  assert.equal(state(issue9({ pipeline: reviewedLane })), "lane");

  // It names who reviewed in the lane.
  const byAntigravity = {
    ...built,
    stages: [
      ...built.stages,
      { kind: "reviewPropose", status: "completed", agent: "Antigravity" },
      { kind: "reviewPropose", status: "failed", agent: "Grok" },
    ],
  };
  assert.deepEqual(reviewStandingOf(issue9({ pipeline: byAntigravity })).by, ["Antigravity"]);
  assert.equal(
    state(issue9({ pipeline: reviewedLane, postFixReview: chainOf(reviewerRun()) })),
    "done",
  );

  // The thread speaks for the pull request only when that is the one it opened.
  const other = { ...draft9, number: 12 };
  assert.equal(
    state(issue9({ linkedPrItem: other, postFixReview: chainOf(reviewerRun()) })),
    "none",
  );
  assert.equal(state(issue9({ linkedPrItem: other, pipeline: reviewedLane })), "none");

  // A read-only review of the pull request, running and done; its fix is no review, and one
  // that came after the review makes it a review of before.
  const reader = (status, extra = {}) => ({
    id: "R3",
    kind: "pullRequest",
    status,
    writablePr: false,
    createdAt: 5,
    ...extra,
  });
  assert.equal(state(issue9({ prReviewPipeline: reader("running") })), "live");
  assert.equal(state(issue9({ prReviewPipeline: reader("completed") })), "done");
  assert.equal(state(issue9({ prReviewPipeline: reader("failed") })), "none");
  assert.equal(
    state(issue9({ prReviewPipeline: reader("completed", { findings: [{ id: "F1" }] }) })),
    "open",
  );
  assert.equal(state(issue9({ prReviewPipeline: reader("completed"), workAt: 4 })), "stale");
  const fix = { id: "R4", kind: "pullRequest", status: "completed", writablePr: true };
  assert.equal(state(issue9({ prReviewPipeline: fix })), "none");
  const prItem = (extra) => ({ id: "pr:/r::9", kind: "pr", number: 9, hubItem: draft9, ...extra });
  assert.equal(state(prItem({ pipeline: reader("completed") })), "done");
  assert.equal(state(prItem({ pipeline: fix })), "none");
  assert.equal(
    state(prItem({ pipeline: { ...fix, createdAt: 9 }, prReviewPipeline: reader("completed") })),
    "stale",
  );

  // Posted from here: clean is done, with comments it is open. Decided on GitHub by whoever
  // reviewed it there: approved is done, changes requested is open.
  const posted = (commentsCount) => ({ verdict: "comment", commentsCount });
  assert.equal(state(issue9({ submittedPrReview: posted(0) })), "done");
  assert.equal(state(issue9({ submittedPrReview: posted(2) })), "open");
  const decided = (reviewDecision) => ({ ...draft9, reviewDecision });
  assert.equal(state(issue9({ linkedPrItem: decided("APPROVED") })), "done");
  assert.equal(state(prItem({ hubItem: decided("APPROVED") })), "done");
  assert.deepEqual(reviewStandingOf(issue9({ linkedPrItem: decided("CHANGES_REQUESTED") })), {
    state: "open",
    source: "github",
    findings: 0,
    why: "changes",
  });
  assert.equal(state(issue9({ linkedPrItem: decided("REVIEW_REQUIRED") })), "none");
  // What was found outranks a clean review elsewhere.
  assert.equal(state(issue9({ linkedPrItem: decided("APPROVED"), postFixReview: found })), "open");
});

test("the Review stage's dock leads with what the stage waits for", () => {
  const ids = (acts) => acts.map((act) => (act.main ? `${act.id}!` : act.id));
  const all = { work: true, review: true, findings: true, pr: true, ready: true, merge: true };
  const standing = (state) => ({ state, source: "here", findings: 0, why: null });
  const draft = (next, state = "none", can = all) =>
    ids(reviewStageActs({ next, standing: standing(state), isDraft: true, can }));
  // A fresh draft, one reviewed before the last commits, and one only its lane reviewed:
  // Review is the main action, Mark ready stands by it.
  for (const state of ["none", "stale", "lane"]) {
    assert.deepEqual(draft("review", state), ["ready", "review!"], state);
  }

  assert.deepEqual(draft("wait", "live"), ["ready", "review!"]);
  // Reviewed: marking it ready is next, and the review can be run again.
  assert.deepEqual(draft("ready", "done"), ["review", "ready!"]);
  // What a review found is next: Mark ready never leads over it.
  assert.deepEqual(draft("fix", "open"), ["review", "ready", "findings!"]);
  assert.deepEqual(draft("fix", "open", { ready: true }), ["ready"]);
  // Nothing here can review it: Mark ready is offered, and still does not lead.
  assert.deepEqual(draft("review", "none", { ready: true }), ["ready"]);
  // A fix the checks wait for leads; without one, nothing does.
  assert.deepEqual(draft("fix-ci", "none", { ...all, fix: true }), ["review", "ready", "fix!"]);
  assert.deepEqual(draft("fix-ci"), ["review", "ready"]);
  // A run that asks or still works, and commits to push, are the work's: Mark ready is out.
  assert.deepEqual(draft("respond"), ["work!"]);
  assert.deepEqual(draft("work"), ["work!"]);
  assert.deepEqual(draft("push", "done"), ["review", "work!"]);
  assert.deepEqual(draft("respond", "none", { ready: true, review: true }), []);
  // A review that waits to be posted is posted from the pull request's own item.
  assert.deepEqual(draft("submit"), ["review", "ready", "pr!"]);

  // Ready already: no Mark ready, and the merge leads once that is next.
  const ready = (next, state) =>
    ids(reviewStageActs({ next, standing: standing(state), can: all }));
  assert.deepEqual(ready("review", "none"), ["review!"]);
  assert.deepEqual(ready("wait", "done"), ["review"]);
  assert.deepEqual(ready("merge", "done"), ["review", "merge!"]);
  // Merged or closed: nothing is offered.
  for (const prState of ["merged", "closed"]) {
    assert.deepEqual(reviewStageActs({ next: null, prState, isDraft: true, can: all }), []);
  }
});

test("Mark ready says that it starts CI and reviews nothing", () => {
  assert.equal(MARK_READY_LABEL, "Mark ready (starts CI)");
  for (const state of ["done", "none", "stale", "open", "lane", "live"]) {
    const standing = { state, source: "here", findings: 2, why: "findings" };
    const title = markReadyTitle(standing);
    assert.match(title, /Promotes the draft on GitHub, which starts its CI/);
    assert.match(title, /does not review/);
    assert.equal(/second click confirms/.test(title), state !== "done", state);
    assert.equal(/click again/.test(markReadyAsk(standing)), state !== "done", state);
  }

  assert.match(markReadyTitle({ state: "stale" }), /before the last commits/);
  assert.match(markReadyTitle({ state: "open", why: "changes" }), /Changes were requested/);
  assert.match(markReadyTitle({ state: "lane" }), /Only the lane/);
});

test("Mark ready says nothing of starting CI once the draft's checks ran", () => {
  assert.equal(MARK_READY_RAN_LABEL, "Mark ready");
  for (const state of ["done", "none", "stale"]) {
    const title = markReadyTitle({ state }, true);
    assert.match(title, /^Promotes the draft on GitHub\. Its checks already ran\./);
    assert.match(title, /does not review/);
    assert.doesNotMatch(title, /starts its CI/);
  }
  withPage(() => {
    const sure = markReadyPill({ standing: { state: "done" }, checksRan: true, run: () => {} });
    assert.deepEqual(dockOf([sure]), ["Mark ready"]);

    // Asking first, both wordings still lie in it, so it keeps its width.
    const asks = markReadyPill({ standing: { state: "none" }, checksRan: true, run: () => {} });
    assert.equal(withClass(asks, "mark-ready-say")[0].textContent, "Mark ready");
    assert.match(withClass(asks, "mark-ready-ask")[0].textContent, /click again$/);
    assert.doesNotMatch(asks.title, /starts its CI/);
  });
});

test("Mark ready leads only after a review that is done, and otherwise asks before it acts", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  withPage(() => {
    let now = 0;
    const ran = [];
    const make = (state, main = true) =>
      markReadyPill({
        standing: { state, source: "here", findings: 1, why: "findings" },
        main,
        run: () => ran.push(state),
        clock: () => now,
      });

    // Done: it may lead, and one click runs it.
    const sure = make("done");
    assert.ok(sure.names.has("dock-main") && sure.names.has("is-main"));
    click(sure);
    assert.deepEqual(ran, ["done"]);
    // The same key whether it leads or not: focus given back by key never lands on it from
    // another main button.
    assert.equal(sure.dataset.focusKey, "mark-ready");
    assert.equal(make("done", false).dataset.focusKey, "mark-ready");

    for (const state of ["none", "stale", "open", "lane", "live"]) {
      ran.length = 0;
      const button = make(state);
      assert.ok(!button.names.has("dock-main") && !button.names.has("is-main"), state);
      assert.equal(button.dataset.focusKey, "mark-ready");
      assert.match(withClass(button, "mark-ready-ask")[0].textContent, /click again$/);

      // The first click asks; a second right on it is the same gesture, and does nothing.
      click(button);
      assert.ok(button.names.has("is-armed"), state);
      now += CONFIRM_AFTER_MS - 1;
      click(button);
      assert.deepEqual(ran, [], `${state}: a double click`);
      assert.ok(button.names.has("is-armed"));

      // Holding it down is no answer either.
      button.dispatchEvent(Object.assign(new Event("pointerdown"), { button: 0 }));
      t.mock.timers.tick(ARMED_FOR_MS - 1);
      assert.deepEqual(ran, [], `${state}: a hold`);
      now += 1;
      click(button);
      assert.deepEqual(ran, [state]);
      assert.ok(!button.names.has("is-armed"));
    }

    // Left alone, or the focus gone, the question is taken back: the next click asks again.
    ran.length = 0;
    const left = make("none");
    click(left);
    t.mock.timers.tick(ARMED_FOR_MS);
    assert.ok(!left.names.has("is-armed"), "after a while");
    now += ARMED_FOR_MS;
    click(left);
    assert.ok(left.names.has("is-armed"));
    left.dispatchEvent(new Event("blur"));
    assert.ok(!left.names.has("is-armed"), "on blur");
    now += 1000;
    click(left);
    assert.deepEqual(ran, []);
    now += 1000;
    click(left);
    assert.deepEqual(ran, ["none"]);
  });
});

test("Mark ready drawn again between its two clicks still asks, and its second click answers", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  forgetArmed();
  withPage(() => {
    let now = 0;
    const ran = [];
    const pr = { repoPath: "/r", number: 7 };
    const make = (armKey = markReadyArmKey(pr), standing = { state: "none" }) =>
      markReadyPill({
        standing,
        armKey,
        run: () => ran.push(armKey),
        clock: () => now,
      });

    // The first click asks; a sync that ends draws the dock again before the second.
    click(make());
    now += 100;
    const again = make();
    assert.ok(again.names.has("is-armed"), "drawn again, it still asks");

    // A double click is one gesture, whichever button its second click lands on.
    now += CONFIRM_AFTER_MS - 101;
    click(again);
    assert.deepEqual(ran, []);
    now += 1;
    click(again);
    assert.deepEqual(ran, [markReadyArmKey(pr)]);
    assert.ok(!again.names.has("is-armed"));
    assert.ok(!make().names.has("is-armed"), "answered, it asks nothing of the next draw");

    // Another pull request's Mark ready is not armed by this one's click.
    click(make());
    assert.ok(!make(markReadyArmKey({ repoPath: "/r", number: 8 })).names.has("is-armed"));
    // Nor is the same number in another repository.
    assert.ok(!make(markReadyArmKey({ repoPath: "/s", number: 7 })).names.has("is-armed"));

    // A review that ends between the clicks asks anew: the question shown was never read.
    const asksAnew = make(markReadyArmKey(pr), { state: "open", findings: 2 });
    assert.ok(!asksAnew.names.has("is-armed"), "another question is asked anew");
    now += CONFIRM_AFTER_MS;
    click(asksAnew);
    assert.deepEqual(ran, [markReadyArmKey(pr)], "its first click only asks");

    // Left past the time it asks for, the one drawn again asks once more.
    now += ARMED_FOR_MS;
    const late = make();
    assert.ok(!late.names.has("is-armed"));
    click(late);
    assert.deepEqual(ran, [markReadyArmKey(pr)]);
  });
  forgetArmed();
});

test("the Review stage's Mark ready still asks, drawn again while the Hub reads its pull request", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  forgetArmed();
  withPage(() => {
    const ran = [];
    const can = { onMarkReady: () => ran.push("ready") };
    const readyOf = (item) => {
      const built = buildReviewStage(item, reviewStageOf(item), can);
      return built.acts.find((act) => act.names.has("mark-ready"));
    };
    const byThread = (repoPath = "/r") => issue9({ repoPath, linkedPrItem: null });
    const read = issue9({ repoPath: "/r", linkedPrItem: { ...draft9, repoPath: "/r" } });

    // Asked while only the thread knows of the pull request, it is drawn again as it was, then
    // as the Hub reads it: the same question of the same pull request, still asked.
    click(readyOf(byThread()));
    assert.ok(readyOf(byThread()).names.has("is-armed"), "drawn again, it still asks");
    assert.ok(!readyOf(byThread("/s")).names.has("is-armed"), "not another repository's");
    const answered = readyOf(read);
    assert.ok(answered.names.has("is-armed"), "read by the Hub, it still asks");
    t.mock.timers.tick(CONFIRM_AFTER_MS);
    click(answered);
    assert.deepEqual(ran, ["ready"]);
  });
  forgetArmed();
});

test("the Review stage shows the pull request as it stands, and leads with what is next", () => {
  withPage(() => {
    const calls = [];
    const on = (name) => () => calls.push(name);
    const can = {
      onMarkReady: on("ready"),
      onReview: on("review"),
      onOpenReview: on("open-review"),
      onReviewPr: on("pr"),
      onChanges: on("changes"),
      onOpenPr: on("open-pr"),
      onOpenWork: on("work"),
      onMerge: on("merge"),
      nowMs: 4_600_000,
    };
    const draw = (item) => {
      const stage = reviewStageOf(item);
      const built = buildReviewStage(item, stage, can);
      const [head] = built.nodes;
      const rows = built.nodes.flatMap((node) => withClass(node, "sheet-row"));

      return {
        stage,
        head,
        title: withClass(head, "hub-pane-title")[0].textContent,
        review: head.dataset.review,
        rows: rows.map((line) => [line.dataset.row, line.textContent, line.tagName]),
        linked: rows.filter((line) => line.names.has("is-link")).map((line) => line.tagName),
        lamps: built.nodes.some((node) => node.names.has("lamps")),
        dock: dockOf(built.acts),
        acts: built.acts,
      };
    };

    // A fresh draft: not reviewed, said once; one line for the checks that have not run.
    const fresh = draw(issue9());
    assert.equal(fresh.title, "Draft PR #9 · not reviewed");
    assert.equal(fresh.review, "none");
    assert.deepEqual(fresh.dock, ["Mark ready (starts CI)", "Review!"]);
    assert.equal(fresh.lamps, false);
    assert.deepEqual(
      fresh.rows.map(([key]) => key),
      ["changes", "pr", "checks"],
    );
    assert.match(fresh.rows.at(-1)[1], /Not run · CI starts when you mark it ready/);
    assert.match(fresh.head.textContent, /CI starts when you mark it ready/);
    // Only rows that lead somewhere are buttons, and only those look like links.
    assert.deepEqual(fresh.linked, ["button", "button"]);
    assert.equal(fresh.rows.at(-1)[2], "div");
    assert.equal(JSON.stringify(fresh.rows).match(/[Nn]ot reviewed/g), null);

    // Reviewed, and nothing changed since: Mark ready leads, in one click.
    const clean = chainOf(reviewerRun("R2"));
    const reviewed = draw(issue9({ postFixReview: clean, workAt: 1 }));
    assert.equal(reviewed.title, "Draft PR #9 · reviewed");
    assert.deepEqual(reviewed.dock, ["Review again", "Mark ready (starts CI)!"]);
    assert.match(reviewed.rows[0][1], /Review.*Fake · 1h ago/);
    click(reviewed.acts.at(-1));
    assert.deepEqual(calls, ["ready"]);

    // A turn after the review: reviewed before the last commits, Review leads again and Mark
    // ready asks first.
    const stale = draw(issue9({ postFixReview: clean, workAt: 3 }));
    assert.equal(stale.title, "Draft PR #9 · reviewed before the last commits");
    assert.equal(stale.review, "stale");
    assert.deepEqual(stale.dock, ["Mark ready (starts CI)", "Review again!"]);
    assert.equal(stale.stage.headline, "Draft PR · reviewed before the last commits");
    calls.length = 0;
    click(stale.acts[0]);
    assert.deepEqual(calls, [], "asked first");
    assert.match(withClass(stale.acts[0], "mark-ready-ask")[0].textContent, /Review is old/);

    // A review with findings: they are listed, and lead; Mark ready does not.
    const found = chainOf(reviewerRun("R2"), {
      findings: [1, 2, 3, 4, 5, 6, 7].map((n) => finding(`F${n}`, `finding ${n}`)),
    });
    const open = draw(issue9({ postFixReview: found }));
    assert.equal(open.title, "Draft PR #9 · 7 findings open");
    assert.equal(open.stage.next, "fix");
    assert.deepEqual(open.dock, ["Review again", "Mark ready (starts CI)", "See the findings!"]);
    const listed = open.rows.filter(([key]) => key.startsWith("finding"));
    assert.equal(listed.length, 6, "five, and a line for the rest");
    assert.match(listed[0][1], /F1 · finding 1.*src\/a\.rs:3 · not judged/);
    assert.match(listed.at(-1)[1], /and 2 more/);

    // Seven, all but the last fixed: that one is the first listed.
    const words = [
      "accepted",
      "accepted",
      "accepted",
      "accepted",
      "rejected",
      "accepted",
      "no word",
    ];
    const left = chainOf(reviewerRun("R2"), {
      findings: words.map((word, at) => finding(`F${at + 1}`, `finding ${at + 1}`, word)),
    });
    const oneLeft = draw(issue9({ postFixReview: left }));
    assert.equal(oneLeft.title, "Draft PR #9 · 1 finding open");
    assert.match(oneLeft.rows.find(([key]) => key.startsWith("finding"))[1], /F7 · finding 7/);

    // Only the lane reviewed it: said so, and an independent review still leads.
    const laneOnly = draw(
      issue9({
        pipeline: {
          id: "R1",
          kind: "issue",
          status: "completed",
          stages: [{ kind: "reviewPropose", status: "completed" }],
        },
      }),
    );
    assert.equal(laneOnly.title, "Draft PR #9 · reviewed in the lane");
    assert.deepEqual(laneOnly.dock, ["Mark ready (starts CI)", "Review!"]);
    assert.match(withClass(laneOnly.acts[0], "mark-ready-ask")[0].textContent, /Lane review only/);

    // Commits not pushed: the push leads, from the work, and Mark ready is not offered.
    const ahead = issue9({ postFixReview: clean, workAt: 1 });
    ahead.thread = { ...ahead.thread, tip: "c" };
    const unpushed = draw(ahead);
    assert.equal(unpushed.stage.next, "push");
    assert.deepEqual(unpushed.dock, ["Review again", "Push…!"]);
    assert.equal(unpushed.title, "Draft PR #9 · commits not pushed");
    calls.length = 0;
    click(unpushed.acts.at(-1));
    assert.deepEqual(calls, ["work"]);

    // CI ran on the draft (most repositories run it on drafts): nothing says marking it ready
    // starts CI, and the checks are rows, not a line saying they have not run.
    const passed = { name: "unittest", status: "COMPLETED", conclusion: "SUCCESS" };
    const ran = draw(
      issue9({ postFixReview: clean, workAt: 1, linkedPrItem: { ...draft9, checks: [passed] } }),
    );
    assert.deepEqual(ran.dock, ["Review again", "Mark ready!"]);
    assert.match(ran.head.textContent, /its checks already ran/);
    assert.doesNotMatch(ran.head.textContent, /start CI|CI starts/);
    assert.ok(!ran.rows.some(([key]) => key === "checks"));
    const allSkipped = draw(
      issue9({
        linkedPrItem: {
          ...draft9,
          checks: [{ name: "test", status: "COMPLETED", conclusion: "SKIPPED" }],
        },
      }),
    );
    assert.deepEqual(allSkipped.dock, ["Mark ready (starts CI)", "Review!"]);
    assert.match(allSkipped.head.textContent, /CI starts when you mark it ready/);
    assert.equal(ran.lamps, true);
    assert.equal(ran.stage.headline, "Draft PR reviewed · its checks ran · mark it ready");
    assert.match(ran.acts.at(-1).title, /Its checks already ran/);
    const ranFresh = draw(issue9({ linkedPrItem: { ...draft9, checks: [passed] } }));
    assert.deepEqual(ranFresh.dock, ["Mark ready", "Review!"]);
    assert.equal(ranFresh.stage.subline, "Marking it ready does not review");

    // Merged, or closed, by the thread's own record: that is said, and nothing is offered.
    for (const state of ["merged", "closed"]) {
      const over = issue9({ linkedPrItem: null, postFixReview: clean });
      over.thread = { ...over.thread, pullRequest: { url: PR9, state, isDraft: true } };
      const gone = draw(over);
      assert.equal(gone.title, `PR #9 · ${state}`);
      assert.equal(gone.review, state);
      assert.deepEqual(gone.dock, []);
    }
  });
});

test("a pull request's own stages lead with Mark ready only when its Review stage does", () => {
  withPage(() => {
    const prItem = (hubItem, extra = {}) => ({
      id: "pr:/r::9",
      kind: "pr",
      number: 9,
      isActiveRepo: true,
      hubItem,
      ...extra,
    });
    const readinessOf = (item) => {
      const stage = reviewStageOf(item);
      const built = buildPrReadiness(item.hubItem, {
        onMarkReady: () => {},
        standing: stage.review,
        next: stage.next,
      });
      return [stage.headline, dockOf(built.acts)];
    };

    // Approved on GitHub: the headline says to mark it ready, and so does the dock.
    const approved = prItem({ ...draft9, reviewDecision: "APPROVED" });
    assert.deepEqual(readinessOf(approved), [
      "Draft PR reviewed · mark ready to start CI",
      ["Mark ready (starts CI)!"],
    ]);
    assert.deepEqual(readinessOf(prItem(draft9)), [
      "Draft PR open · review before triggering CI",
      ["Mark ready (starts CI)"],
    ]);
    assert.deepEqual(readinessOf(prItem({ ...draft9, reviewDecision: "CHANGES_REQUESTED" })), [
      "Changes requested on GitHub",
      ["Mark ready (starts CI)"],
    ]);

    // The merge checklist reads the same stage.
    const merge = (item) =>
      dockOf(buildMergeChecklistStage(item, { onMarkReady: () => {}, onReview: () => {} }).acts);
    assert.deepEqual(merge(approved), ["Mark ready (starts CI)!"]);
    assert.deepEqual(merge(prItem(draft9)), ["Mark ready (starts CI)", "Review!"]);
    const stale = issue9({ postFixReview: chainOf(reviewerRun("R2")), workAt: 3 });
    assert.deepEqual(merge(stale), ["View on GitHub", "Mark ready (starts CI)", "Review!"]);

    // Checks that ran on the draft: neither side says marking it ready starts CI.
    const checks = [{ name: "unittest", status: "COMPLETED", conclusion: "SUCCESS" }];
    const ranApproved = prItem({ ...draft9, checks, reviewDecision: "APPROVED" });
    assert.deepEqual(readinessOf(ranApproved), [
      "Draft PR reviewed · its checks ran · mark it ready",
      ["Mark ready!"],
    ]);
    assert.deepEqual(readinessOf(prItem({ ...draft9, checks })), [
      "Draft PR open · review it before marking it ready",
      ["Mark ready"],
    ]);
    assert.deepEqual(merge(ranApproved), ["Mark ready!"]);

    // Checks a workflow skipped on the draft, as Postil's own do, did not run: marking it ready
    // still starts CI. One that ran beside them does count.
    const skipped = { name: "test", status: "COMPLETED", conclusion: "SKIPPED" };
    const skippedApproved = prItem({ ...draft9, checks: [skipped], reviewDecision: "APPROVED" });
    assert.deepEqual(readinessOf(skippedApproved), [
      "Draft PR reviewed · mark ready to start CI",
      ["Mark ready (starts CI)!"],
    ]);
    assert.deepEqual(merge(skippedApproved), ["Mark ready (starts CI)!"]);
    const mixed = prItem({ ...draft9, checks: [skipped, ...checks], reviewDecision: "APPROVED" });
    assert.deepEqual(readinessOf(mixed), [
      "Draft PR reviewed · its checks ran · mark it ready",
      ["Mark ready!"],
    ]);
  });
});

test("the Review stage opens on the work while a run asks or still changes it", () => {
  const issue = issue9({ pipeline: { id: "R1", kind: "issue", status: "completed" } });
  const stage = (next) => ({ id: "review_ci", state: "attention", next });
  assert.equal(reviewSubModeFor(issue, stage("review")), "ci");
  assert.equal(reviewSubModeFor(issue, stage("push")), "ci");
  assert.equal(reviewSubModeFor(issue, stage("respond")), "embedded");
  assert.equal(reviewSubModeFor(issue, stage("work")), "embedded");
});

test("the Review stage opens on the pull request once a fix of it is pushed", () => {
  const url = "https://github.com/o/r/pull/7";
  const fixedBy = (pipe, more = {}) => ({
    kind: "pr",
    isActiveRepo: true,
    hubItem: { kind: "pullRequest", number: 7, mergeable: "MERGEABLE", headOid: "b", headAsOf: 9 },
    pipeline: { id: "R3", kind: "pullRequest", status: "completed", writablePr: true, ...pipe },
    thread: { id: "R3", state: "open", tip: "b", pullRequest: { url, lastPushed: "b" } },
    ...more,
  });
  const opens = (item, next = "review") => reviewSubModeFor(item, { id: "review_ci", next });
  const fixed = fixedBy({});
  assert.equal(reviewEmbedsWork(fixed), true);
  assert.equal(opens(fixed), "ci");
  assert.equal(opens(fixed, "wait"), "ci");

  // Commits GitHub does not have, to push or made on a head it moved on from, are with the work,
  // and so is a fix of which nothing is known yet.
  const thread = (tip, lastPushed) => ({
    thread: { id: "R3", state: "open", tip, pullRequest: { url, lastPushed } },
  });
  assert.equal(opens(fixedBy({}, thread("c", "b")), "push"), "embedded");
  assert.equal(opens(fixedBy({}, thread("c", "a"))), "embedded", "out of date");
  assert.equal(opens(fixedBy({}, { thread: null })), "embedded", "not read");

  // So is what did not end well, and what a review of the fix found.
  const run = (status, endReason) => ({ latestRun: { id: "R4", status, endReason } });
  const reviewed = (more) => ({ postFixReview: { stages: [{ id: "R5", ...more }] } });
  assert.equal(opens(fixedBy({ status: "failed" })), "embedded");
  assert.equal(opens(fixedBy({}, run("failed"))), "embedded");
  assert.equal(opens(fixedBy({}, run("ended", "cancelled"))), "embedded");
  assert.equal(opens(fixedBy({}, run("running"))), "embedded");
  assert.equal(opens(fixedBy({}, run("ended", "end_turn"))), "ci");
  assert.equal(opens(fixedBy({}, reviewed({ status: "failed" }))), "embedded");
  assert.equal(opens(fixedBy({}, reviewed({ endReason: "cancelled" }))), "embedded");

  const read = fixedBy({ writablePr: false });
  assert.equal(reviewEmbedsWork(read), false);
  assert.equal(opens(read, "submit"), "embedded", "a review is the review");
});

test("a pull request's page says a fix of it is not pushed, and shows the fix when pushing is next", () => {
  const unpushedFix = { pipelineId: "R3", threadId: "R3", agent: "Claude" };
  const item = { id: "pr:/repo::7", kind: "pr", isActiveRepo: true, unpushedFix };
  const waits = { id: "review_ci", next: "push", unpushedFix };
  assert.deepEqual(fixNoticeOf(item, waits), {
    pipelineId: "R3",
    text: "The fix by Claude, not pushed yet",
    shown: true,
    outdated: false,
  });

  // The engineer went back to the page's own pipeline, or opened the fix from another stage.
  const chose = (shown, pipelineId = "R3") => ({ pipelineId, shown });
  assert.deepEqual(fixNoticeOf(item, waits, chose(false)), {
    pipelineId: "R3",
    text: "A fix by Claude is not pushed yet",
    shown: false,
    outdated: false,
  });
  assert.equal(
    fixNoticeOf(item, { id: "merge", next: "push", unpushedFix }, chose(true)).shown,
    true,
  );
  // A choice made of an earlier fix says nothing of this one.
  assert.equal(fixNoticeOf(item, waits, chose(false, "R1")).shown, true);
  assert.equal(
    fixNoticeOf(item, { id: "merge", next: "push", unpushedFix }, chose(true, "R1")).shown,
    false,
  );
  // The page's own pipeline, the newer, has commits to push too: those go first.
  const pullRequest = { state: "open", lastPushed: "a" };
  const ahead = { ...item, thread: { id: "R9", state: "open", tip: "b", pullRequest } };
  assert.equal(fixNoticeOf(ahead, waits).shown, false);
  assert.equal(fixNoticeOf(ahead, waits, chose(true)).shown, true);
  // Until then the fix shows only where its push is what the Review stage waits for.
  for (const stage of [
    { id: "review_ci", next: "respond", unpushedFix },
    { id: "review_ci", next: "push", unpushedFix: null },
    { id: "merge", next: "push", unpushedFix },
    null,
  ]) {
    assert.equal(fixNoticeOf(item, stage).shown, false, JSON.stringify(stage));
  }

  assert.equal(
    fixNoticeOf({ ...item, unpushedFix: { pipelineId: "R3", agent: "" } }, waits, chose(false))
      .text,
    "A fix by an agent is not pushed yet",
  );

  // A fix made on a head the pull request moved on from is out of date, whatever leads.
  const stale = { ...item, unpushedFix: { ...unpushedFix, outdated: true } };
  assert.deepEqual(fixNoticeOf(stale, { id: "review_ci", next: "merge", unpushedFix }), {
    pipelineId: "R3",
    text: "An earlier fix by Claude is out of date: the pull request moved on after it",
    shown: false,
    outdated: true,
  });
  assert.equal(
    fixNoticeOf(stale, waits, chose(true)).text,
    "The earlier fix by Claude, out of date: the pull request moved on after it",
  );
  // The work that opened the pull request is no fix of it.
  const opener = { ...stale, unpushedFix: { ...stale.unpushedFix, opened: true } };
  assert.equal(
    fixNoticeOf(opener, null).text,
    "The work by Claude is out of date: the pull request moved on after it",
  );
  // No fix waits, or its thread is another repository's, which this window cannot show.
  assert.equal(fixNoticeOf({ ...item, unpushedFix: null }, waits), null);
  assert.equal(fixNoticeOf({ ...item, isActiveRepo: false }, waits), null);
  assert.equal(fixNoticeOf(null, waits), null);
});

test("a pull request's Review stage says its last fix is out of date, while that is not shown", () => {
  const stage = { id: "review_ci" };
  const itemAt = (head, extra = {}) => ({
    kind: "pr",
    isActiveRepo: true,
    hubItem: { headOid: head, headAsOf: 2 },
    pipeline: { id: "R3", status: "completed", writablePr: true },
    thread: {
      id: "R3",
      state: "open",
      tip: "b",
      pullRequest: { state: "open", lastPushed: "a", lastPushedAt: 1 },
    },
    ...extra,
  });
  assert.deepEqual(ownFixNoticeOf(itemAt("c"), stage, false), {
    pipelineId: "R3",
    text: "The last fix is out of date: the pull request moved on after it",
    shown: false,
    outdated: true,
    own: true,
  });
  assert.equal(ownFixNoticeOf(itemAt("c"), stage, true), null);
  assert.equal(ownFixNoticeOf(itemAt("c"), { id: "merge" }, false), null);
  // Not pushed yet, or on GitHub already.
  assert.equal(ownFixNoticeOf(itemAt("a"), stage, false), null);
  assert.equal(ownFixNoticeOf(itemAt("b"), stage, false), null);

  // At work again, merged, of a review that only reads, or on an issue's page.
  const { thread } = itemAt("c");
  const merged = { ...thread, pullRequest: { ...thread.pullRequest, state: "merged" } };
  for (const extra of [
    { liveRun: { id: "R4", status: "running" } },
    { pipeline: { id: "R3", status: "running", writablePr: true } },
    { pipeline: { id: "R3", status: "completed", writablePr: false } },
    { thread: merged },
    { kind: "issue", hubItem: null, linkedPrItem: itemAt("c").hubItem },
  ]) {
    assert.equal(ownFixNoticeOf(itemAt("c", extra), stage, false), null, JSON.stringify(extra));
  }
});

// #245: an issue of another repository whose pipeline waits at its Plan Gate, a Planning Mode
// plan attached to it too. The Plan stage leads to that gate, not into the attached plan.
test("a Plan Gate of another repository leads there before an attached plan", () => {
  const issue = {
    id: "issue:/other::7",
    kind: "issue",
    isActiveRepo: false,
    repoName: "other",
    number: 7,
    plan: { id: "P3", status: "ready" },
    pipeline: {
      id: "R40",
      status: "awaitingGate",
      currentStage: 1,
      stages: [{ kind: "plan" }, { kind: "planJudge" }, { kind: "implement" }],
    },
  };
  const plan = { id: "plan" };
  assert.deepEqual(planGateOf(issue), { pipe: issue.pipeline, here: false });
  assert.equal(resolveEmbeddedTarget(issue, plan), null);
  assert.equal(hasDualPlanModes(issue, plan), true);
  // Asked for, the attached plan is still there.
  assert.equal(resolveEmbeddedTarget(issue, plan, { planSubMode: "plan" })?.key, "P3");

  withPage(() => {
    let switched = 0;
    const card = buildPlanBridgeStage(issue, {
      onSwitchRepo: () => (switched += 1),
    });
    assert.match(card.nodes[0].textContent, /The plan waits in other/);
    assert.deepEqual(dockOf(card.acts), ["Switch to other!"]);
    click(card.acts[0]);
    assert.equal(switched, 1);
  });

  // A pipeline of another repository past its plan (or never planned) does not take the stage.
  const building = {
    ...issue,
    pipeline: { ...issue.pipeline, status: "running", currentStage: 2 },
  };
  assert.equal(planGateOf(building), null);
  assert.equal(resolveEmbeddedTarget(building, plan)?.key, "P3");
  assert.equal(hasDualPlanModes(building, plan), false);
  // One that closed on GitHub is offered no plan, which would start work on it.
  withPage(() => {
    const planActs = (closedOnGitHub) => {
      const own = { ...issue, isActiveRepo: true, pipeline: null, hubItem: { closedOnGitHub } };

      return dockOf(buildPlanBridgeStage(own, {}).acts);
    };
    assert.deepEqual(planActs(false), ["Make a plan!"]);
    assert.deepEqual(planActs(true), []);
  });

  // With no plan attached, its Plan stage does not say a plan waits there.
  withPage(() => {
    const card = buildPlanBridgeStage({ ...building, plan: null }, { onSwitchRepo() {} });
    assert.match(card.nodes[0].textContent, /It runs in other/);
    assert.doesNotMatch(card.nodes[0].textContent, /plan waits/);
    const easy = {
      ...building,
      plan: null,
      pipeline: { id: "R41", status: "completed", stages: [{ kind: "implement" }] },
    };
    const [done] = buildPlanBridgeStage(easy, {}).nodes;
    assert.match(done.textContent, /Built in other/);
    assert.match(done.title, /R41 is done there, .*Switch to it to see its work/);
    // Its Plan stage is not where an Easy lane ended, but it is not said to run either.
    for (const [status, title, then] of [
      ["stopped", /Stopped in other/, /R41 stopped there/],
      ["failed", /Failed in other/, /R41 failed there/],
    ]) {
      const ended = { ...easy, pipeline: { ...easy.pipeline, status } };
      const [head] = buildPlanBridgeStage(ended, {}).nodes;
      assert.match(head.textContent, title);
      assert.match(head.title, then);
      assert.doesNotMatch(`${head.textContent} ${head.title}`, /runs/);
    }
    // One discarded there left nothing: the issue has no plan, and one can be made.
    const discarded = {
      ...easy,
      hubItem: { number: 41 },
      pipeline: { ...easy.pipeline, threadState: "discarded" },
    };
    const none = buildPlanBridgeStage(discarded, { onPlanIssue() {}, onSwitchRepo() {} });
    assert.match(none.nodes[0].textContent, /No plan/);
    assert.deepEqual(dockOf(none.acts), ["Make a plan!"]);
    const waiting = buildPlanBridgeStage({ ...issue, plan: null }, {});
    assert.match(waiting.nodes[0].textContent, /The plan waits in other/);
  });

  // One drafting its plan there does.
  const drafting = {
    ...issue,
    pipeline: { ...issue.pipeline, status: "running", currentStage: 0 },
  };
  assert.deepEqual(planGateOf(drafting), { pipe: drafting.pipeline, here: false });

  // In the open project, the gate is embedded as before.
  const here = { ...issue, isActiveRepo: true };
  assert.equal(resolveEmbeddedTarget(here, plan)?.key, "pipeline:R40");
  assert.deepEqual(planGateOf(here, new Set(["R40"])), { pipe: here.pipeline, here: true });
  assert.equal(planGateOf(here, new Set()), null);
});

// #359 said so of a lane that failed or stopped: one done, or that left a decision, runs no
// more either.
test("another repository's lane that is done or needs a decision is not said to run", () => {
  const item = { kind: "issue", repoName: "other", repoPath: "/other" };
  withPage(() => {
    for (const [status, title, then] of [
      ["completed", /Built in other/, /is done there.*to see its work/],
      ["needsDecision", /Needs your decision in other/, /stopped there for your decision.*decide/],
    ]) {
      const pipeline = { id: "R30", lane: "easy", status, activeRunId: null };
      const card = buildRunsElsewhereCard(
        { ...item, pipeline },
        { onSwitchRepo() {}, onStop() {}, onTriage() {} },
      );
      const [head] = card.nodes;
      assert.match(head.textContent, title);
      assert.match(head.title, then);
      assert.doesNotMatch(`${head.textContent} ${head.title}`, /It runs in|Stop it/);
      assert.deepEqual(dockOf(card.acts), ["Triage", "Switch to other!"]);
    }
  });
});

test("another repository's lane that needs a decision says what it asks", () => {
  const asked = (decision, status = "needsDecision") =>
    withPage(() =>
      buildRunsElsewhereCard(
        {
          kind: "issue",
          repoName: "other",
          repoPath: "/other",
          pipeline: { id: "R30", lane: "easy", status, decision },
        },
        { onSwitchRepo() {}, onStop() {}, onTriage() {} },
      )
        .nodes.slice(1)
        .map((node) => node.textContent),
    );

  const reason = "The issue names no store";
  assert.deepEqual(asked({ reason, questions: ["Where do tokens live?", "Who makes them?"] }), [
    "Where do tokens live? Who makes them?",
  ]);
  assert.deepEqual(asked({ reason, questions: [] }), [reason]);
  assert.deepEqual(asked(undefined), []);
});

// #340: what runs in another repository is stopped in place, asking once more.
test("a run of another repository is stopped from its item, after a second click", (t) => {
  const running = { id: "R30", lane: "easy", status: "running", activeRunId: "R31" };
  const item = { kind: "issue", repoName: "other", repoPath: "/other", pipeline: running };
  assert.equal(runToStopOf(item), "R31");
  const waiting = { runId: "R32", kind: "question", title: "Which?" };
  assert.equal(runToStopOf({ ...item, pipeline: { ...running, waiting } }), "R32");
  assert.equal(runToStopOf({ ...item, isActiveRepo: true }), null);
  assert.equal(runToStopOf({ ...item, pipeline: { ...running, runsElsewhere: true } }), null);
  assert.equal(runToStopOf({ ...item, pipeline: { ...running, status: "awaitingGate" } }), null);
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  forgetArmed();
  withPage(() => {
    const stopped = [];
    const card = buildRunsElsewhereCard(item, {
      onSwitchRepo: () => {},
      onStop: (runId) => stopped.push(runId),
      onTriage: () => {},
    });
    assert.match(card.nodes[0].textContent, /It runs in other/);
    assert.deepEqual(dockOf(card.acts), ["Stop", "Triage", "Switch to other!"]);
    click(card.acts[0]);
    assert.deepEqual(stopped, [], "the first click only asks");
    t.mock.timers.tick(CONFIRM_AFTER_MS);
    click(card.acts[0]);
    assert.deepEqual(stopped, ["R31"]);

    // Nothing to stop once it ended there, or without a way to.
    const idle = buildRunsElsewhereCard(
      { ...item, pipeline: { ...running, status: "stopped" } },
      {
        onStop: () => {},
      },
    );
    assert.deepEqual(dockOf(idle.acts), []);
    assert.deepEqual(dockOf(buildRunsElsewhereCard(item, {}).acts), []);

    // A run that waits there is stopped as well as answered.
    const asks = buildWaitsElsewhereCard(
      { ...item, pipeline: { ...running, waiting } },
      () => {},
      () => {},
      (runId) => stopped.push(runId),
    );
    assert.deepEqual(dockOf(asks.acts), ["Stop", "Switch to other", "Answer!"]);

    // A pull request's fix, or a review, that runs there is stopped as well (its Fix stage,
    // its Triage and Review and CI stages' docks).
    const fix = { ...item, kind: "pr", pipeline: { ...running, activeRunId: "R33" } };
    const acts = stopElsewhereActs(fix, (runId) => stopped.push(runId));
    assert.deepEqual(dockOf(acts), ["Stop"]);
    t.mock.timers.tick(CONFIRM_AFTER_MS);
    click(acts[0]);
    t.mock.timers.tick(CONFIRM_AFTER_MS);
    click(acts[0]);
    assert.equal(stopped.at(-1), "R33");
    assert.deepEqual(
      stopElsewhereActs({ ...fix, isActiveRepo: true }, () => {}),
      [],
    );
    assert.deepEqual(stopElsewhereActs(fix, null), []);
  });
  forgetArmed();
});

// #337: another repository's stopped pipeline runs nowhere; its stage says so and retries in place.
test("a pipeline stopped in another repository says so where it stopped, with Retry", () => {
  const pipeline = { id: "R21", lane: "easy", status: "stopped", threadState: "open" };
  const item = { kind: "issue", repoName: "other", isActiveRepo: false, pipeline };
  const implement = { id: "implement" };
  assert.equal(endedElsewhere(item, implement), true);
  // An Easy lane has no plan of its own: its Plan stage is not where it stopped.
  assert.equal(endedElsewhere(item, { id: "plan" }), false);

  // A Hard lane says so on the stage where it ended, and keeps the Plan it passed.
  const hardStages = [
    { kind: "plan", status: "done" },
    { kind: "planJudge", status: "done" },
    { kind: "implement", status: "pending" },
  ];
  const hard = (currentStage) => ({
    ...item,
    pipeline: { ...pipeline, lane: "hard", currentStage, stages: hardStages },
  });
  assert.equal(endedElsewhere(hard(0), { id: "plan" }), true);
  assert.equal(endedElsewhere(hard(0), implement), false);
  // A plan attached to the issue as well does not hide where the lane ended.
  assert.equal(endedElsewhere({ ...hard(0), plan: { id: "P1" } }, { id: "plan" }), true);
  assert.equal(endedElsewhere(hard(2), { id: "plan" }), false);
  assert.equal(endedElsewhere(hard(2), implement), true);
  assert.equal(endedElsewhere(item, { id: "triage" }), false);
  assert.equal(endedElsewhere({ ...item, isActiveRepo: true }, implement), false);
  const running = { ...item, pipeline: { ...pipeline, status: "running" } };
  assert.equal(endedElsewhere(running, implement), false);
  withPage(() => {
    const pressed = [];
    const card = buildEndedElsewhereCard(item, {
      onRetry: () => pressed.push("retry"),
      onSwitchRepo: () => pressed.push("switch"),
      onTriage: () => pressed.push("triage"),
    });
    assert.match(card.nodes[0].textContent, /Stopped in other/);
    assert.doesNotMatch(card.nodes[0].textContent, /runs in/);
    assert.deepEqual(dockOf(card.acts), ["Switch to other", "Retry!"]);
    click(card.acts[1]);
    click(card.acts[0]);
    assert.deepEqual(pressed, ["retry", "switch"]);
    const failed = { ...item, pipeline: { ...pipeline, status: "failed" } };
    assert.match(buildEndedElsewhereCard(failed, {}).nodes[0].textContent, /Failed in other/);

    // Its thread ended since: no Retry, a new lane instead.
    const applied = { ...item, pipeline: { ...pipeline, threadState: "applied" } };
    const ended = buildEndedElsewhereCard(applied, {
      onRetry: () => pressed.push("retry"),
      onTriage: () => pressed.push("triage"),
    });
    assert.deepEqual(dockOf(ended.acts), ["Switch to other", "Pick a lane!"]);
  });
});

// #380: another repository's stage stopped as nobody answered says so where Next lands.
test("a lane that failed in another repository says why on its card", () => {
  const error =
    "needs you: nobody answered its agent's question \u201cWhich colour?\u201d within 30 min, so the stage was stopped.\nRetry runs it again";
  const pipeline = {
    id: "R20",
    lane: "easy",
    status: "failed",
    threadState: "open",
    currentStage: 0,
    stages: [{ kind: "implement", label: "Implementer", status: "failed", error }],
  };
  const item = { kind: "issue", repoName: "api", isActiveRepo: false, pipeline };
  assert.equal(endedStageError(pipeline), error);
  assert.equal(endedStageError({ ...pipeline, currentStage: 3 }), error);
  assert.equal(endedStageError({ ...pipeline, stages: [{ kind: "implement" }] }), null);
  withPage(() => {
    const card = buildEndedElsewhereCard(item, { onRetry: () => {} });
    const why = card.nodes[1];
    assert.equal(why.textContent, error.split("\n")[0]);
    assert.equal(why.title, error);
    const quiet = buildEndedElsewhereCard({ ...item, pipeline: { ...pipeline, stages: [] } }, {});
    assert.equal(quiet.nodes.length, 1);
  });
});

// #297: a pipeline is named by its first run, which is often the run that asks: "R5 · R5".
test("a run that waits in another repository is named once when it is its pipeline's first", () => {
  const card = (runId) =>
    withPage(() =>
      buildWaitsElsewhereCard({
        repoName: "other",
        pipeline: { id: "R5", waiting: { runId, kind: "question", title: "Which?" } },
      }),
    );
  const parts = (built) => withClass(built.nodes[0], "hero-part").map((node) => node.textContent);
  assert.deepEqual(parts(card("R5")), ["·Question: Which?", "·R5"]);
  assert.deepEqual(parts(card("R7")), ["·Question: Which?", "·R7", "·R5"]);
  // Its hover text names it once too (#311).
  assert.match(card("R5").nodes[0].title, /^Run R5 waits for you\. /);
  assert.match(card("R7").nodes[0].title, /^Run R7 of pipeline R5 waits for you\. /);
});

test("a run that waits in another repository is said, with the way there", () => {
  const item = {
    repoName: "other",
    pipeline: {
      id: "R1",
      waiting: { runId: "R2", kind: "question", title: "400 or 422?", agent: "Fake" },
    },
  };
  withPage(() => {
    let switched = 0;
    const card = buildWaitsElsewhereCard(item, () => (switched += 1));
    assert.match(card.nodes[0].textContent, /Waits for your answer in other/);
    assert.match(card.nodes[0].textContent, /Question: 400 or 422\?/);
    assert.deepEqual(dockOf(card.acts), ["Switch to other!"]);
    click(card.acts[0]);
    assert.equal(switched, 1);
    const permission = { ...item.pipeline.waiting, kind: "permission", title: "Edit a.rs" };
    const asked = buildWaitsElsewhereCard({ ...item, pipeline: { id: "R1", waiting: permission } });
    assert.match(asked.nodes[0].textContent, /Permission needed: Edit a.rs/);
  });
});

// #302: what waits in another repository is answered over the Hub; switching stays, second.
test("a run that waits in another repository is answered in place, switching optional", () => {
  const item = {
    repoName: "other",
    pipeline: {
      id: "R1",
      waiting: { runId: "R2", kind: "permission", title: "Edit a.rs", agent: "Fake" },
    },
  };
  withPage(() => {
    const pressed = [];
    const card = buildWaitsElsewhereCard(
      item,
      () => pressed.push("switch"),
      () => pressed.push("answer"),
    );
    assert.deepEqual(dockOf(card.acts), ["Switch to other", "Answer!"]);
    assert.match(card.nodes[0].title, /Answer it here, or switch to other/);
    click(card.acts[1]);
    click(card.acts[0]);
    assert.deepEqual(pressed, ["answer", "switch"]);
  });

  // A plan at its gate there is read and approved over the Hub too.
  const gated = {
    id: "issue:/other::7",
    kind: "issue",
    isActiveRepo: false,
    repoName: "other",
    number: 7,
    plan: null,
    pipeline: {
      id: "R40",
      status: "awaitingGate",
      currentStage: 1,
      stages: [{ kind: "plan" }, { kind: "planJudge" }, { kind: "implement" }],
    },
  };
  withPage(() => {
    const pressed = [];
    const card = buildPlanBridgeStage(gated, {
      onSwitchRepo: () => pressed.push("switch"),
      onReviewGate: () => pressed.push("read"),
    });
    assert.match(card.nodes[0].textContent, /The plan waits in other/);
    assert.deepEqual(dockOf(card.acts), ["Switch to other", "Read the plan!"]);
    click(card.acts[1]);
    assert.deepEqual(pressed, ["read"]);

    // One still drafting its plan has nothing to approve yet: the way there alone.
    const drafting = { ...gated, pipeline: { ...gated.pipeline, status: "running" } };
    const draft = buildPlanBridgeStage(drafting, {
      onSwitchRepo: () => {},
      onReviewGate: () => assert.fail("nothing to approve yet"),
    });
    assert.deepEqual(dockOf(draft.acts), ["Switch to other!"]);
  });
});

// Issue #294: a read-only PR review's thread ends once its run does, so the Hub sends
// `threadState: "discarded"` for a review that waits to be submitted.
const prReviewItem = (pipeline) => ({
  kind: "pullRequest",
  number: 10,
  repoPath: "/repos/api",
  pipeline,
});
const finishedReview = (extra = {}) => ({
  id: "R7",
  lane: "easy",
  status: "completed",
  writablePr: false,
  prReviewSubmitted: false,
  threadState: "discarded",
  ...extra,
});

test("a finished PR review that waits to be submitted never reads Discarded", () => {
  const pipe = finishedReview();
  // Another repository open: no timeline item, only what the Hub sends.
  const elsewhere = lastRunSummary(prReviewItem(pipe), pipe, null);
  assert.equal(elsewhere.summaryText, "Easy Lane · Completed — Ready to Submit Review");
  assert.equal(elsewhere.readyForAction, true);

  // Its own repository open, the PR read from its thread: the PR row, never Discarded.
  const selected = {
    kind: "pr",
    thread: { state: "discarded" },
    prThread: {
      pullRequest: { url: "https://github.com/o/api/pull/10", state: "open", isDraft: true },
    },
  };
  const here = lastRunSummary(prReviewItem(pipe), pipe, selected);
  assert.equal(here.summaryText, "Easy Lane · PR #10 (open · draft)");
  assert.equal(here.readyForAction, true);
});

test("a submitted PR review reads Review Submitted, not Discarded", () => {
  const pipe = finishedReview({ prReviewSubmitted: true });
  const summary = lastRunSummary(prReviewItem(pipe), pipe, null);
  assert.equal(summary.summaryText, "Easy Lane · Review Submitted");
  assert.equal(summary.readyForAction, false);
});

test("a finished lane whose thread was discarded or applied still says so", () => {
  const issue = { kind: "issue", number: 4, repoPath: "/repos/api" };
  const discarded = { id: "R2", lane: "middle", status: "completed", threadState: "discarded" };
  assert.equal(
    lastRunSummary(issue, discarded, null).summaryText,
    "Middle Lane · Completed · Discarded",
  );
  const applied = { ...discarded, threadState: "applied" };
  assert.equal(
    lastRunSummary(issue, applied, null).summaryText,
    "Middle Lane · Completed · Applied",
  );

  // A fix to a pull request (writable) whose thread was discarded is discarded.
  const fix = { ...discarded, writablePr: true };
  const pr = prReviewItem(fix);
  assert.equal(lastRunSummary(pr, fix, null).summaryText, "Middle Lane · Completed · Discarded");
});

test("a PR review that failed or was stopped says so, never Discarded", () => {
  for (const [status, said] of [
    ["failed", "Easy Lane · Failed"],
    ["stopped", "Easy Lane · Stopped"],
  ]) {
    const pipe = finishedReview({ status });
    const summary = lastRunSummary(prReviewItem(pipe), pipe, null);
    assert.equal(summary.summaryText, said);
    assert.equal(summary.readyForAction, false);
  }
  // A writable fix that failed and whose thread was discarded since is discarded.
  const fix = finishedReview({ status: "failed", writablePr: true });
  assert.equal(
    lastRunSummary(prReviewItem(fix), fix, null).summaryText,
    "Easy Lane · Failed · Discarded",
  );
});

test("a PR review of a pull request since merged or closed waits for no submission", () => {
  const pipe = finishedReview();
  for (const state of ["merged", "closed"]) {
    const selected = {
      kind: "pr",
      thread: { state: "discarded" },
      prThread: { pullRequest: { url: "https://github.com/o/api/pull/10", state } },
    };
    const summary = lastRunSummary(prReviewItem(pipe), pipe, selected);
    assert.equal(summary.summaryText, `Easy Lane · PR #10 (${state})`);
    assert.equal(summary.readyForAction, false);
  }
});

// #311: a pull request of a repository that is not open is merged in place, from the thread of
// this Postil that opened it, read from its pipeline's summary; "Switch to" is not offered.
test("another repository's pull request is merged from its Merge stage, never by a switch", async () => {
  const hubItem = {
    kind: "pullRequest",
    number: 23,
    url: "https://github.com/o/api/pull/23",
    isDraft: false,
    mergeable: "MERGEABLE",
    headOid: "b",
    brief: { headOid: "b", needsReview: false, reason: "A patch update" },
    checks: [{ name: "unit", status: "COMPLETED", conclusion: "SUCCESS" }],
  };
  const summary = (extra = {}) => ({
    id: "R7",
    status: "completed",
    stages: [],
    threadState: "open",
    pullRequest: { url: hubItem.url, state: "open", isDraft: false },
    ...extra,
  });
  const issue = (pipeline) => ({
    id: "issue:/api::22",
    kind: "issue",
    isActiveRepo: false,
    repoName: "api",
    hubItem: { kind: "issue", number: 22 },
    linkedPrItem: hubItem,
    pipeline,
  });
  // The issue's pipeline that opened the pull request merges it.
  assert.equal(elsewhereMergeId(issue(summary())), "R7");
  // Not one whose thread ended, whose pull request is not open, or that another Postil runs;
  // nor in the open project, whose own threads merge (`availableEmbeddedKeyForStage`).
  assert.equal(elsewhereMergeId(issue(summary({ threadState: "discarded" }))), null);
  assert.equal(elsewhereMergeId(issue(summary({ threadState: undefined }))), null);
  const merged = { url: hubItem.url, state: "merged", isDraft: false };
  assert.equal(elsewhereMergeId(issue(summary({ pullRequest: merged }))), null);
  assert.equal(elsewhereMergeId(issue(summary({ runsElsewhere: true }))), null);
  assert.equal(elsewhereMergeId({ ...issue(summary()), isActiveRepo: true }), null);

  // Nor one whose pull request is another than the one the stage shows.
  const other = { url: "https://github.com/o/api/pull/24", state: "open", isDraft: false };
  assert.equal(elsewhereMergeId(issue(summary({ pullRequest: other }))), null);

  // A pull request's item merges by its writable pipeline, else by the issue's (`openedBy`); a
  // read-only review has nothing to merge with.
  const pr = (pipeline, openedBy = null) => ({
    id: "pr:/api::23",
    kind: "pr",
    isActiveRepo: false,
    repoName: "api",
    hubItem,
    pipeline,
    openedBy,
  });
  assert.equal(elsewhereMergeId(pr(summary({ id: "R9", writablePr: true }))), "R9");
  assert.equal(elsewhereMergeId(pr(summary({ id: "R9" }), summary())), "R7");
  assert.equal(elsewhereMergeId(pr(summary({ id: "R9" }))), null);

  const merges = [];
  const build = (item, extra = {}) =>
    buildMergeChecklistStage(item, {
      canOpenEmbedded: false,
      merge: { id: "R7", record: null, failure: "", run: () => merges.push("R7"), ...extra },
      onSwitchRepo: () => assert.fail("no switch"),
      onReview: () => {},
      onMarkReady: () => {},
    });
  const mergeOf = (stage) => stage.acts.find((act) => act.textContent.endsWith("Merge"));
  const button = withPage(() => {
    const stage = build(issue(summary()));
    assert.deepEqual(dockOf(stage.acts), ["View on GitHub", "Merge!"]);
    return mergeOf(stage);
  });
  // As the open project's: armed at the first click, merged at a second one not too soon.
  click(button);
  assert.equal(button.lastChild.textContent, "Confirm merge");
  await new Promise((done) => setTimeout(done, 450));
  click(button);
  assert.deepEqual(merges, ["R7"]);
  withPage(() => {
    // Under way there, it says so and waits; refused or failed there, it says why in place.
    const busy = build(issue(summary()), { record: { pullRequestWork: { kind: "updating" } } });
    assert.equal(mergeOf(busy).disabled, true);
    const refused = build(issue(summary()), {
      failure: "R7 has commits its pull request does not have",
    });
    assert.match(refused.nodes.map((node) => node.textContent).join(" "), /R7 has commits/);

    // Commits not pushed are pushed from that repository's work: switching stays the way.
    const unpushed = summary({
      pullRequest: { ...summary().pullRequest, hasUnpushedCommits: true },
    });
    const pushFirst = buildMergeChecklistStage(issue(unpushed), {
      canOpenEmbedded: false,
      merge: { id: "R7", record: null, failure: "", run: () => {} },
      onSwitchRepo: () => {},
    });
    assert.deepEqual(dockOf(pushFirst.acts), ["View on GitHub", "Switch to api"]);
  });
});

// #359: the stages after the one where another repository's lane stopped or failed say that
// nothing reached them, and lead back to that stage, never that a draft is ready or it runs.
test("stages after another repository's ended lane say nothing reached them", () => {
  const pipeline = { id: "R12", lane: "easy", status: "failed", threadState: "open" };
  const item = { kind: "issue", repoName: "web", isActiveRepo: false, pipeline };
  const at = (id) => endedBeforeElsewhere(item, { id });
  assert.equal(endedStageElsewhere(item), "implement");
  assert.equal(at("open_pr"), "implement");
  assert.equal(at("implement"), null, "the stage where it ended says so itself");
  assert.equal(at("plan"), null);
  assert.equal(at("review_ci"), null);
  const hard = {
    ...item,
    pipeline: {
      ...pipeline,
      id: "R13",
      lane: "hard",
      status: "stopped",
      currentStage: 0,
      stages: [{ kind: "plan" }, { kind: "planJudge" }, { kind: "implement" }],
    },
  };
  assert.equal(endedBeforeElsewhere(hard, { id: "implement" }), "plan");
  assert.equal(endedBeforeElsewhere(hard, { id: "open_pr" }), "plan");

  // Nothing ended: a running lane, the open project's, or a pull request's.
  const running = { ...item, pipeline: { ...pipeline, status: "running" } };
  assert.equal(endedBeforeElsewhere(running, { id: "open_pr" }), null);
  assert.equal(endedBeforeElsewhere({ ...item, isActiveRepo: true }, { id: "open_pr" }), null);
  assert.equal(endedBeforeElsewhere({ ...item, kind: "pr" }, { id: "open_pr" }), null);

  withPage(() => {
    const jumps = [];
    const openPr = buildEndedBeforeCard(item, { id: "open_pr" }, "implement", {
      onJump: (id) => jumps.push(id),
    });
    const text = openPr.nodes[0].textContent;
    assert.match(text, /No pull request yet/);
    assert.doesNotMatch(text, /Ready|runs in/);
    assert.match(openPr.nodes[0].title, /R12 failed in web at Build, before this stage/);
    assert.match(openPr.nodes[0].title, /Retry it from Build/);
    assert.doesNotMatch(openPr.nodes[0].title, /is done/);
    assert.deepEqual(dockOf(openPr.acts), ["Build!"]);
    click(openPr.acts[0]);
    const build = buildEndedBeforeCard(hard, { id: "implement" }, "plan", {
      onJump: (id) => jumps.push(id),
    });
    assert.match(build.nodes[0].textContent, /Nothing built yet/);
    assert.doesNotMatch(build.nodes[0].textContent, /runs in|Waiting/);
    assert.match(build.nodes[0].title, /R13 stopped in web at Plan/);
    assert.deepEqual(dockOf(build.acts), ["Plan!"]);
    click(build.acts[0]);
    assert.deepEqual(jumps, ["implement", "plan"]);

    // A thread ended since leads to a new lane in Triage, as its hint says, not to a stage
    // without a Retry.
    const applied = { ...item, pipeline: { ...pipeline, threadState: "applied" } };
    const goneBack = buildEndedBeforeCard(applied, { id: "open_pr" }, "implement", {
      onJump: (id) => jumps.push(id),
    });
    assert.doesNotMatch(goneBack.nodes[0].title, /Retry/);
    assert.deepEqual(dockOf(goneBack.acts), ["Pick a lane!"]);
    click(goneBack.acts[0]);
    assert.deepEqual(jumps, ["implement", "plan", "triage"]);
  });
});

// #360: another repository's pull request fix that stopped or failed says so on its Fix
// stage, with Retry in place, as an issue's stage does.
test("another repository's stopped pull request fix says so on its Fix stage, with Retry", () => {
  const pipeline = {
    id: "R14",
    lane: "easy",
    status: "stopped",
    threadState: "open",
    writablePr: true,
  };
  const pr = { kind: "pr", repoName: "api", isActiveRepo: false, pipeline };
  assert.equal(endedStageElsewhere(pr), "fix");
  assert.equal(endedElsewhere(pr, { id: "fix" }), true);
  assert.equal(endedElsewhere(pr, { id: "review_ci" }), false);
  // A review of it, which writes nothing, has no Fix stage.
  assert.equal(endedStageElsewhere({ ...pr, pipeline: { ...pipeline, writablePr: false } }), null);
  assert.equal(endedElsewhere({ ...pr, isActiveRepo: true }, { id: "fix" }), false);
  assert.equal(
    endedElsewhere({ ...pr, pipeline: { ...pipeline, status: "running" } }, { id: "fix" }),
    false,
  );
  withPage(() => {
    const pressed = [];
    const card = buildEndedElsewhereCard(pr, {
      onRetry: () => pressed.push("retry"),
      onSwitchRepo: () => pressed.push("switch"),
    });
    assert.match(card.nodes[0].textContent, /Stopped in api/);
    assert.doesNotMatch(card.nodes[0].textContent, /runs in/);
    assert.deepEqual(dockOf(card.acts), ["Switch to api", "Retry!"]);
    click(card.acts[1]);
    assert.deepEqual(pressed, ["retry"]);
    const discarded = { ...pr, pipeline: { ...pipeline, threadState: "discarded" } };
    const ended = buildEndedElsewhereCard(discarded, { onTriage: () => {} });
    assert.match(ended.nodes[0].title, /start the pull request again/);
  });
});

// A Hard lane of another repository stopped while it planned says so on its Plan stage over
// a plan attached to the issue; the stage's Plan side still shows that plan.
test("a lane stopped while it planned leads its Plan stage over an attached plan", () => {
  const issue = {
    id: "issue:/api::18",
    kind: "issue",
    isActiveRepo: false,
    repoName: "api",
    plan: { id: "P7", status: "ready" },
    pipeline: {
      id: "R13",
      lane: "hard",
      status: "stopped",
      threadState: "open",
      currentStage: 0,
      stages: [{ kind: "plan" }, { kind: "planJudge" }, { kind: "implement" }],
    },
  };
  const plan = { id: "plan" };
  assert.equal(endedElsewhere(issue, plan), true);
  assert.equal(resolveEmbeddedTarget(issue, plan), null);
  assert.equal(hasDualPlanModes(issue, plan), true);
  assert.equal(resolveEmbeddedTarget(issue, plan, { planSubMode: "plan" })?.key, "P7");

  // Its plan discarded at the gate, nothing is left to retry: the attached plan is the stage.
  const discarded = { ...issue, pipeline: { ...issue.pipeline, threadState: "discarded" } };
  assert.equal(endedElsewhere(discarded, plan), false);
  assert.equal(hasDualPlanModes(discarded, plan), false);
  assert.equal(resolveEmbeddedTarget(discarded, plan)?.key, "P7");
  // Without an attached plan, the stage still says where it ended.
  assert.equal(endedElsewhere({ ...discarded, plan: null }, plan), true);

  // Past its plan, the attached plan is the stage again.
  const building = { ...issue, pipeline: { ...issue.pipeline, currentStage: 2 } };
  assert.equal(resolveEmbeddedTarget(building, plan)?.key, "P7");
  assert.equal(hasDualPlanModes(building, plan), false);
});

// While another repository's plan is still drafted, its Plan stage says so, not that it waits.
test("a plan still drafted in another repository says it is being drafted", () => {
  const issue = {
    kind: "issue",
    isActiveRepo: false,
    repoName: "api",
    plan: null,
    pipeline: {
      id: "R15",
      lane: "hard",
      status: "running",
      activeRunId: "R15",
      currentStage: 0,
      stages: [{ kind: "plan" }, { kind: "planJudge" }, { kind: "implement" }],
    },
  };
  withPage(() => {
    const card = buildPlanBridgeStage(issue, { onSwitchRepo() {}, onStop() {} });
    assert.match(card.nodes[0].textContent, /The plan is being drafted in api/);
    assert.doesNotMatch(card.nodes[0].textContent, /waits/);
    assert.deepEqual(dockOf(card.acts), ["Stop", "Switch to api!"]);
    const gated = { ...issue, pipeline: { ...issue.pipeline, status: "awaitingGate" } };
    const waits = buildPlanBridgeStage(gated, {});
    assert.match(waits.nodes[0].textContent, /The plan waits in api/);
  });
});

test("the Review light says the engineer reviewed it before the last commits, unless it is asked again", () => {
  const past = { state: "stale", source: "you" };
  const pull = { kind: "pullRequest", headOid: "b", isDraft: false };
  const light = (extra, standing = past) =>
    reviewLightHere({ ...pull, ...extra }, standing)?.detail;

  assert.equal(light({}), "You reviewed it before the last commits");
  assert.equal(
    light({}, { state: "stale", source: "here" }),
    "Reviewed here before the last commits",
  );
  assert.equal(light({ reviewAsked: true }), "Someone waits for your review");
  assert.equal(light({ aiEvaluating: true }), "Whether it needs a review");
  const brief = { headOid: "b", needsReview: true, reason: "Changes a workflow" };
  assert.equal(light({ brief }), "Changes a workflow");

  // The Merge stage says the same.
  const merge = summarizeMergeCodeReview({}, { prHub: pull, standing: past });
  assert.deepEqual([merge.value, merge.title], ["Review is old", light({})]);
});

test("an issue edited or closed on GitHub after its work began is said to be, on each stage but Triage", () => {
  const hubItem = { title: "Greet", body: "Say hello.\n- [ ] in Greek" };
  const pipeline = { id: "R1", status: "completed", ...hubItem, issueWords: {} };
  const item = { kind: "issue", isActiveRepo: true, hubItem, pipeline };
  const says = (now = {}, extra = {}, stage = "implement") =>
    issueNoticeOf({ ...item, hubItem: { ...hubItem, ...now }, ...extra }, { id: stage })?.text;

  assert.equal(says(), undefined);
  // GitHub's line ends, and a task ticked off, are no edit of what is asked.
  assert.equal(says({ body: "Say hello. \r\n- [x] in Greek\r\n" }), undefined);

  const edited = "The issue's description was edited after this work began";
  assert.equal(says({ body: "Say kalimera." }), edited);
  assert.equal(says({ body: "Say kalimera." }, {}, "triage"), undefined);
  assert.equal(says({ title: "Wave" }), "The issue's title was edited after this work began");
  assert.equal(
    says({ title: "Wave", body: "" }),
    "The issue's title and description were edited after this work began",
  );
  assert.equal(
    says({ closedOnGitHub: true, synthetic: true }),
    "The issue was closed on GitHub after this work began",
  );

  // Work that began from a plan has the plan's words: the issue's own of then are kept beside.
  const planned = { ...pipeline, title: "Plan", body: "## Steps", issueWords: hubItem };
  assert.equal(says({}, { pipeline: planned }), undefined);
  assert.equal(says({ body: "Say kalimera." }, { pipeline: planned }), edited);
  assert.equal(says({ body: "x" }, { pipeline: { ...planned, issueWords: undefined } }), undefined);

  // Closed with its pull request, whose merge is not read yet; with it open still, it says so.
  const left = { thread: { pullRequest: { state: "open" } } };
  const closed = { closedOnGitHub: true, synthetic: true };
  assert.equal(says(closed, left), undefined);
  assert.match(says(closed, { ...left, linkedPrItem: {} }), /was closed on GitHub/);

  // Dropped, merged (which closes it), of another repository, or with nothing begun.
  const now = { title: "Wave", closedOnGitHub: true };
  assert.equal(says(now, { thread: { state: "discarded" } }), undefined);
  assert.equal(says(now, { thread: { pullRequest: { state: "merged" } } }), undefined);
  assert.equal(says(now, { isActiveRepo: false }), undefined);
  assert.equal(says(now, { pipeline: null }), undefined);
});

test("the Review stage shows the review still to be posted once a later fix was discarded", () => {
  const review = { id: "R1", status: "completed", writablePr: false };
  const fix = { id: "R2", status: "stopped", writablePr: true };
  const item = (state) => ({
    kind: "pr",
    isActiveRepo: true,
    hubItem: { kind: "pullRequest", number: 7, url: "https://github.com/o/r/pull/7" },
    pipeline: fix,
    prReviewPipeline: review,
    thread: { id: "R2", mode: "work", state },
  });
  const stage = { id: "review_ci" };
  assert.equal(availableEmbeddedKeyForStage(item("open"), stage), "pipeline:R2");
  assert.equal(availableEmbeddedKeyForStage(item("discarded"), stage), "pipeline:R1");
  const alone = { ...item("discarded"), prReviewPipeline: null };
  assert.equal(availableEmbeddedKeyForStage(alone, stage), "pipeline:R2");
});
