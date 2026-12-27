// Merging a pull request from an item's Merge stage: by the work of the open project that opened
// it, in place in a repository that is not open, or, with no such work, by its number.

import { fetchJson, postText } from "./hub-load.js";
import { elsewhereMergeId } from "./pipeline-rules.js";
import { prNumberOf } from "./runs-overview.js";
import { errorText } from "./dom.js";
import { methodOf, repoRoute } from "./hub.js";

// How often, and for how long at most, the record of a thread of a repository not open is
// read while the merge asked from its Merge stage is under way.
const ELSEWHERE_POLL_MS = 400;
const ELSEWHERE_FOLLOW_MS = 120_000;

// How long after a refused merge its pull request may leave the Hub because of what refused it:
// later, it closed or merged for a reason of its own.
const REFUSAL_FRESH_MS = 60_000;

// How long after a merge was asked for its pull request may leave the Hub because of it. One in
// a merge queue that takes longer is told by the bell.
const MERGE_FRESH_MS = 120_000;

// Where the record of thread `id` of the repository at `repoPath` is kept in
// `ui.elsewhereThreads`: ids are each repository's own.
function elsewhereAt(repoPath, id) {
  return `${repoPath}\n${id}`;
}

// What a merge refused for thread record `record` hangs on: its tip, what its pull request
// was last pushed at, and whether that is a draft or open.
function mergeStandOf(record) {
  const pr = record?.pullRequest;
  return JSON.stringify([
    record?.tip ?? null,
    pr?.lastPushed ?? null,
    pr?.isDraft ?? null,
    pr?.state ?? null,
  ]);
}

// The same for item `selected` of a repository not open: its pull request as the pipelines'
// summaries say it.
export function elsewhereStandOf(selected) {
  return JSON.stringify(
    [selected.pipeline, selected.openedBy, selected.prReviewPipeline].map(
      (pipe) => pipe?.pullRequest ?? null,
    ),
  );
}

// The pull request the Merge stage of item `selected` is about, as the Hub lists it, or null.
const pullItemOf = (selected) =>
  (selected.kind === "pr" ? selected.hubItem : selected.linkedPrItem) ?? null;

// What the merge of pull request item `pull` by its number is kept under, where a thread's is
// kept under its id.
const pullId = (pull) => `#${pull.number}`;

// As `mergeStandOf`, for a pull request merged by its number, from its Hub item.
const pullStandOf = (pull) => JSON.stringify([pull.headOid, pull.isDraft, pull.updatedAt]);

// The thread of runs key `key` (`pipeline:R1` or `thread:R1`, a pipeline's thread being its
// first run), by its id.
function threadIdOfKey(key) {
  return /^(?:pipeline|thread):(.+)$/.exec(key ?? "")?.[1] ?? null;
}

export function stageMerges({
  ui,
  getActiveRepoPath,
  getThreads,
  getRunsMain,
  load,
  refreshInBackground,
  render,
  say,
}) {
  // The record of the thread of runs key `key`, as the runs store last read it.
  function threadOfKey(key) {
    const id = threadIdOfKey(key);
    return id ? (getThreads()[id] ?? null) : null;
  }

  // The merges asked for here and not told of yet, by the pull request's address: its item
  // `pull`, the thread `id` of the open project that merges it, or null, and when.
  const awaited = new Map();

  // The merge of `pull` was asked for: once the Hub lists it no more, that it is merged is said.
  function awaitMerge(pull, id = null) {
    if (pull) awaited.set(pull.url, { pull, id, askedAt: Date.now() });
  }

  // Whether `hub`, just read, lists `pull` no more, with its repository still followed.
  function hasLeft(hub, pull) {
    const repo = hub.repos?.find(({ path }) => path === pull.repoPath);

    return (
      Boolean(repo) && repo.selected !== false && !hub.items?.some(({ url }) => url === pull.url)
    );
  }

  // Says of each merge asked for here that it is done, once `hub`, just read, shows it: the page
  // of the pull request leaves with it, and nothing else tells the engineer that it went through.
  function tellMerged(hub) {
    for (const [url, { pull, id, askedAt }] of awaited) {
      const failed = id !== null && getThreads()[id]?.pullRequestWork?.kind === "failed";
      if (failed || Date.now() - askedAt > MERGE_FRESH_MS) {
        awaited.delete(url);
      } else if (hasLeft(hub, pull)) {
        awaited.delete(url);
        say(`PR #${pull.number} is merged: ${pull.title}`, "done");
      }
    }
  }

  // Keeps why the merge of `selected` was refused, to be shown in place, and what it hangs on.
  // `pull` is the pull request, when only the Hub's list holds it.
  function refuse(selected, message, at, pull = null) {
    awaited.delete(pullItemOf(selected)?.url);
    ui.mergeRefusedByItem.set(selected.id, { message, at, pull, refusedAt: Date.now() });
    render();
  }

  // Says what became of a refused merge whose pull request `hub`, just read, lists no more (closed
  // or merged on GitHub meanwhile): its page leaves with it, as after a merge that went through.
  function tellEnded(hub) {
    tellMerged(hub);
    for (const [id, { message, pull, refusedAt }] of ui.mergeRefusedByItem) {
      if (Date.now() - refusedAt > REFUSAL_FRESH_MS) continue;
      if (!pull || !hasLeft(hub, pull)) continue;

      ui.mergeRefusedByItem.delete(id);
      say(`PR #${pull.number} is no longer open. The merge asked for here: ${message}`, "you");
    }
  }

  // Why the last merge of `selected` was refused, or "". Told only while things stand (`at`) as
  // they did when it was refused: pushed, marked ready or moved on since, its reason may be gone.
  function refusalOf(selected, at) {
    const kept = ui.mergeRefusedByItem.get(selected.id);
    if (kept && kept.at !== at) {
      ui.mergeRefusedByItem.delete(selected.id);

      return "";
    }

    return kept?.message ?? "";
  }

  // The merge of item `selected`'s pull request from its Merge stage, by the work of runs key
  // `key` (`availableEmbeddedKeyForStage`): the thread's own merge (runs-view.js,
  // `mergeThread`), its refusal kept to be shown in place. With no such work, or when its thread
  // is known to hold another pull request or none, by the pull request's number (`pullMerge`).
  function stageMerge(selected, key) {
    if (!selected.isActiveRepo) return elsewhereMerge(selected) ?? pullMerge(selected);

    const id = threadIdOfKey(key);
    if (!id) return pullMerge(selected);

    const record = threadOfKey(key);
    const pull = pullItemOf(selected);
    if (pull && record && Number(prNumberOf(record.pullRequest?.url)) !== pull.number) {
      return pullMerge(selected);
    }

    const refused = (message) => refuse(selected, message, mergeStandOf(threadOfKey(key)));

    return {
      id,
      record,
      failure: refusalOf(selected, mergeStandOf(record)),
      run: () => {
        if (ui.mergeRefusedByItem.delete(selected.id)) render();
        // A run id is its repository's own: another project opened since this was drawn
        // could hold a thread of the same id, and its pull request is not this one.
        const open = getActiveRepoPath();
        if (selected.repoPath && open && selected.repoPath !== open) {
          refused(`${selected.repoName ?? "Its repository"} is no longer the open project`);

          return Promise.resolve();
        }

        return getRunsMain().mergeThread(id, refused);
      },
    };
  }

  // The merge of item `selected`'s pull request when its repository is not the open one (issue
  // #311), as `stageMerge`: sent to that repository's runner by its path and the thread's id
  // (`repoRoute`), the open project left as it is, which refuses it as it refuses the open
  // project's (commits not pushed, the pull request not open, work under way, its head moved).
  // Null when no thread of this Postil there merges it (`elsewhereMergeId`).
  function elsewhereMerge(selected) {
    const id = elsewhereMergeId(selected);
    if (!id) return null;

    const { repoPath } = selected;
    const at = elsewhereAt(repoPath, id);

    return {
      id,
      record: ui.elsewhereThreads.get(at) ?? null,
      failure: refusalOf(selected, elsewhereStandOf(selected)),
      run: async () => {
        ui.mergeRefusedByItem.delete(selected.id);
        // Under way from the click: the stage's Merge waits, as the thread's does.
        ui.elsewhereThreads.set(at, { id, pullRequestWork: { kind: "merging" } });
        awaitMerge(pullItemOf(selected));
        render();
        try {
          await postText(repoRoute("api/thread/pr/merge", repoPath), {
            thread: id,
            method: methodOf(pullItemOf(selected)),
            cleanup: true,
          });
        } catch (error) {
          ui.elsewhereThreads.delete(at);
          refuse(selected, errorText(error), elsewhereStandOf(selected));

          return;
        }

        const failed = await followElsewhereThread(repoPath, id);
        if (failed) awaited.delete(pullItemOf(selected)?.url);
        refreshInBackground();
      },
    };
  }

  // The merge of item `selected`'s pull request by its number, as `stageMerge`, for one no thread
  // of this Postil merges: at the head the Hub lists, which is the one drawn, in the item's own
  // repository, open or not. Null when the Hub does not list it, or knows no head of it.
  function pullMerge(selected) {
    const pull = pullItemOf(selected);
    if (!pull?.headOid) return null;

    const { repoPath } = selected;
    const at = elsewhereAt(repoPath, pullId(pull));

    return {
      id: pullId(pull),
      head: pull.headOid,
      record: ui.elsewhereThreads.get(at) ?? null,
      failure: refusalOf(selected, pullStandOf(pull)),
      run: async () => {
        // Drawn again under way or not, one click asks for one merge.
        if (ui.elsewhereThreads.has(at)) return;

        ui.mergeRefusedByItem.delete(selected.id);
        ui.elsewhereThreads.set(at, { pullRequestWork: { kind: "merging" } });
        awaitMerge(pull);
        render();
        try {
          await postText(repoRoute("api/pr/merge", repoPath), {
            number: pull.number,
            head: pull.headOid,
            method: methodOf(pull),
          });
        } catch (error) {
          ui.elsewhereThreads.delete(at);
          refuse(selected, errorText(error), pullStandOf(pull), pull);
          // What GitHub holds may be why: commits pushed since, or a merge that landed though
          // its answer never came.
          void load({ sync: true });

          return;
        }

        // Refused before from another item that shows it, it is merged now all the same.
        for (const [id, kept] of ui.mergeRefusedByItem) {
          if (kept.pull?.url === pull.url) ui.mergeRefusedByItem.delete(id);
        }

        // Under way until the Hub, which lists it no more, is read again.
        await load({ background: true });
        ui.elsewhereThreads.delete(at);
        render();
      },
    };
  }

  // Reads the record of thread `id` of the repository at `repoPath` there until its pull
  // request work is done: kept while it is under way, or once it failed, to say so; dropped
  // once done, as the Hub then says how the pull request stands. Resolves to whether it
  // failed.
  async function followElsewhereThread(repoPath, id) {
    const at = elsewhereAt(repoPath, id);
    const route = repoRoute(`api/thread?id=${encodeURIComponent(id)}`, repoPath);
    const deadline = Date.now() + ELSEWHERE_FOLLOW_MS;
    while (Date.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, ELSEWHERE_POLL_MS));
      const record = await fetchJson(route).catch(() => null);
      const work = record?.pullRequestWork;
      if (!work) break;

      ui.elsewhereThreads.set(at, record);
      if (work.kind === "failed") {
        render();

        return true;
      }
    }

    ui.elsewhereThreads.delete(at);
    render();

    return false;
  }

  // What the Merge stage of `selected` says of its merge by the work of runs key `key`, for the
  // redraw check: under way or failed, here, in its own repository or by its number, and what a
  // refusal here hangs on.
  function mergeSays(selected, key) {
    const record = threadOfKey(key);
    const id = selected.isActiveRepo ? null : elsewhereMergeId(selected);
    const pull = pullItemOf(selected);
    const workOf = (kept) =>
      kept && ui.elsewhereThreads.get(elsewhereAt(selected.repoPath, kept))?.pullRequestWork;

    return [
      record?.pullRequestWork,
      mergeStandOf(record),
      workOf(id),
      workOf(pull && pullId(pull)),
    ];
  }

  return { stageMerge, mergeSays, tellEnded, awaitMerge };
}
