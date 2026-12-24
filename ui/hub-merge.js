// Merging a pull request from an item's Merge stage: by the work of the open project that opened
// it, or in place in a repository that is not open.

import { fetchJson, postText } from "./hub-load.js";
import { elsewhereMergeId } from "./hub-stages.js";
import { errorText } from "./dom.js";
import { repoRoute } from "./hub.js";

export function stageMerges({
  ui,
  getActiveRepoPath,
  getThreads,
  getRunsMain,
  refreshInBackground,
  render,
}) {
  // How often, and for how long at most, the record of a thread of a repository not open is
  // read while the merge asked from its Merge stage is under way.
  const ELSEWHERE_POLL_MS = 400;
  const ELSEWHERE_FOLLOW_MS = 120_000;

  // The merge of item `selected`'s pull request from its Merge stage, by the work of runs key
  // `key` (`availableEmbeddedKeyForStage`): the thread's own merge (runs-view.js,
  // `mergeThread`), its refusal kept to be shown in place. Null with no such work.
  // A refusal is told only while the thread stands as it did when it was refused: pushed,
  // marked ready or moved on since, its reason may be gone.
  function stageMerge(selected, key) {
    if (!selected.isActiveRepo) return elsewhereMerge(selected);

    const id = threadIdOfKey(key);
    const runsMain = getRunsMain?.() ?? null;
    if (!id || !runsMain?.mergeThread) return null;

    const record = threadOfKey(key);
    const refused = (message) => {
      ui.mergeRefusedByItem.set(selected.id, { message, at: mergeStandOf(threadOfKey(key)) });
      render();
    };
    const kept = ui.mergeRefusedByItem.get(selected.id);
    if (kept && kept.at !== mergeStandOf(record)) ui.mergeRefusedByItem.delete(selected.id);

    return {
      id,
      record,
      failure: ui.mergeRefusedByItem.get(selected.id)?.message ?? "",
      run: () => {
        if (ui.mergeRefusedByItem.delete(selected.id)) render();
        // A run id is its repository's own: another project opened since this was drawn
        // could hold a thread of the same id, and its pull request is not this one.
        const open = getActiveRepoPath?.() ?? null;
        if (selected.repoPath && open && selected.repoPath !== open) {
          refused(`${selected.repoName ?? "Its repository"} is no longer the open project`);

          return Promise.resolve();
        }

        return runsMain.mergeThread(id, refused);
      },
    };
  }

  // Where the record of thread `id` of the repository at `repoPath` is kept in
  // `ui.elsewhereThreads`: ids are each repository's own.
  function elsewhereAt(repoPath, id) {
    return `${repoPath}\n${id}`;
  }

  // The record of the thread that merges item `selected`'s pull request in a repository that
  // is not open, as last read there, or null.
  function elsewhereRecordOf(selected) {
    if (selected?.isActiveRepo) return null;
    const id = elsewhereMergeId(selected);
    return id ? (ui.elsewhereThreads.get(elsewhereAt(selected.repoPath, id)) ?? null) : null;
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

    // What a refusal hangs on there: the pull request as the pipelines' summaries say it.
    const stand = () =>
      JSON.stringify(
        [selected.pipeline, selected.openedBy, selected.prReviewPipeline].map(
          (pipe) => pipe?.pullRequest ?? null,
        ),
      );
    const kept = ui.mergeRefusedByItem.get(selected.id);
    if (kept && kept.at !== stand()) ui.mergeRefusedByItem.delete(selected.id);

    return {
      id,
      record: ui.elsewhereThreads.get(at) ?? null,
      failure: ui.mergeRefusedByItem.get(selected.id)?.message ?? "",
      run: async () => {
        ui.mergeRefusedByItem.delete(selected.id);
        // Under way from the click: the stage's Merge waits, as the thread's does.
        ui.elsewhereThreads.set(at, { id, pullRequestWork: { kind: "updating" } });
        render();
        try {
          await postText(repoRoute("api/thread/pr/merge", repoPath), {
            thread: id,
            method: "merge",
            cleanup: true,
          });
        } catch (error) {
          ui.elsewhereThreads.delete(at);
          ui.mergeRefusedByItem.set(selected.id, {
            message: errorText(error),
            at: stand(),
          });
          render();

          return;
        }

        await followElsewhereThread(repoPath, id);
        refreshInBackground();
      },
    };
  }

  // Reads the record of thread `id` of the repository at `repoPath` there until its pull
  // request work is done: kept while it is under way, or once it failed, to say so; dropped
  // once done, as the Hub then says how the pull request stands.
  async function followElsewhereThread(repoPath, id) {
    const at = elsewhereAt(repoPath, id);
    const deadline = Date.now() + ELSEWHERE_FOLLOW_MS;
    while (Date.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, ELSEWHERE_POLL_MS));
      let record = null;
      try {
        const route = `api/thread?id=${encodeURIComponent(id)}`;
        record = await fetchJson(repoRoute(route, repoPath));
      } catch {
        break;
      }

      const work = record?.pullRequestWork ?? null;
      if (work && work.kind !== "failed") {
        ui.elsewhereThreads.set(at, record);
        continue;
      }

      if (work) ui.elsewhereThreads.set(at, record);
      else ui.elsewhereThreads.delete(at);
      render();

      return;
    }

    ui.elsewhereThreads.delete(at);
    render();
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

  // The thread of runs key `key` (`pipeline:R1` or `thread:R1`, a pipeline's thread being its
  // first run), by its id, and its record as the runs store last read it.
  function threadIdOfKey(key) {
    return /^(?:pipeline|thread):(.+)$/.exec(key ?? "")?.[1] ?? null;
  }

  function threadOfKey(key) {
    const id = threadIdOfKey(key);
    return id ? ((getThreads?.() ?? {})[id] ?? null) : null;
  }

  return { stageMerge, elsewhereRecordOf, mergeStandOf, threadOfKey };
}
