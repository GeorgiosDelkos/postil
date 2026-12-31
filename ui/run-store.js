// The runs the page has read, shared by the Run tab (run-tab.js), the run dialog
// (run-dialog.js) and the notes (`byId`).
//
// The store follows the latest run, and this window's other live runs: threads run side by
// side (src/run.rs). The Rust process calls `window.postil.runChanged()` whenever one changes,
// and `sync` fetches the entries it has not seen. Fetches never overlap: a change that arrives
// during one is fetched right after it. Older runs are read once each, by id, and kept: a
// finished run does not change.

import { errorText } from "./dom.js";
import { fetchFromCommit } from "./first-commit.js";
import { appendEntries } from "./run-fold.js";
import { THREAD_ENDED } from "./pipeline-rules.js";
import { isLive } from "./run.js";
import { onlyHereStore } from "./run-only-here.js";

// The most runs live at once in one repository (src/run/log.rs, `MAX_LIVE`): a send beyond
// them is refused, so the page offers none.
export const MAX_LIVE = 3;

// How long a thread whose read failed waits before it is read again, in ms.
const THREAD_RETRY_MS = 5000;

// Whether a run's view can change no more: only an ended or failed run is final; a run another
// window is running reads from its log as unfinished.
const isFinal = (view) => view.status === "ended" || view.status === "failed";

// Whether Postil works on the pull request of thread `record` now: opening it, or reading it.
const pullUnderWay = (record) =>
  Boolean(record?.pullRequestWork) && record.pullRequestWork.kind !== "failed";

const byNumber = (a, b) => Number(a.id.slice(1)) - Number(b.id.slice(1));

// The JSON of a GET of `url`; what is thrown for a refused one carries its `status`.
async function fetchJson(url) {
  const response = await fetch(url);
  if (!response.ok) {
    const error = new Error(await response.text());
    error.status = response.status;
    throw error;
  }

  return response.json();
}

// `reply`, a later part of the run `known`, as the whole run: a reply from a later entry leaves
// out the notes and the prompt, which never change.
const joined = (known, reply) => ({
  ...reply,
  notes: known.notes,
  prompt: known.prompt,
  entries: appendEntries(known.entries, reply.entries),
});

// `render()` is called after anything the store holds changed; `onChange(run, previous,
// { liveEnded })` after every fetch that changed the latest run, `liveEnded` whether a live run
// other than the latest ended in it (an analysis, or a run that frees one of the 3 places);
// `onLoaded()` after an older run was read; `onApplied({ conflicts, kept })` after an Apply,
// which may have written the working tree, with the files that clash (`Clashes`, src/repo.rs);
// `onError(text)` with the reason a request failed; what it returns, if anything, takes that
// back once a read tried again succeeds.
export function runStore({ render, onChange, onLoaded, onApplied, onError }) {
  // The latest run, followed as it changes.
  let run = null;

  // This window's live runs other than the latest, by id, followed as they change; and the
  // thread of each of its live runs, by run id, read with the list (`GET api/runs`).
  const liveViews = new Map();
  let liveThreads = new Map();

  // The latest read of each thread, by a number that only grows.
  const threadAsk = new Map();
  let threadAsks = 0;

  // What only the worktree of each thread holds.
  const onlyHere = onlyHereStore({ render });

  // Forgets thread `id`'s record, and with it any read of it on its way: that read was asked
  // before the change that made it stale, so its answer is dropped, though none newer was asked.
  function forgetThread(id) {
    threads.delete(id);
    threadAsk.delete(id);
    onlyHere.forget(id);
  }

  // The same for every thread, after a change to which ones is not known.
  function forgetThreads() {
    threads.clear();
    threadAsk.clear();
    onlyHere.forgetAll();
  }

  let fetching = false;
  let again = false;

  // The passes under way, which a sync asked for while they run waits for too.
  let passes = Promise.resolve();

  // How long to wait before fetching again after a failed fetch: doubled each failure.
  let retryIn = 1000;
  // The failure told since the last read that succeeded, and what takes it back; null when none
  // was.
  let told = null;

  // The one retry waiting, or null.
  let retryTimer = null;

  // Every run's id, newest first (`api/runs`), read again when the latest run changes or a
  // run may have been deleted (`reload`). `index` holds lightweight per-run summaries returned
  // alongside `runs` so the sidebar Work Tree does not fetch full historical logs up front.
  let ids = [];
  let index = [];
  let listStale = true;

  // Older runs by id (LRU-capped so long sessions do not retain every historical log in RAM);
  // the ids asked for and not answered yet; and why a run could not be read, by id.
  const MAX_OTHERS = 40;
  const others = new Map();
  const asked = new Set();
  const failed = new Map();

  // Runs a list named and a later one did not: deleted, so never asked for, though a note's
  // card still names the run it was sent in. One listed again is read as any other.
  const gone = new Set();
  let notifyScheduled = false;
  let notifyLoaded = false;
  function scheduleNotify(loaded) {
    if (loaded) notifyLoaded = true;
    if (notifyScheduled) return;

    notifyScheduled = true;
    queueMicrotask(() => {
      notifyScheduled = false;
      const hadLoaded = notifyLoaded;
      notifyLoaded = false;
      render();
      if (hadLoaded) onLoaded();
    });
  }

  // Coalesces rapid intra-run streaming `sync()` UI notifications into one animation frame in the
  // browser, while flushing run-ID/status transitions and `liveEnded` synchronously (and keeping
  // synchronous delivery in Node tests where `requestAnimationFrame` is absent).
  let syncRaf = null;
  let syncToken = 0;
  let hasPendingSync = false;
  let pendingPrevious = undefined;
  // A pass in which a live run ended is told at once, never coalesced: a notice drawn in an
  // animation frame never carries `liveEnded`.
  function notifySync(previous, liveEnded) {
    const coalescable =
      typeof requestAnimationFrame === "function" &&
      previous?.id === run?.id &&
      previous?.status === run?.status &&
      !liveEnded;
    if (!coalescable) {
      syncToken += 1;
      if (syncRaf !== null) {
        if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(syncRaf);
        syncRaf = null;
      }

      const prev = hasPendingSync ? pendingPrevious : previous;
      pendingPrevious = undefined;
      hasPendingSync = false;
      render();
      onChange(run, prev, { liveEnded });

      return;
    }

    if (!hasPendingSync) {
      pendingPrevious = previous;
      hasPendingSync = true;
    }

    if (syncRaf !== null) return;

    const token = ++syncToken;
    syncRaf = requestAnimationFrame(() => {
      if (token !== syncToken) return;

      syncRaf = null;
      const prev = pendingPrevious;
      pendingPrevious = undefined;
      hasPendingSync = false;
      render();
      onChange(run, prev, { liveEnded: false });
    });
  }

  // A run evicted stays asked for: a draw that needs more runs than the cache holds would
  // otherwise read the evicted one again, which evicts another the draw needs, and every read
  // draws again, without end. `forget` lets it be read once more, at the page's next refresh.
  const evicted = new Set();

  // Which read of a run is its latest, by id: an older one's answer, or failure, is dropped.
  // A run let go to be read again (`unask`) has none, so a read on its way then is dropped
  // too: it was asked before what made the run's view stale.
  const runAsk = new Map();
  let runAsks = 0;
  function unask(id) {
    asked.delete(id);
    runAsk.delete(id);
  }
  function rememberOther(id, view) {
    others.delete(id);
    evicted.delete(id);
    others.set(id, view);
    if (others.size > MAX_OTHERS) {
      const oldest = others.keys().next().value;
      others.delete(oldest);
      evicted.add(oldest);
    }
  }

  // How full each thread's agent session's context window is, by the thread's first run's id
  // (`GET api/run/contexts`, src/run.rs `Runner::contexts`): `{ run, used, size }`. Read again
  // on every pass, never kept with a run's view: a fill goes when its agent goes, which no run's
  // view says (an idle author let go or exited).
  let contexts = new Map();

  // Threads by their first run's id (`api/thread`): the worktree, branch and state, or null
  // for a run whose thread was forgotten. Read once each, like older runs, and read
  // again after a thread ends here or the page refreshes.
  const threads = new Map();
  // Those of `threads` read as ended, which none leaves: known still while they are read again,
  // so what ended does not show for a moment as if it had not.
  const endedThreads = new Map();

  async function fetchRun() {
    // Only the entries not seen yet, unless the run is another one: then all of them.
    const after = run?.total ?? 0;
    const reply = await fetchJson(`api/run?after=${after}`);
    if (reply === null) return null;
    if (run && reply.id === run.id) return joined(run, reply);

    return after === 0 ? reply : fetchJson("api/run");
  }

  async function fetchIds() {
    // Cleared before the request: a `reload` while it is in flight marks the list stale
    // again, and the next sync reads it again.
    listStale = false;
    let reply;
    try {
      reply = await fetchJson("api/runs");
    } catch (error) {
      listStale = true;
      throw error;
    }

    const prevIds = new Set(ids);
    ids = reply.runs;
    index = Array.isArray(reply.index) ? reply.index : [];
    const valid = new Set(ids);
    for (const id of prevIds) if (!valid.has(id)) gone.add(id);
    for (const id of valid) gone.delete(id);
    for (const kept of [others, failed]) {
      for (const id of kept.keys()) {
        if (valid.has(id)) continue;
        kept.delete(id);
        unask(id);
      }
    }

    for (const id of liveViews.keys()) {
      if (!valid.has(id)) liveViews.delete(id);
    }

    const deleted = (id) => prevIds.has(id) && !valid.has(id);
    for (const id of threads.keys()) if (deleted(id)) forgetThread(id);
    for (const id of endedThreads.keys()) if (deleted(id)) endedThreads.delete(id);
    for (const id of threadAsk.keys()) if (deleted(id)) threadAsk.delete(id);

    liveThreads = new Map((reply.live ?? []).map((live) => [live.id, live.thread]));
  }

  // The contexts, read again. Only shown, so a failed read shows none rather than failing the
  // pass: a stale fill is what this read is for not showing.
  async function fetchContexts() {
    try {
      const response = await fetch("api/run/contexts");
      const reply = response.ok ? await response.json() : [];
      contexts = new Map(
        (Array.isArray(reply) ? reply : []).map(({ thread, run, used, size }) => [
          thread,
          { run, used, size },
        ]),
      );
    } catch {
      contexts = new Map();
    }
  }

  // Live run `id` again, with only the entries after those of `known`, its view so far.
  async function fetchLive(id, known) {
    const after = known?.total ?? 0;
    const reply = await fetchJson(`api/run?id=${encodeURIComponent(id)}&after=${after}`);

    return known ? joined(known, reply) : reply;
  }

  // Follows the live runs other than the latest, and resolves to whether one of them ended. One
  // that ended is kept with the older runs, final, and the list is read again: its thread
  // changed, and it is live no more.
  async function followLive(previous) {
    let ended = false;

    // The run the latest replaced may still run: a send started another thread.
    if (previous && previous.id !== run?.id && isLive(previous)) {
      liveViews.set(previous.id, previous);
    }

    // Fetch all other live runs concurrently; tolerate per-run 404s so a deleted run never
    // poisons the whole batch into an infinite retry loop.
    const liveIds = [...new Set([...liveThreads.keys(), ...liveViews.keys()])].filter(
      (id) => id !== run?.id,
    );
    const settled = await Promise.allSettled(liveIds.map((id) => fetchLive(id, liveViews.get(id))));
    let firstError = null;
    for (const [i, outcome] of settled.entries()) {
      const id = liveIds[i];
      if (outcome.status === "rejected") {
        if (outcome.reason?.status === 404) {
          liveViews.delete(id);
          listStale = true;
          ended = true;
        } else {
          firstError ??= outcome.reason;
        }
        continue;
      }

      const view = outcome.value;
      if (isLive(view)) {
        liveViews.set(id, view);
        continue;
      }

      liveViews.delete(id);
      rememberOther(id, view);
      asked.add(id);
      forgetThreads();
      listStale = true;
      ended = true;
    }

    if (firstError) throw firstError;

    for (const id of liveViews.keys()) {
      if (id === run?.id || !liveThreads.has(id)) liveViews.delete(id);
    }

    return ended;
  }

  // Reads the latest run, and what changed with it. A sync asked for while one runs makes it
  // read again when it ends, and resolves after that read, so a caller that awaits it acts on
  // what the server says now. A read that fails resolves it too, not to leave the caller
  // waiting on a server that may stay down: the failure is told (`onError`), the read tried
  // again later, and what it then reads drawn (`onChange`).
  function sync() {
    if (fetching) {
      again = true;
      return passes;
    }
    passes = readPasses();
    return passes;
  }

  async function readPasses() {
    fetching = true;

    // This fetch is the retry: one waiting would start a second chain of retries beside it.
    clearTimeout(retryTimer);
    retryTimer = null;

    // The run as last told to `onChange`: a pass that fails after reading the run puts it
    // back, so the retry still reports the change (an end, a question) the failed pass saw.
    let previous = run;
    try {
      do {
        again = false;
        previous = run;
        const next = await fetchRun();
        // With no latest run there is nothing to read, unless a live run of another thread is
        // followed: an analysis is never the latest run (src/run.rs, `Runner::analyze`).
        if (
          next === null &&
          previous === null &&
          !listStale &&
          liveThreads.size === 0 &&
          liveViews.size === 0
        ) {
          continue;
        }

        run = next;
        // The run the latest replaced, once over, never changes: kept as it was read, with
        // what was folded from its entries, where the next draw of its thread would otherwise
        // read its whole log again. One still live is followed (`followLive`).
        if (previous && previous.id !== run?.id && isFinal(previous)) {
          rememberOther(previous.id, previous);
          asked.add(previous.id);
        }

        const moved = previous?.id !== run?.id || previous?.status !== run?.status;
        if (listStale || moved || [...threads.values()].some(pullUnderWay)) {
          await fetchIds();
        }

        const liveEnded = await followLive(previous);
        await fetchContexts();

        // A run that started or ended changed its thread: the worktree was made (`skipped`),
        // its tip moved, or a run elsewhere ended it.
        if (moved) forgetThreads();
        // A pull request being opened or read is done when the server nudges: read again.
        for (const [id, record] of threads) if (pullUnderWay(record)) forgetThread(id);

        notifySync(previous, liveEnded);
      } while (again);
      retryIn = 1000;
      told?.takeBack?.();
      told = null;
    } catch (error) {
      run = previous;

      // Latest again, it is no live run beside the latest: `followLive` may have made it one
      // before the pass failed.
      if (previous) liveViews.delete(previous.id);
      // Told once until a read succeeds, not at each try; another reason takes its place.
      const text = errorText(error);
      if (told?.text !== text) {
        told?.takeBack?.();
        const takeBack = onError(text);
        told = { text, takeBack: typeof takeBack === "function" ? takeBack : null };
      }

      // The nudge behind the failed fetch may have been the run's last, so the fetch is
      // tried again, less often each time it fails.
      retryTimer = setTimeout(sync, retryIn);
      retryIn = Math.min(retryIn * 2, 30000);
    } finally {
      fetching = false;
    }
  }

  // The run `id`: the latest, or an older one once read; null until then, and a read is
  // started. Each id is asked for once until `forget` or `reload`: asking again on every draw
  // would fetch it in a loop.
  function byId(id) {
    if (run?.id === id) return run;
    if (liveViews.has(id)) return liveViews.get(id);

    const known = others.get(id);
    if (known) {
      // Refresh LRU position on hit.
      others.delete(id);
      others.set(id, known);

      return known;
    }

    if (asked.has(id) || gone.has(id)) return null;

    asked.add(id);
    const ask = (runAsks += 1);
    runAsk.set(id, ask);
    const mine = () => runAsk.get(id) === ask;
    fetchJson(`api/run?id=${encodeURIComponent(id)}`)
      .then((view) => {
        // Dropped, it draws all the same: what shows the run asks for it again (`byId`).
        if (!mine()) return scheduleNotify(false);

        rememberOther(id, view);
        scheduleNotify(true);
      })
      // The run's card says why, and its notes say "Sent in R2": the tray stays usable.
      .catch((error) => {
        if (!mine()) return scheduleNotify(false);
        failed.set(id, errorText(error));
        scheduleNotify(false);
      });

    return null;
  }

  // Lets run `id` be read again if the cache let it go: the engineer opened it, once, so no
  // draw can turn this into a loop. A run still held, or still being read, is left as it is.
  function want(id) {
    if (evicted.delete(id)) unask(id);
  }

  // Drops the older runs that may still change, and reads the list again: the page's
  // refresh, when another window may have moved on (`isFinal`). A read on its way was asked
  // before the refresh: it is dropped, and the run read again.
  function forget() {
    for (const [id, view] of others) {
      if (isFinal(view)) continue;
      others.delete(id);
      unask(id);
    }

    // The rest asked for and not held: failed, evicted, or still being read, from before.
    for (const id of asked) {
      if (!others.has(id)) unask(id);
    }

    evicted.clear();
    failed.clear();
    forgetThreads();
    listStale = true;
  }

  // Drops every run read, after a note's delete may have deleted runs, and fetches again.
  function reload() {
    others.clear();
    liveViews.clear();
    evicted.clear();
    asked.clear();
    runAsk.clear();
    failed.clear();
    forgetThreads();
    listStale = true;

    return sync();
  }

  // The thread whose first run is `id`, once read: undefined until then (a read is started),
  // null when the run has none. Asked for once until it changes here or the page refreshes.
  function thread(id) {
    if (threads.has(id)) return threads.get(id);

    threads.set(id, undefined);

    // A read started after this one (the entry was cleared meanwhile) owns the entry: this
    // one's answer, older, is dropped.
    const ask = (threadAsks += 1);
    threadAsk.set(id, ask);
    const mine = () => threadAsk.get(id) === ask;
    fetchJson(`api/thread?id=${encodeURIComponent(id)}`)
      .then((record) => {
        // Dropped, it draws all the same: what shows the thread asks for it again, as a
        // forget draws nothing itself.
        if (!mine()) return render();

        threads.set(id, record);
        if (THREAD_ENDED.includes(record?.state)) endedThreads.set(id, record);
        askIfMissed(id);
        render();
      })
      .catch((error) => {
        if (!mine()) return render();
        onError(errorText(error));
        // Asked again after a while, not at the next draw: draws come with every update,
        // and a server that keeps failing would be asked, and toast, on each.
        setTimeout(() => {
          if (mine() && threads.get(id) === undefined) forgetThread(id);
          render();
        }, THREAD_RETRY_MS);
      });

    return undefined;
  }

  // Posts `body` to `route`, and resolves to whether it was taken; `onError` says why not.
  function postTold(route, body) {
    return post(route, body).then(
      () => true,
      (error) => {
        onError(error.message);
        return false;
      },
    );
  }

  // The same for a request that changes thread `id`, whose record is then read again.
  async function changeThread(id, route, body) {
    const changed = await postTold(route, body);
    if (changed) refreshThread(id);

    return changed;
  }

  // Thread `id` changed, here or by a request made elsewhere (a pull request's merge, push or
  // refresh): its record is read again when next drawn, and a read on its way is dropped.
  function refreshThread(id) {
    forgetThread(id);
    render();
  }

  // Ends thread `id`: `"apply"` writes its changes into the working tree, `"discard"` drops
  // them; either frees its worktree. Resolves to whether it ended.
  const endThread = (id, ending) =>
    changeThread(id, `api/thread/${ending}`, onlyHere.endingBody(id, { thread: id }));

  // Starts opening thread `id`'s pull request: the branch is pushed and a draft opened after
  // the reply, which the thread's record then shows. Resolves to whether it started.
  const openPullRequest = (id) => changeThread(id, "api/thread/pr", { thread: id });

  // Asks GitHub again for the state of every pull request not merged of a thread this window
  // has read: the window regained focus, after the engineer may have merged one, or reopened
  // one closed. A merged one stays merged. Never on a timer.
  function checkPullRequests() {
    for (const [id, record] of threads) {
      const state = record?.pullRequest?.state;
      if (state && state !== "merged") askPullRequest(id);
    }
  }

  // Asks GitHub for the state of thread `id`'s pull request, which its record then holds.
  function askPullRequest(id) {
    post("api/thread/pr/state", { thread: id }).then(
      () => refreshThread(id),
      // A failure shows in the thread as `pullRequestWork`; nothing more to say here.
      () => {},
    );
  }

  // The Hub sync each thread was last read again for, by id (`followPullRequests`).
  const followed = new Map();
  // The threads GitHub was asked about as the open project's list lacks their pull request.
  const missed = new Set();
  // The addresses of the pull requests the Hub lists, once it has read the open project's.
  let listed = null;

  const address = (url) => String(url).trim().replace(/\/+$/, "").toLowerCase();

  // Asks GitHub about thread `id`'s pull request when its record says it is open and the Hub's
  // list of the open project lacks it: it was closed or merged elsewhere, maybe while the
  // project was not open, which the server tells no thread of. Once until it is listed again,
  // not at each sync: one that is open but never listed (past the end of a long list, or of a
  // repository renamed since) would be asked about over and over.
  function askIfMissed(id) {
    const pr = threads.get(id)?.pullRequest;
    if (!listed || !pr?.url || pr.state !== "open") return;

    if (listed.has(address(pr.url))) {
      missed.delete(id);
    } else if (!missed.has(id)) {
      missed.add(id);
      askPullRequest(id);
    }
  }

  // Forgets each thread read whose open pull request `hub`, the Hub as the page draws it, says
  // is a draft, or ready, where the record read says otherwise: the server records in the
  // thread what a Hub read of GitHub found (a pull request marked ready from the Hub or on
  // GitHub), which a record read before then does not hold. Read again, it offers what GitHub
  // allows. At most once for each sync of the pull request's repository (`lastSynced`): a
  // record the server did not change (another project's pull request, a read of GitHub older
  // than the thread's, no full fetch yet) is not read over and over.
  // It also asks GitHub about those the list of the open project (`openPath`) lacks
  // (`askIfMissed`), as a thread read later does, and about those held as closed that the Hub
  // lists, as often.
  function followPullRequests(hub, openPath = null) {
    const syncedAt = new Map((hub?.repos ?? []).map((repo) => [repo.path, repo.lastSynced ?? 0]));
    const drafts = new Map();
    for (const item of hub?.items ?? []) {
      if (item?.kind === "pullRequest" && item.url) {
        const sync = `${item.repoPath}@${syncedAt.get(item.repoPath) ?? 0}`;
        drafts.set(address(item.url), { draft: Boolean(item.isDraft), sync });
      }
    }

    const open = (hub?.repos ?? []).find((repo) => repo.path === openPath);
    listed = open?.selected && open.lastSynced && !open.error ? new Set(drafts.keys()) : null;
    let forgot = false;
    for (const [id, record] of threads) {
      const pr = record?.pullRequest;
      if (!pr?.url || pr.state === "merged") continue;

      const read = drafts.get(address(pr.url));
      if (pr.state === "closed") {
        // Listed, so reopened since. GitHub is asked, as the list may be of before it closed.
        if (read && followed.get(id) !== read.sync) {
          followed.set(id, read.sync);
          askPullRequest(id);
        }

        continue;
      }

      askIfMissed(id);
      if (!read || read.draft === (pr.isDraft !== false)) continue;
      if (followed.get(id) === read.sync) continue;

      followed.set(id, read.sync);
      forgetThread(id);
      forgot = true;
    }

    if (forgot) render();
  }

  async function post(route, body) {
    const asked = { method: "POST", body: JSON.stringify(body ?? {}) };
    const response = await fetchFromCommit(route, asked);
    // Refused too: the files may be written, and only the thread's record not.
    if (route === "api/thread/apply") {
      onApplied?.(response.ok ? await response.json() : {});
    }

    if (!response.ok) {
      await onlyHere.noteRefused(body?.thread, response);
      const error = new Error(await response.text());

      // Why, by the name the server gives what the page has an answer to (src/site/http.rs).
      error.refused = response.headers.get("x-postil-refused");
      throw error;
    }

    await sync();
  }

  // Answers run `id`'s open question `request` with the form's values, or `null` to skip
  // it. Resolves to whether the answer was taken.
  const answerQuestion = (id, request, content) =>
    postTold("api/run/question", { run: id, request, content });

  // Answers run `id`'s permission request `request` (its number) with the option `option`.
  function answer(id, request, option) {
    return post("api/run/permission", { run: id, request, option }).catch((error) =>
      onError(error.message),
    );
  }

  // Stops run `id`: asks its agent to stop, or ends it once the Rust process would force it
  // (src/run.rs, "Stopping").
  function stop(id) {
    return post("api/run/cancel", { run: id }).catch((error) => onError(error.message));
  }

  // A run this page started that never becomes the latest, so that no read of the latest finds
  // it: a memory draft (src/run.rs `Runner::draft`) or an analysis (`POST api/analysis`). The
  // list is read again at once, so the run is followed, and its thread shows busy, before it
  // sends a nudge.
  function started() {
    listStale = true;
    return sync();
  }

  // This window's live runs, oldest first.
  function liveRuns() {
    const live = [...liveViews.values()];
    if (isLive(run)) live.push(run);
    return live.sort(byNumber);
  }

  // Starts `reviewers` (`{ name, model }` slots, in order) on run `of`, or the settings'
  // reviewers when none are given.
  function startReview(of, reviewers = null) {
    const body = reviewers ? { of, reviewers } : { of };
    return post("api/run/review", body).catch((error) => onError(error.message));
  }

  // Every run read so far, to find a run's reviews among them. Read-only: must not trigger
  // `byId` fetches (which would thrash `MAX_OTHERS` when a repository has > 40 runs).
  function knownViews() {
    const byIdMap = new Map();
    if (run) byIdMap.set(run.id, run);
    for (const [id, view] of liveViews) byIdMap.set(id, view);
    for (const [id, view] of others) if (!byIdMap.has(id)) byIdMap.set(id, view);

    return [...byIdMap.values()];
  }

  return {
    sync,
    byId,
    want,
    forget,
    reload,
    post,
    answerQuestion,
    answer,
    stop,
    liveRuns,
    // The thread live run `id` works in, by its first run's id; undefined for a run not live.
    liveThread: (id) => liveThreads.get(id),
    // Whether a run of the thread that starts at run `root` is under way in this window.
    // From the live runs followed, as the run dialog's `liveOf` does: `liveThreads` keeps an ended
    // run until the list is read again, which a run that is never the latest does not cause.
    threadLive: (root) => liveRuns().some((view) => liveThreads.get(view.id) === root),
    // How full the context window of the agent session of the thread that starts at run `root`
    // is, as last read: `{ run, used, size }`, or null while it has none open.
    contextOf: (root) => contexts.get(root) ?? null,
    // The same, by the run a follow-up would go on from in that session (`run` of the entry):
    // a pipeline stage's run shows it only while its own agent would take the next follow-up,
    // never a reviewer's run beside it in the thread.
    contextOfRun: (id) => [...contexts.values()].find((context) => context.run === id) ?? null,
    started,
    startReview,
    thread,
    onlyHere: onlyHere.read,
    saidOnlyHere: onlyHere.said,
    endingBody: onlyHere.endingBody,
    noteRefused: onlyHere.noteRefused,
    endThread,
    openPullRequest,
    markListStale() {
      listStale = true;
    },
    // Runs `ids` were deleted (`api/work/delete`'s and `api/work/clear-done`'s `deletedRuns`):
    // never asked for from now on, before the list is read again, as a draw meanwhile (a note
    // sent in one of them, the thread it was of) would otherwise ask for its log (#341).
    deleted(ids) {
      for (const id of ids ?? []) {
        gone.add(id);
        others.delete(id);
        failed.delete(id);
        liveViews.delete(id);
        unask(id);
      }
      listStale = true;
    },
    refreshThread,
    checkPullRequests,
    followPullRequests,
    knownViews,
    // Read-only snapshot of every thread record already fetched (`{ [id]: record }`), an ended
    // one's while it is read again too.
    knownThreads: () => {
      const read = [...threads].filter(([, record]) => record !== undefined);

      return Object.fromEntries([...endedThreads, ...read]);
    },
    // Lightweight summaries of every run (`GET /api/runs`'s `index`), overlaid with live
    // status from in-memory views so streaming transitions update the Work Tree immediately.
    index: () =>
      index.map((entry) => {
        const live = run?.id === entry.id ? run : liveViews.get(entry.id);
        if (!live) return entry;

        return { ...entry, status: live.status, needsAttention: live.status === "waiting" };
      }),
    run: () => run,
    ids: () => ids,
    // Why run `id` could not be read, or undefined. A deleted run is never asked for
    // (`gone`), and says so: what shows it would otherwise say "Loading…" for good.
    failure: (id) => failed.get(id) ?? (gone.has(id) ? "the run was deleted" : undefined),
  };
}
