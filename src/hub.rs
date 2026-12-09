//! Multi-repo Agentic Developer Hub: monitored repositories (`hub.json`), background GitHub
//! issue/PR sync, `hippius-mem` recall enrichment, and cached priority/lane triage.

pub(crate) mod events;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub(crate) use events::{EventStore, HubEvent, HubEventKind};

use crate::agents::{self, Scanner};
use crate::analysis;
use crate::error::{Error, Result, error_chain};
use crate::files::{Stored, load_versioned, save_json_relaxed};
use crate::github::{self, GhCheck, GhIssue, GhPr};
use crate::lane::{Lane, WorkKind};
use crate::memory::{HubMemoryHit, HubRecallRequest, Memory};
use crate::repo::Repo;
use crate::run::Notify;
use crate::run::pipeline::{self, PipelineRun, PipelineStatus, StageStatus};

const HUB_VERSION: u32 = 1;
/// 2: each pull request's settled checks, and lists of up to 100. 3: lists of up to 101 (one
/// past [`github::LIST_LIMIT`], to tell a whole list from a cut one), and checks that settle
/// before they fail. A cache from before is let go, so the first sync after it, as any first
/// sync, makes no events: diffed against the old one, the items past its end would open anew,
/// and checks settled under the old rules would fail or recover anew.
const CACHE_VERSION: u32 = 3;

/// Priority tier assigned to a Hub item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub(crate) enum Priority {
    P0,
    P1,
    P2,
    P3,
}

/// One monitored repository persisted in `<config dir>/hub.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MonitoredRepo {
    pub(crate) path: String,
    pub(crate) selected: bool,
    #[serde(default)]
    pub(crate) added_at: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HubFile {
    version: u32,
    repos: Vec<MonitoredRepo>,
}

/// Per-repository cached Hub items stored in `<git dir>/postil/hub-cache.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RepoCacheFile {
    version: u32,
    synced_at: u64,
    items: Vec<HubItem>,
    /// Last GitHub `repos/{owner}/{repo}/events` `ETag` for conditional `304 Not Modified` polling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    events_etag: Option<String>,
}

/// One unified Issue or Pull Request analyzed for the Hub priority queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubItem {
    pub(crate) repo_path: String,
    pub(crate) repo_name: String,
    pub(crate) kind: WorkKind,
    pub(crate) number: u64,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) labels: Vec<String>,
    #[serde(default)]
    pub(crate) assignees: Vec<String>,
    #[serde(default)]
    pub(crate) author: String,
    #[serde(default)]
    pub(crate) created_at: String,
    #[serde(default)]
    pub(crate) updated_at: String,
    // PR-specific metadata
    #[serde(default)]
    pub(crate) head_ref: Option<String>,
    #[serde(default)]
    pub(crate) head_oid: Option<String>,
    #[serde(default)]
    pub(crate) base_ref: Option<String>,
    #[serde(default)]
    pub(crate) is_draft: bool,
    #[serde(default)]
    pub(crate) mergeable: Option<String>,
    #[serde(default)]
    pub(crate) review_decision: Option<String>,
    #[serde(default)]
    pub(crate) checks_state: Option<String>,
    #[serde(default)]
    pub(crate) checks: Vec<GhCheck>,
    #[serde(default)]
    pub(crate) additions: u64,
    #[serde(default)]
    pub(crate) deletions: u64,
    #[serde(default)]
    pub(crate) changed_files: u64,
    // Evaluation & priority
    pub(crate) priority: Priority,
    pub(crate) priority_score: u8,
    pub(crate) priority_reason: String,
    pub(crate) recommended_lane: Lane,
    pub(crate) lane_reason: String,
    #[serde(default)]
    pub(crate) memories: Vec<HubMemoryHit>,
    #[serde(default)]
    pub(crate) affected_components: Vec<String>,
    /// Cache fingerprint (`updated_at` + `head_oid`) so unchanged items reuse cached triage.
    #[serde(default)]
    pub(crate) revision: String,
    /// True once `hippius-mem` recall ran for this revision (even when 0 memories matched).
    #[serde(default)]
    pub(crate) memories_checked: bool,
    /// Pre-fetched tail of failed CI job logs for failing PRs (cached per `head_oid`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) ci_failure_excerpt: Option<String>,
    /// A pull request's checks as they last settled (`passing` or `failing`) and the head they
    /// settled at: kept from the snapshot before while they run again, so a fix pushed, then
    /// pending, then passing reads as recovered, and a new head that fails as a new failure
    /// ([`events::diff_items`]). `None` until they settle once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) settled_checks: Option<SettledChecks>,
    /// An issue created here that `gh` has not listed yet ([`merge_created`]): not part of the
    /// list `gh` gave, so it does not make that list look full ([`events::diff_items`]). Kept
    /// in the cache, so a restart before `gh` lists it does not count it either.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) created_here: bool,
    /// Active or most recent lane pipeline working on this item (populated dynamically on view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pipeline: Option<HubPipelineSummary>,
}

/// A pull request's checks as they last settled ([`HubItem::settled_checks`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SettledChecks {
    /// `passing` or `failing`.
    pub(crate) state: String,
    /// The head commit they ran on.
    pub(crate) head_oid: Option<String>,
}

impl SettledChecks {
    /// The checks of a pull request at `head_oid` that are `state` now, if that is settled.
    pub(crate) fn of(state: Option<&str>, head_oid: Option<&String>) -> Option<Self> {
        matches!(state, Some("passing" | "failing")).then(|| Self {
            state: state.unwrap_or_default().to_owned(),
            head_oid: head_oid.cloned(),
        })
    }
}

/// Compact per-stage snapshot surfaced in the Hub for an active or recent pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubPipelineStageSummary {
    pub(crate) label: String,
    pub(crate) agent: String,
    #[serde(default)]
    pub(crate) model: Option<String>,
    pub(crate) status: StageStatus,
    #[serde(default)]
    pub(crate) run_id: Option<String>,
}

/// Compact summary of the PR attached to a pipeline's thread, if one has been opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubPipelinePrSummary {
    pub(crate) url: String,
    pub(crate) state: crate::thread::PullState,
    #[serde(default)]
    pub(crate) is_draft: Option<bool>,
}

/// Compact summary of the active or latest lane pipeline for a Hub issue/PR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubPipelineSummary {
    pub(crate) id: String,
    pub(crate) lane: Lane,
    pub(crate) status: PipelineStatus,
    pub(crate) current_stage: usize,
    pub(crate) stages: Vec<HubPipelineStageSummary>,
    #[serde(default)]
    pub(crate) active_run_id: Option<String>,
    pub(crate) created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pull_request: Option<HubPipelinePrSummary>,
    #[serde(default)]
    pub(crate) pr_review_submitted: bool,
    #[serde(default)]
    pub(crate) writable_pr: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) thread_state: Option<crate::thread::State>,
}

/// Summary of one monitored repository returned by `GET /api/hub`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubRepoView {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) selected: bool,
    pub(crate) exists: bool,
    pub(crate) branch: Option<String>,
    pub(crate) memory_repo: Option<String>,
    pub(crate) open_issues: usize,
    pub(crate) open_prs: usize,
    pub(crate) syncing: bool,
    pub(crate) last_synced: Option<u64>,
    pub(crate) error: Option<String>,
}

/// Reply to `GET /api/hub`.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent flags the page reads from the reply's JSON"
)]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubView {
    pub(crate) repos: Vec<HubRepoView>,
    pub(crate) items: Vec<HubItem>,
    pub(crate) syncing: bool,
    pub(crate) gh_available: bool,
    /// True while the background login-shell PATH scan is still in flight.
    pub(crate) gh_scanning: bool,
    /// Recent change events across monitored repos (newest first).
    pub(crate) events: Vec<HubEvent>,
    /// Count of unread change events for top-bar badges and inbox strips.
    pub(crate) unread_events: usize,
    /// `hub.json` was written by a newer Postil: this one neither reads nor saves it, so a
    /// change to the list here lasts only until it closes.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) list_not_saved: bool,
}

/// The repository's events check ([`github::check_repo_events_etag`]), sending `etag`. `gh api`
/// goes to github.com unless told a host, and the one the newest item was found on is the
/// repository's: with no item to tell it, there is no check (`None`), and a full fetch.
fn check_events(
    gh: &Path,
    dir: &Path,
    search_path: &std::ffi::OsStr,
    items: &HashMap<(WorkKind, u64), HubItem>,
    etag: Option<&str>,
) -> Option<github::EtagCheck> {
    // The newest item's, should the items hold two (a repository moved to another host).
    let host = items
        .values()
        .filter_map(|item| Some((github::url_host(&item.url)?, &item.created_at)))
        .max_by_key(|(_, created)| *created)
        .map(|(host, _)| host)?;
    Some(github::check_repo_events_etag(
        gh,
        dir,
        search_path,
        host,
        etag,
    ))
}

/// Callback invoked outside internal locks whenever a sync produces new [`HubEvent`]s.
pub(crate) type EventCallback = Arc<dyn Fn(&[HubEvent], &[HubItem]) + Send + Sync>;

#[derive(Debug, Default)]
struct SchedulerControl {
    running: AtomicBool,
    stop: AtomicBool,
    /// Whether a wake was asked for since the scheduler last woke. A flag rather than a bare
    /// notify, so a wake asked for while the thread is busy syncing is not lost.
    wake_lock: Mutex<bool>,
    wake_cv: Condvar,
}

/// The longest the scheduler sleeps while its tick reports work still waiting.
pub(crate) const PENDING_RETRY: Duration = Duration::from_secs(30);

/// The longest backoff after a failed sync, in seconds.
const MAX_BACKOFF_SECS: u64 = 900;

/// The longest a repository goes without a full issue and pull request fetch, whatever the
/// events `ETag` says: GitHub's events feed carries no check run or status events and can lag.
const FULL_REFRESH_SECS: u64 = 15 * 60;

/// How long an issue created here is kept in the list though a full fetch leaves it out:
/// a sync already under way fetched before it existed, and GitHub's list can lag behind its
/// creation. Past it, an issue a fetch leaves out is taken as gone (closed since, say).
const CREATED_GRACE_SECS: u64 = 5 * 60;

/// Merges into `items`, a full fetch, the issues created here that it leaves out, and keeps in
/// `pending` those still owed a fetch of their own: not listed yet, and created less than
/// [`CREATED_GRACE_SECS`] before `now`.
fn merge_created(pending: &mut Vec<(HubItem, u64)>, items: &mut Vec<HubItem>, now: u64) {
    pending.retain(|(created, at)| {
        if items
            .iter()
            .any(|i| i.kind == created.kind && i.number == created.number)
        {
            return false;
        }
        // A time ahead of now is a clock set back since: how long has passed is unknown, so
        // the grace is over rather than lasting until the clock catches up.
        if now
            .checked_sub(*at)
            .is_none_or(|passed| passed >= CREATED_GRACE_SECS)
        {
            return false;
        }
        items.push(created.clone());
        true
    });
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts of one repository's sync, each read on its own"
)]
#[derive(Debug, Default)]
struct RepoSyncState {
    items: Vec<HubItem>,
    /// Issues created here, with when: merged into what a full fetch returns until it lists
    /// them itself, or [`CREATED_GRACE_SECS`] passes ([`merge_created`]).
    pending_created: Vec<(HubItem, u64)>,
    syncing: bool,
    generation: u64,
    last_synced: Option<u64>,
    error: Option<String>,
    /// True after at least one cached or live snapshot has been established; suppresses event
    /// floods on the very first cold sync of a newly added repo.
    has_synced_once: bool,
    consecutive_errors: u32,
    next_retry_at: u64,
    events_etag: Option<String>,
    /// When the last full `gh issue list` and `gh pr list` fetch landed; `None` until one has
    /// in this process (a cached snapshot from disk does not count).
    last_full_fetch: Option<u64>,
    /// The next sync fetches in full, not trusting an unchanged events feed: a change Postil
    /// made itself (Mark ready) is not in the feed, and a Sync all that found this repository
    /// already syncing asked for one. Taken when a fetch starts.
    full_fetch_wanted: bool,
    /// The repository was not selected at some point since its snapshot was taken: what
    /// changed meanwhile is not news, so its next sync while selected raises no events.
    unwatched: bool,
}

impl RepoSyncState {
    /// Whether a sync is due at `now`: not in flight, past any backoff, and older than
    /// `interval_secs`. A timestamp in the future (the clock went back) counts as due rather
    /// than stalling syncs until the clock catches up.
    fn is_due(&self, now: u64, interval_secs: u64) -> bool {
        !self.syncing
            && !self.in_backoff(now)
            && self
                .last_synced
                .is_none_or(|ts| ts > now || now - ts >= interval_secs)
    }

    /// Whether a failed sync's backoff still holds at `now`. A retry time further ahead than
    /// the longest backoff means the clock went back, and the backoff is over.
    fn in_backoff(&self, now: u64) -> bool {
        self.next_retry_at > now && self.next_retry_at - now <= MAX_BACKOFF_SECS
    }

    /// Whether the events `ETag` may stand in for a full fetch: a full fetch landed within
    /// [`FULL_REFRESH_SECS`], and no pull request waits on something the events feed does not
    /// report (checks still running, mergeability GitHub has not computed yet). A draft marked
    /// ready is not reported either, and is left to the next full fetch: drafts can stay drafts
    /// for weeks, and holding the shortcut off for them would hold it off for good. So, for the
    /// same reason, are checks that wait only on a deployment's approval, and checks still
    /// pending on a pull request untouched for [`STALE_PENDING_SECS`] (a run queued for a
    /// runner that is offline): the full fetch sees them end within [`FULL_REFRESH_SECS`].
    fn etag_shortcut_allowed(&self, now: u64) -> bool {
        let fresh = self
            .last_full_fetch
            .is_some_and(|ts| ts <= now && now - ts < FULL_REFRESH_SECS);
        fresh
            && !self.items.iter().any(|item| {
                item.kind == WorkKind::PullRequest
                    && ((item.checks_state.as_deref() == Some("pending")
                        && !awaits_only_approval(item)
                        && !untouched_for(item, STALE_PENDING_SECS, now))
                        || item.mergeable.as_deref() == Some("UNKNOWN"))
            })
    }
}

/// Sorts `items` highest priority score first, then P0 to P3, then the newest updated, then
/// the highest number.
fn sort_by_priority(items: &mut [HubItem]) {
    items.sort_by(|a, b| {
        b.priority_score
            .cmp(&a.priority_score)
            .then_with(|| a.priority.cmp(&b.priority))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| b.number.cmp(&a.number))
    });
}

/// How long a pull request's checks may stay pending, with nothing else about it changing,
/// before the Hub stops holding the events shortcut off for them.
const STALE_PENDING_SECS: u64 = 3600;

/// Whether `item` was last updated on GitHub at least `secs` before `now`. Not when its time
/// cannot be read, or is ahead of `now`.
fn untouched_for(item: &HubItem, secs: u64, now: u64) -> bool {
    crate::usage::quota::parse_rfc3339_secs(&item.updated_at)
        .is_some_and(|updated| updated <= now && now - updated >= secs)
}

/// Whether every check of `item` that has not finished waits on someone's approval
/// (`WAITING`, a deployment's protection rule), and one does: nothing runs that could end
/// on its own. A commit status's state stands for its status.
fn awaits_only_approval(item: &HubItem) -> bool {
    let mut waiting = false;
    for check in &item.checks {
        match check.status.as_str() {
            "COMPLETED" | "SUCCESS" | "FAILURE" | "ERROR" => {}
            "WAITING" => waiting = true,
            _ => return false,
        }
    }
    waiting
}

#[derive(Debug, Default)]
struct Inner {
    repos: Vec<MonitoredRepo>,
    by_path: HashMap<String, RepoSyncState>,
    /// Cached opened [`Repo`] handles keyed by monitored path so repeated `/api/hub` and
    /// `/api/inbox` calls do not re-spawn `git rev-parse` and `git remote get-url origin`.
    repo_cache: HashMap<String, Arc<Repo>>,
    sync_generation: u64,
    newer_file: bool,
    /// `hub.json` as this process last read or wrote it: another Postil writes it too.
    seen: Option<crate::repo::FileStamp>,
    events: EventStore,
    event_seq: u64,
}

impl Inner {
    /// Whether a sync of `path` may start: it is monitored still (it may have been removed
    /// since it was picked) and none is under way.
    fn syncable(&self, path: &str) -> bool {
        self.repos.iter().any(|r| r.path == path)
            && !self.by_path.get(path).is_some_and(|e| e.syncing)
    }
}

/// Manages monitored repositories, background GitHub syncing, and `hippius-mem` priority triage.
#[derive(Clone)]
pub(crate) struct HubManager {
    file: Option<PathBuf>,
    events_file: Option<PathBuf>,
    agents: Scanner,
    memory: Memory,
    notify: Notify,
    inner: Arc<Mutex<Inner>>,
    on_events: Arc<Mutex<Option<EventCallback>>>,
    scheduler: Arc<SchedulerControl>,
    /// How many repositories sync at once, across every call that starts syncs: the
    /// scheduler's, Sync all, and one repository's.
    sync_slots: Arc<SyncSlots>,
    /// Held from taking a repository's items to writing them to its cache, so a write taken
    /// from older items never lands after one taken from newer. One for every repository, as
    /// what it holds is short: the repository's handle comes from [`Self::cached_repo`], kept
    /// from the first time it was opened (only then does `git` run), and the write is of one
    /// snapshot.
    cache_writes: Arc<Mutex<()>>,
}

/// The most repositories that sync at once ([`HubManager::sync_slots`]).
const MAX_CONCURRENT_SYNCS: usize = 4;

/// A count of the syncs under way, kept at [`MAX_CONCURRENT_SYNCS`] at most: a sync waits for
/// a slot, and gives it back as it ends, panicking included.
#[derive(Debug, Default)]
struct SyncSlots {
    taken: Mutex<usize>,
    freed: std::sync::Condvar,
}

impl SyncSlots {
    fn take(&self) -> SyncSlot<'_> {
        let mut taken = lock(&self.taken);
        while *taken >= MAX_CONCURRENT_SYNCS {
            taken = self
                .freed
                .wait(taken)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *taken += 1;
        SyncSlot { slots: self }
    }
}

struct SyncSlot<'a> {
    slots: &'a SyncSlots,
}

impl Drop for SyncSlot<'_> {
    fn drop(&mut self) {
        *lock(&self.slots.taken) -= 1;
        self.slots.freed.notify_one();
    }
}

impl std::fmt::Debug for HubManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = lock(&self.inner);
        f.debug_struct("HubManager")
            .field("file", &self.file)
            .field("repos", &inner.repos.len())
            .finish_non_exhaustive()
    }
}

/// Where [`HubManager::create_issue`] left the issue it made.
enum Kept {
    /// Kept with its repository's items; and the repository's cache to write, if it was synced.
    Listed(Option<(u64, Vec<HubItem>, Option<String>)>),
    /// The repository is no longer listed: kept nowhere.
    Unlisted,
    /// The repository must be selected, and the file's lock was not held: try again with it.
    LockFirst,
}

impl HubManager {
    /// Creates a new Hub manager backed by `<config dir>/hub.json` when `file` is `Some`.
    pub(crate) fn new(
        file: Option<PathBuf>,
        agents: Scanner,
        memory: Memory,
        notify: Notify,
    ) -> Self {
        // Stamped before the read: a write between the two is read again at the next change.
        let seen = file.as_deref().and_then(crate::repo::FileStamp::at);
        let (repos, newer_file) = file.as_deref().map_or((Vec::new(), false), load_monitored);
        let mut by_path = HashMap::new();
        let mut repo_cache = HashMap::new();
        let hydrated: Vec<(String, Arc<Repo>, Option<RepoCacheFile>)> = if repos.len() <= 1 {
            repos
                .iter()
                .filter_map(|entry| {
                    let repo = Arc::new(Repo::open(Path::new(&entry.path)).ok()?);
                    let cached = load_repo_cache(&repo);
                    Some((entry.path.clone(), repo, cached))
                })
                .collect()
        } else {
            let workers = std::thread::available_parallelism()
                .map_or(2, std::num::NonZeroUsize::get)
                .min(8)
                .min(repos.len());
            let next = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|scope| {
                let handles: Vec<_> = (0..workers)
                    .map(|_| {
                        let repos_ref = &repos;
                        let next_ref = &next;
                        scope.spawn(move || {
                            let mut out = Vec::new();
                            loop {
                                let idx =
                                    next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                let Some(entry) = repos_ref.get(idx) else {
                                    return out;
                                };
                                if let Ok(repo) = Repo::open(Path::new(&entry.path)) {
                                    let repo = Arc::new(repo);
                                    let cached = load_repo_cache(&repo);
                                    out.push((entry.path.clone(), repo, cached));
                                }
                            }
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .flat_map(|handle| handle.join().unwrap_or_default())
                    .collect()
            })
        };
        for (path, repo, cached) in hydrated {
            repo_cache.insert(path.clone(), repo);
            if let Some(cached) = cached {
                // A snapshot taken before the repository was last added (removed, maybe long
                // ago) is shown, but its first sync is a first, and raises no events for all
                // that changed since (`hydrate`).
                let listed = repos.iter().find(|r| r.path == path);
                let added_at = listed.map_or(0, |r| r.added_at);
                by_path.insert(
                    path,
                    RepoSyncState {
                        items: cached.items,
                        pending_created: Vec::new(),
                        syncing: false,
                        generation: 0,
                        last_synced: Some(cached.synced_at),
                        error: None,
                        has_synced_once: cached.synced_at >= added_at,
                        consecutive_errors: 0,
                        next_retry_at: 0,
                        events_etag: cached.events_etag,
                        last_full_fetch: None,
                        full_fetch_wanted: false,
                        // Not selected, its snapshot is not watched.
                        unwatched: listed.is_some_and(|r| !r.selected),
                    },
                );
            }
        }
        let events_file = file
            .as_deref()
            .and_then(Path::parent)
            .map(|dir| dir.join("hub-events.json"));
        let events = events_file
            .as_deref()
            .map_or_else(EventStore::default, EventStore::load);
        Self {
            file,
            events_file,
            agents,
            memory,
            notify,
            inner: Arc::new(Mutex::new(Inner {
                repos,
                by_path,
                repo_cache,
                sync_generation: 0,
                newer_file,
                seen,
                // Ids go on from the highest kept, so none repeats one stored, whatever the
                // clock did since (`ev-<time>-<seq>`).
                event_seq: events.highest_seq(),
                events,
            })),
            on_events: Arc::new(Mutex::new(None)),
            scheduler: Arc::new(SchedulerControl::default()),
            sync_slots: Arc::new(SyncSlots::default()),
            cache_writes: Arc::new(Mutex::new(())),
        }
    }

    /// Registers a listener invoked outside internal locks whenever a sync emits new events.
    pub(crate) fn set_event_listener(&self, listener: EventCallback) {
        *lock(&self.on_events) = Some(listener);
    }

    /// Starts the backend background sync scheduler (idempotent).
    /// Sleeps until the exact next due repo deadline (instead of polling every 15s) and invokes
    /// `on_tick` on each wake so deferred Autopilot items can drain as slots or quota free up.
    /// While `on_tick` returns true (work still waits), the sleep is at most
    /// [`PENDING_RETRY`], so a freed slot is used within that rather than a whole interval.
    pub(crate) fn start_scheduler(
        &self,
        interval_fn: Arc<dyn Fn() -> Duration + Send + Sync>,
        use_memory_fn: Arc<dyn Fn() -> bool + Send + Sync>,
        on_tick: Arc<dyn Fn() -> bool + Send + Sync>,
    ) {
        if self.scheduler.running.swap(true, Ordering::SeqCst) {
            return;
        }
        self.scheduler.stop.store(false, Ordering::SeqCst);
        // A wake from before the start (a repository added, a plan queued) is not one: the
        // first sync still waits out the grace below.
        *lock(&self.scheduler.wake_lock) = false;
        let manager = self.clone();
        let control = Arc::clone(&self.scheduler);
        let spawned = std::thread::Builder::new()
            .name("hub-scheduler".to_owned())
            .spawn(move || {
                // Brief initial grace period so app startup and login-shell PATH scan settle.
                let mut wait = Duration::from_secs(3);
                loop {
                    let mut woken = lock(&control.wake_lock);
                    if control.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    if !*woken {
                        woken = control
                            .wake_cv
                            .wait_timeout(woken, wait)
                            .map_or_else(|poisoned| poisoned.into_inner().0, |(guard, _)| guard);
                    }
                    *woken = false;
                    drop(woken);
                    if control.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let interval =
                        interval_fn().clamp(Duration::from_secs(30), Duration::from_secs(3600));
                    manager.sync_due(interval.as_secs(), use_memory_fn());
                    let pending = on_tick();
                    wait = manager.next_due_wait(interval.as_secs());
                    if pending {
                        wait = wait.min(PENDING_RETRY);
                    }
                }
                control.running.store(false, Ordering::SeqCst);
            });
        if spawned.is_err() {
            self.scheduler.running.store(false, Ordering::SeqCst);
        }
    }

    /// Computes the exact wait duration until the next selected repository becomes due for sync.
    pub(crate) fn next_due_wait(&self, interval_secs: u64) -> Duration {
        let inner = lock(&self.inner);
        // Read under the lock: a sync that landed while it was awaited stamped a later second,
        // which would read as a clock gone back, and so as due.
        let now = now_secs();
        let mut min_wait = interval_secs.max(30);
        let mut any_selected = false;
        for repo in &inner.repos {
            if !repo.selected || !Path::new(&repo.path).is_dir() {
                continue;
            }
            any_selected = true;
            let state = inner.by_path.get(&repo.path);
            if state.is_some_and(|s| s.syncing) {
                min_wait = min_wait.min(5);
                continue;
            }
            let due_at = match state {
                Some(s) if s.in_backoff(now) => s.next_retry_at,
                Some(s) if s.is_due(now, interval_secs) => now,
                Some(s) => s
                    .last_synced
                    .map_or(now, |ts| ts.saturating_add(interval_secs)),
                None => now,
            };
            let remaining = due_at.saturating_sub(now);
            min_wait = min_wait.min(remaining.max(1));
        }
        if !any_selected {
            return Duration::from_secs(interval_secs.max(30));
        }
        Duration::from_secs(min_wait.clamp(1, interval_secs.max(30)))
    }

    /// Whether the scheduler thread is running, and whether a listener takes the events.
    #[cfg(test)]
    pub(crate) fn background_state(&self) -> (bool, bool) {
        (
            self.scheduler.running.load(Ordering::SeqCst),
            lock(&self.on_events).is_some(),
        )
    }

    /// Wakes the background scheduler immediately (e.g., on settings change or window focus).
    pub(crate) fn wake_scheduler(&self) {
        *lock(&self.scheduler.wake_lock) = true;
        self.scheduler.wake_cv.notify_all();
    }

    /// Whether the scheduler was woken since this was last asked, clearing it: for tests with
    /// no scheduler running to take the wake.
    #[cfg(test)]
    pub(crate) fn take_wake(&self) -> bool {
        std::mem::take(&mut *lock(&self.scheduler.wake_lock))
    }

    /// Signals the background scheduler thread to exit cleanly.
    pub(crate) fn stop_scheduler(&self) {
        self.scheduler.stop.store(true, Ordering::SeqCst);
        *lock(&self.scheduler.wake_lock) = true;
        self.scheduler.wake_cv.notify_all();
    }

    /// Returns the current unread Hub event count without cloning items or inspecting repos.
    pub(crate) fn unread_events(&self) -> usize {
        lock(&self.inner).events.unread_count()
    }

    /// Marks one event (`Some(id)`) or all events (`None`) as read and persists the event store.
    pub(crate) fn mark_events_read(&self, id: Option<&str>) {
        let changed = {
            let mut inner = lock(&self.inner);
            let changed = inner.events.mark_read(id);
            if changed && let Some(file) = &self.events_file {
                inner.events.save(file);
            }
            changed
        };
        if changed {
            (self.notify)();
        }
    }

    /// Updates a PR's cached CI failure excerpt (called by proactive prep workers).
    pub(crate) fn set_ci_failure_excerpt(
        &self,
        repo_path: &str,
        number: u64,
        head_oid: &str,
        excerpt: String,
    ) {
        self.change_item(
            repo_path,
            |i| {
                i.kind == WorkKind::PullRequest
                    && i.number == number
                    && i.head_oid.as_deref() == Some(head_oid)
            },
            |slot| slot.ci_failure_excerpt = Some(excerpt),
        );
    }

    /// Draws the pull request of `repo_path` that `target` names (its URL or number) ready,
    /// once GitHub took the change (`POST api/pr/ready`): a sync whose events check finds nothing
    /// new keeps the items it holds, and would keep showing a draft, with Mark ready, until the
    /// next full fetch. A later fetch says what GitHub holds, a draft again included.
    pub(crate) fn mark_ready(&self, repo_path: &str, target: &str) {
        let number = target.parse::<u64>().ok();
        self.change_item(
            repo_path,
            |i| {
                i.kind == WorkKind::PullRequest
                    && i.is_draft
                    && (i.url == target || Some(i.number) == number)
            },
            |slot| slot.is_draft = false,
        );
        // A full fetch under way read the draft before GitHub took the change, and its items
        // replace these: the next sync reads GitHub again rather than trust the events feed,
        // which does not list the change.
        if let Some(state) = lock(&self.inner).by_path.get_mut(repo_path) {
            state.full_fetch_wanted = true;
        }
    }

    /// Applies `change` to the first item of `repo_path` that `find` matches, caches the items
    /// and tells the pages; does nothing when none matches.
    fn change_item(
        &self,
        repo_path: &str,
        find: impl Fn(&HubItem) -> bool,
        change: impl FnOnce(&mut HubItem),
    ) {
        let canonical = canonical_or_raw(repo_path);
        let writing = lock(&self.cache_writes);
        let to_save = {
            let mut inner = lock(&self.inner);
            let key = if inner.by_path.contains_key(&canonical) {
                canonical
            } else {
                repo_path.to_owned()
            };
            let Some(state) = inner.by_path.get_mut(&key) else {
                return;
            };
            let Some(slot) = state.items.iter_mut().find(|i| find(i)) else {
                return;
            };
            change(slot);
            // A repository never synced writes no cache, which a restart would read as a whole
            // snapshot (`keep_created`).
            state
                .last_synced
                .map(|ts| (key, ts, state.items.clone(), state.events_etag.clone()))
        };
        // The handle kept for the repository: opening one runs `git`, which every other
        // repository's cache write would wait for.
        if let Some((key, ts, items, etag)) = to_save
            && let Some(repo) = self.cached_repo(&key)
        {
            save_repo_cache(&repo, ts, &items, etag);
        }
        drop(writing);
        (self.notify)();
    }

    /// Syncs selected monitored repositories whose cache is older than `interval_secs` and whose
    /// backoff window has elapsed, using conditional `ETag` (`304 Not Modified`) checks to avoid
    /// unnecessary full issue/PR fetches.
    pub(crate) fn sync_due(&self, interval_secs: u64, use_memory: bool) {
        self.follow_file();
        let due_paths: Vec<String> = {
            let inner = lock(&self.inner);
            // Under the lock, as in `next_due_wait`.
            let now = now_secs();
            let mut selected_due = Vec::new();
            for repo in &inner.repos {
                if !repo.selected || !Path::new(&repo.path).is_dir() {
                    continue;
                }
                let due = inner
                    .by_path
                    .get(&repo.path)
                    .is_none_or(|s| s.is_due(now, interval_secs));
                if due {
                    selected_due.push(repo.path.clone());
                }
            }
            selected_due
        };
        self.sync_paths(due_paths, use_memory, false);
    }

    /// Returns a cached [`Repo`] handle for `path` when the directory still exists, opening and
    /// caching it on first access. Avoids spawning `git rev-parse` and `git remote get-url` on
    /// every `/api/hub` or `/api/inbox` request.
    pub(crate) fn cached_repo(&self, path: &str) -> Option<Arc<Repo>> {
        let folder = Path::new(path);
        if !folder.is_dir() {
            lock(&self.inner).repo_cache.remove(path);
            return None;
        }
        // Read in a statement of its own: a guard made in the `if let` would be held through
        // its body, which locks `inner` again.
        let cached = lock(&self.inner).repo_cache.get(path).cloned();
        if let Some(repo) = cached {
            if repo.postil_dir().parent().is_some_and(Path::exists) {
                return Some(repo);
            }
            lock(&self.inner).repo_cache.remove(path);
        }
        // A repository is listed by its root, where `.git` is (a folder, or a worktree's file):
        // without one, no repository opens, and `git` is not run to say so on every poll.
        if !folder.join(".git").exists() {
            return None;
        }
        let repo = Arc::new(Repo::open(folder).ok()?);
        let mut inner = lock(&self.inner);
        if inner.repos.iter().any(|r| r.path == path) {
            inner.repo_cache.insert(path.to_owned(), Arc::clone(&repo));
        }
        Some(repo)
    }

    /// Returns cached [`Repo`] handles for all existing monitored repositories without cloning or
    /// sorting Hub items.
    pub(crate) fn monitored_repos(&self) -> Vec<Arc<Repo>> {
        let paths: Vec<String> = {
            let inner = lock(&self.inner);
            inner.repos.iter().map(|r| r.path.clone()).collect()
        };
        paths
            .iter()
            .filter_map(|path| self.cached_repo(path))
            .collect()
    }

    /// Adds a local git repository path to the monitored list (idempotent; marks it selected).
    ///
    /// # Errors
    ///
    /// [`Error::NotARepository`] / [`Error::NotAFolder`] if `path` is not a valid git repo.
    pub(crate) fn add_repo(&self, path: &Path, use_memory: bool) -> Result<()> {
        let repo = Arc::new(Repo::open(path)?);
        let canonical = repo.root().to_string_lossy().into_owned();
        let cached = load_repo_cache(&repo);
        let added = {
            let held = self.lock_file();
            let mut inner = lock(&self.inner);
            let added = self.reread(&mut inner);
            let listed_at = inner
                .repos
                .iter()
                .find(|r| r.path == canonical)
                .map(|r| r.added_at);
            if let Some(existing) = inner.repos.iter_mut().find(|r| r.path == canonical) {
                existing.selected = true;
            } else {
                inner.repos.push(MonitoredRepo {
                    path: canonical.clone(),
                    selected: true,
                    added_at: now_secs(),
                });
            }
            inner
                .repo_cache
                .insert(canonical.clone(), Arc::clone(&repo));
            if let Some(cache) = cached {
                inner
                    .by_path
                    .entry(canonical.clone())
                    .or_insert(RepoSyncState {
                        items: cache.items,
                        pending_created: Vec::new(),
                        syncing: false,
                        generation: 0,
                        last_synced: Some(cache.synced_at),
                        error: None,
                        // Shown at once; but a cache written before the repository was listed
                        // (removed, maybe long ago, and added again here or in another window)
                        // makes its first sync a first, raising no events for all that changed
                        // since, as `hydrate` has it.
                        has_synced_once: listed_at.is_some_and(|at| cache.synced_at >= at),
                        consecutive_errors: 0,
                        next_retry_at: 0,
                        events_etag: cache.events_etag,
                        last_full_fetch: None,
                        full_fetch_wanted: false,
                        unwatched: false,
                    });
            }
            self.save_locked(&mut inner, held.as_ref());
            added
        };
        self.hydrate(added);
        self.sync_repo(&canonical, use_memory);
        self.wake_scheduler();
        Ok(())
    }

    /// Removes `path` from the monitored list.
    pub(crate) fn remove_repo(&self, path: &str) {
        let canonical = canonical_or_raw(path);
        let held = self.lock_file();
        let mut inner = lock(&self.inner);
        let added = self.reread(&mut inner);
        inner
            .repos
            .retain(|r| r.path != path && r.path != canonical);
        inner.by_path.remove(path);
        inner.by_path.remove(&canonical);
        inner.repo_cache.remove(path);
        inner.repo_cache.remove(&canonical);
        if inner.events.retain_repo_removed(path, &canonical)
            && let Some(file) = &self.events_file
        {
            inner.events.save(file);
        }
        self.save_locked(&mut inner, held.as_ref());
        drop(inner);
        drop(held);
        self.hydrate(added);
    }

    /// Selects or unselects `path` for the active priority queue filter.
    pub(crate) fn set_selected(&self, path: &str, selected: bool) {
        let canonical = canonical_or_raw(path);
        let held = self.lock_file();
        let mut inner = lock(&self.inner);
        let added = self.reread(&mut inner);
        if let Some(repo) = inner
            .repos
            .iter_mut()
            .find(|r| r.path == path || r.path == canonical)
        {
            repo.selected = selected;
            let path = repo.path.clone();
            if !selected {
                inner.by_path.entry(path).or_default().unwatched = true;
            }
            self.save_locked(&mut inner, held.as_ref());
        }
        drop(inner);
        drop(held);
        self.hydrate(added);
        if selected {
            self.wake_scheduler();
        }
    }

    /// Selects or unselects all monitored repositories.
    pub(crate) fn set_all_selected(&self, selected: bool) {
        let held = self.lock_file();
        let mut inner = lock(&self.inner);
        let added = self.reread(&mut inner);
        for repo in &mut inner.repos {
            repo.selected = selected;
        }
        if !selected {
            let paths: Vec<String> = inner.repos.iter().map(|r| r.path.clone()).collect();
            for path in paths {
                inner.by_path.entry(path).or_default().unwatched = true;
            }
        }
        self.save_locked(&mut inner, held.as_ref());
        drop(inner);
        drop(held);
        self.hydrate(added);
        if selected {
            self.wake_scheduler();
        }
    }

    /// Triggers a forced background GitHub + `hippius-mem` sync for all monitored repositories,
    /// bounded to at most 4 concurrent worker threads so large repo lists never flood `gh` or OS.
    pub(crate) fn sync_all(&self, use_memory: bool) {
        self.follow_file();
        let paths: Vec<String> = lock(&self.inner)
            .repos
            .iter()
            .map(|r| r.path.clone())
            .collect();
        self.sync_paths(paths, use_memory, true);
    }

    fn sync_paths(&self, paths: Vec<String>, use_memory: bool, force: bool) {
        let jobs: Vec<(String, u64)> = {
            let mut inner = lock(&self.inner);
            let mut scheduled = Vec::new();
            for path in paths {
                if !inner.syncable(&path) {
                    // One under way may take the events shortcut: the next one does not.
                    if force && let Some(entry) = inner.by_path.get_mut(&path) {
                        entry.full_fetch_wanted = true;
                    }
                    continue;
                }
                inner.sync_generation += 1;
                let gen_id = inner.sync_generation;
                let entry = inner.by_path.entry(path.clone()).or_default();
                entry.syncing = true;
                entry.generation = gen_id;
                entry.error = None;
                scheduled.push((path, gen_id));
            }
            scheduled
        };
        if jobs.is_empty() {
            return;
        }
        let workers = jobs.len().min(MAX_CONCURRENT_SYNCS);
        let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(jobs)));
        let mut spawned_count = 0usize;
        for _ in 0..workers {
            let manager = self.clone();
            let worker_queue = Arc::clone(&queue);
            let spawned = std::thread::Builder::new()
                .name("hub-sync".to_owned())
                .spawn(move || {
                    // Popped by a call of its own: a guard made in the `while let` would hold
                    // the queue through each sync, and the workers would run one at a time.
                    let next = || lock(&worker_queue).pop_front();
                    while let Some((path, generation)) = next() {
                        let _slot = manager.sync_slots.take();
                        manager.run_sync(&path, generation, use_memory, force);
                    }
                });
            if spawned.is_ok() {
                spawned_count += 1;
            }
        }
        if spawned_count == 0 {
            let next = || lock(&queue).pop_front();
            while let Some((path, generation)) = next() {
                let mut inner = lock(&self.inner);
                if let Some(entry) = inner.by_path.get_mut(&path)
                    && entry.generation == generation
                {
                    entry.syncing = false;
                    entry.error = Some("failed to spawn sync worker thread".to_owned());
                }
            }
            (self.notify)();
        }
    }

    /// Triggers a background sync for one monitored repository.
    pub(crate) fn sync_repo(&self, path: &str, use_memory: bool) {
        self.follow_file();
        let generation = {
            let mut inner = lock(&self.inner);
            if !inner.syncable(path) {
                return;
            }
            inner.sync_generation += 1;
            let gen_id = inner.sync_generation;
            let entry = inner.by_path.entry(path.to_owned()).or_default();
            entry.syncing = true;
            entry.generation = gen_id;
            entry.error = None;
            gen_id
        };
        let manager = self.clone();
        let target = path.to_owned();
        let spawned = std::thread::Builder::new()
            .name("hub-sync".to_owned())
            .spawn(move || {
                let _slot = manager.sync_slots.take();
                manager.run_sync(&target, generation, use_memory, true);
            });
        if let Err(err) = spawned {
            let mut inner = lock(&self.inner);
            if let Some(entry) = inner.by_path.get_mut(path)
                && entry.generation == generation
            {
                entry.syncing = false;
                entry.error = Some(format!("could not start sync thread: {err}"));
            }
            drop(inner);
            (self.notify)();
        }
    }

    /// Re-evaluates a single item with fresh `hippius-mem` recall and architecture map matching.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when the repo or item cannot be found.
    pub(crate) fn evaluate_item(
        &self,
        repo_path: &str,
        kind: WorkKind,
        number: u64,
        use_memory: bool,
    ) -> Result<HubItem> {
        let canonical = canonical_or_raw(repo_path);
        let (key_used, existing) = {
            let inner = lock(&self.inner);
            let found = inner
                .by_path
                .get(&canonical)
                .map(|s| (canonical.as_str(), s))
                .or_else(|| inner.by_path.get(repo_path).map(|s| (repo_path, s)));
            found.and_then(|(k, s)| {
                s.items
                    .iter()
                    .find(|i| i.kind == kind && i.number == number)
                    .cloned()
                    .map(|item| (k.to_owned(), item))
            })
        }
        .ok_or_else(|| Error::BadRequest(format!("item #{number} not found in {repo_path}")))?;

        let repo = Repo::open(Path::new(&key_used))?;
        let memory_repo = repo.memory_name();
        let components = repo_components(&repo);
        // Checked only by a recall that was made: one that failed leaves the item to ask again.
        let recalled = use_memory.then(|| {
            let query = format!("{} {}", existing.title, existing.labels.join(" "));
            self.memory.recall_for_hub_repo(&HubRecallRequest {
                repo_dir: repo.root(),
                repo_name: memory_repo.as_deref(),
                query: &query,
                limit: 4,
                wait_for_check: false,
            })
        });
        let memories_checked = matches!(recalled, Some(Ok(_)));
        let memories = recalled
            .and_then(std::result::Result::ok)
            .unwrap_or_default();
        let mut updated = re_score_item(existing, memories, &components);
        updated.memories_checked = memories_checked;

        let writing = lock(&self.cache_writes);
        let to_save = {
            let mut inner = lock(&self.inner);
            inner.by_path.get_mut(&key_used).map(|state| {
                if let Some(slot) = state
                    .items
                    .iter_mut()
                    .find(|i| i.kind == kind && i.number == number)
                {
                    // The item as it is now is scored with the memories found, not the copy
                    // read before the recall: a sync may have landed meanwhile with a newer
                    // revision, or a CI log been stored on it, which the copy would put back
                    // without. At a newer revision (retitled, relabelled), the recall asked
                    // after the old one: the item keeps its own memories and is asked again.
                    if slot.revision == updated.revision {
                        updated =
                            re_score_item(slot.clone(), updated.memories.clone(), &components);
                        updated.memories_checked = memories_checked;
                    } else {
                        updated = re_score_item(slot.clone(), slot.memories.clone(), &components);
                        updated.memories_checked = false;
                    }
                    *slot = updated.clone();
                }
                // A repository never synced writes no cache (`keep_created`).
                state
                    .last_synced
                    .map(|ts| (ts, state.items.clone(), state.events_etag.clone()))
            })
        };
        if let Some(Some((ts, items_snapshot, etag))) = to_save {
            save_repo_cache(&repo, ts, &items_snapshot, etag);
        }
        drop(writing);
        (self.notify)();
        Ok(updated)
    }

    /// Creates a new GitHub issue in a monitored repository via `gh issue create`, evaluates it
    /// immediately for the Hub queue, and caches it locally.
    ///
    /// # Errors
    ///
    /// Returns [`Error::BadRequest`] for an empty title or unmonitored repository, or
    /// [`Error::GitHub`] when `gh` is unavailable or fails.
    pub(crate) fn create_issue(
        &self,
        repo_path: &str,
        new: &github::NewIssue<'_>,
        use_memory: bool,
    ) -> Result<HubItem> {
        let title = new.title.trim();
        if title.is_empty() {
            return Err(Error::BadRequest("issue title cannot be empty".to_owned()));
        }
        let canonical = canonical_or_raw(repo_path);
        let key_used = {
            let inner = lock(&self.inner);
            inner
                .repos
                .iter()
                .find(|r| r.path == canonical || r.path == repo_path)
                .map(|r| r.path.clone())
        }
        .ok_or_else(|| Error::BadRequest(format!("repository is not in Hub: {repo_path}")))?;

        let repo = Repo::open(Path::new(&key_used))?;
        let search_path = self.agents.wait();
        let Some(gh) = agents::find_program("gh", &search_path) else {
            return Err(Error::GitHub {
                command: "gh issue create".to_owned(),
                message: "GitHub CLI (`gh`) is not installed on PATH".to_owned(),
            });
        };

        let created = github::create_issue(
            &gh,
            repo.root(),
            &search_path,
            &github::NewIssue {
                title,
                body: new.body.trim_end(),
                labels: new.labels,
            },
        )?;

        let repo_name = repo.name();
        let memory_repo = repo.memory_name();
        let components = repo_components(&repo);
        let recalled = use_memory.then(|| {
            let query = format!("{} {}", created.title, created.labels.join(" "));
            self.memory.recall_for_hub_repo(&HubRecallRequest {
                repo_dir: repo.root(),
                repo_name: memory_repo.as_deref(),
                query: &query,
                limit: 3,
                wait_for_check: false,
            })
        });
        let memories_checked = matches!(recalled, Some(Ok(_)));
        let memories = recalled
            .and_then(std::result::Result::ok)
            .unwrap_or_default();
        let mut item = evaluate_issue(&key_used, &repo_name, created, memories, &components);
        item.memories_checked = memories_checked;

        // The file's lock only when the list is to change (the repository to be selected): it
        // may wait as long as another window holds it, and making an issue need not. Whether
        // it must is known only once the list is read again under the other locks; then they
        // are let go, the file's lock taken first, as the lock order has it, and all done
        // again under it: a save without it could undo the other window's change.
        let mut needs_select = false;
        let (held, writing, to_save, added) = loop {
            let held = if needs_select { self.lock_file() } else { None };
            let writing = lock(&self.cache_writes);
            let (to_save, added) = self.keep_created(&key_used, &item, needs_select, held.as_ref());
            if matches!(to_save, Kept::LockFirst) {
                // Unselected meanwhile: again, with the file's lock.
                drop(writing);
                drop(held);
                self.hydrate(added);
                needs_select = true;
                continue;
            }
            break (held, writing, to_save, added);
        };
        if let Kept::Listed(Some((ts, items, etag))) = &to_save {
            save_repo_cache(&repo, *ts, items, etag.clone());
        }
        drop(writing);
        drop(held);
        self.hydrate(added);
        if matches!(to_save, Kept::Listed(_)) {
            (self.notify)();
        }
        Ok(item)
    }

    /// Keeps `item`, an issue just made in `key`, with its repository's items under the locks
    /// [`Self::create_issue`] holds, and selects the repository when it is not: only when
    /// `may_select` (the file's lock was asked for), else [`Kept::LockFirst`]. Returns where it
    /// was kept, and the repositories the list read again newly holds.
    fn keep_created(
        &self,
        key: &str,
        item: &HubItem,
        may_select: bool,
        held: Option<&std::fs::File>,
    ) -> (Kept, Vec<String>) {
        let mut inner = lock(&self.inner);
        let added = self.reread(&mut inner);
        // Removed from the Hub while GitHub made the issue: it is made, and kept
        // nowhere here, as a state put back would outlive the repository's removal and
        // stand in for its cache if it were added again.
        let Some(entry) = inner.repos.iter_mut().find(|r| r.path == key) else {
            return (Kept::Unlisted, added);
        };
        // Selected, so the newly created issue is visible immediately.
        if !entry.selected {
            if !may_select {
                return (Kept::LockFirst, added);
            }
            entry.selected = true;
            self.save_locked(&mut inner, held);
        }
        let state = inner.by_path.entry(key.to_owned()).or_default();
        state.items.retain(|existing| {
            !(existing.kind == WorkKind::Issue && existing.number == item.number)
        });
        let created = HubItem {
            created_here: true,
            ..item.clone()
        };
        state.items.push(created.clone());
        // Only issues are created here, so the number alone names one.
        state
            .pending_created
            .retain(|(existing, _)| existing.number != item.number);
        state.pending_created.push((created, now_secs()));
        // A repository never synced is not made to look synced: its next sync stays due,
        // and no cache is written, which a restart would read as a whole snapshot of the
        // one issue made here (`has_synced_once`).
        let to_save = state
            .last_synced
            .map(|ts| (ts, state.items.clone(), state.events_etag.clone()));
        (Kept::Listed(to_save), added)
    }

    /// Whether `repo_path` is one of the repositories the Hub monitors.
    pub(crate) fn is_monitored(&self, repo_path: &str) -> bool {
        let canonical = canonical_or_raw(repo_path);
        lock(&self.inner)
            .repos
            .iter()
            .any(|r| r.path == repo_path || r.path == canonical)
    }

    /// Whether the Hub holds a snapshot of `repo_path`'s issues and pull requests, so an item
    /// [`Self::find_item`] does not find is one that is gone (closed, merged), not one the Hub
    /// never saw.
    pub(crate) fn has_snapshot(&self, repo_path: &str) -> bool {
        let canonical = canonical_or_raw(repo_path);
        let inner = lock(&self.inner);
        inner
            .by_path
            .get(&canonical)
            .or_else(|| inner.by_path.get(repo_path))
            .is_some_and(|state| state.has_synced_once)
    }

    /// Stores `items` as the synced snapshot of `repo_path`, as a sync that fetched them would,
    /// and monitors the repository (selected) if it was not, as only a monitored one is synced.
    #[cfg(test)]
    pub(crate) fn seed_snapshot(&self, repo_path: &str, items: Vec<HubItem>) {
        let mut inner = lock(&self.inner);
        let path = canonical_or_raw(repo_path);
        if !inner.repos.iter().any(|repo| repo.path == path) {
            inner.repos.push(MonitoredRepo {
                path: path.clone(),
                selected: true,
                added_at: now_secs(),
            });
        }
        let state = inner.by_path.entry(path).or_default();
        state.items = items;
        state.has_synced_once = true;
        state.last_synced.get_or_insert_with(now_secs);
    }

    /// Finds a cached Hub item by repo path, kind, and number.
    pub(crate) fn find_item(
        &self,
        repo_path: &str,
        kind: WorkKind,
        number: u64,
    ) -> Option<HubItem> {
        let canonical = canonical_or_raw(repo_path);
        let inner = lock(&self.inner);
        inner
            .by_path
            .get(&canonical)
            .or_else(|| inner.by_path.get(repo_path))?
            .items
            .iter()
            .find(|item| item.kind == kind && item.number == number)
            .cloned()
    }

    /// Whether `item` is missing from `repo_path`'s snapshot only because a full list left it
    /// out, as it may be still open past its end ([`events::may_be_past_the_end`]).
    pub(crate) fn may_be_past_the_end(&self, repo_path: &str, item: &HubItem) -> bool {
        let canonical = canonical_or_raw(repo_path);
        let inner = lock(&self.inner);
        inner
            .by_path
            .get(&canonical)
            .or_else(|| inner.by_path.get(repo_path))
            .is_some_and(|state| events::may_be_past_the_end(&state.items, item))
    }

    /// Current view of all monitored repos and the priority-ranked queue for selected repos.
    pub(crate) fn view(&self) -> HubView {
        struct RepoSnapshot {
            entry: MonitoredRepo,
            syncing: bool,
            last_synced: Option<u64>,
            error: Option<String>,
            open_issues: usize,
            open_prs: usize,
            /// A selected repository's items; none for another, which shows only its counts.
            items: Vec<HubItem>,
        }
        let (gh_available, gh_scanning) = match self.agents.find_program("gh") {
            agents::ProgramLookup::Found(_) => (true, false),
            agents::ProgramLookup::Scanning => (false, true),
            agents::ProgramLookup::Missing => (false, false),
        };
        self.follow_file();
        // Snapshot in-memory state under the lock, then perform git/fs checks unlocked.
        let snapshot: Vec<RepoSnapshot> = {
            let inner = lock(&self.inner);
            inner
                .repos
                .iter()
                .map(|entry| {
                    let sync = inner.by_path.get(&entry.path);
                    let all = sync.map_or(&[][..], |s| s.items.as_slice());
                    let count = |kind| all.iter().filter(|i| i.kind == kind).count();
                    RepoSnapshot {
                        entry: entry.clone(),
                        syncing: sync.is_some_and(|s| s.syncing),
                        last_synced: sync.and_then(|s| s.last_synced),
                        error: sync.and_then(|s| s.error.clone()),
                        open_issues: count(WorkKind::Issue),
                        open_prs: count(WorkKind::PullRequest),
                        items: if entry.selected {
                            all.to_vec()
                        } else {
                            Vec::new()
                        },
                    }
                })
                .collect()
        };

        let mut repos = Vec::with_capacity(snapshot.len());
        let mut items = Vec::new();
        let mut any_syncing = false;

        for RepoSnapshot {
            entry,
            syncing,
            last_synced,
            error,
            open_issues,
            open_prs,
            items: repo_items,
        } in snapshot
        {
            let folder = Path::new(&entry.path);
            let opened = self.cached_repo(&entry.path);
            let exists = opened.is_some() || folder.is_dir();
            let name = opened.as_deref().map_or_else(
                || {
                    folder
                        .file_name()
                        .map_or_else(|| entry.path.clone(), |n| n.to_string_lossy().into_owned())
                },
                Repo::name,
            );
            let branch = opened.as_deref().and_then(|r| r.branch().ok());
            let memory_repo = opened.as_deref().and_then(Repo::memory_name);
            any_syncing |= syncing;

            repos.push(HubRepoView {
                path: entry.path,
                name,
                selected: entry.selected,
                exists,
                branch,
                memory_repo,
                open_issues,
                open_prs,
                syncing,
                last_synced,
                error,
            });

            items.extend(repo_items);
        }

        sort_by_priority(&mut items);

        let inner = lock(&self.inner);
        let (events, unread_events) = (inner.events.all(), inner.events.unread_count());
        let list_not_saved = inner.newer_file;
        drop(inner);

        HubView {
            repos,
            items,
            syncing: any_syncing,
            gh_available,
            gh_scanning,
            events,
            unread_events,
            list_not_saved,
        }
    }

    fn run_sync(&self, path: &str, generation: u64, use_memory: bool, force: bool) {
        let result = self.fetch_repo_items(path, use_memory, force);
        // Before the events are saved: a repository the other window removed meanwhile has its
        // events dropped first, not written back.
        self.follow_file();
        let writing = lock(&self.cache_writes);
        let (cache_to_write, emitted_events, items_snapshot) = {
            let mut inner = lock(&self.inner);
            // One no longer listed has its events dropped below, as the other window removed it.
            let selected = inner
                .repos
                .iter()
                .find(|r| r.path == path)
                .is_none_or(|r| r.selected);
            let Some(state) = inner.by_path.get_mut(path) else {
                return;
            };
            if state.generation != generation {
                return;
            }
            state.syncing = false;
            match result {
                Ok(SyncFetch::Unchanged) => {
                    // Issues created during this sync are in `items` already, and nothing
                    // replaces `items` here: they stay pending until a full fetch lists them.
                    state.last_synced = Some(now_secs());
                    state.error = None;
                    state.consecutive_errors = 0;
                    state.next_retry_at = 0;
                    (None, Vec::new(), Vec::new())
                }
                Ok(SyncFetch::Updated { mut items, etag }) => {
                    merge_created(&mut state.pending_created, &mut items, now_secs());
                    // An excerpt stored while this sync fetched was not in the items it
                    // started from: keep it for a pull request at the same head.
                    carry_ci_excerpts(&state.items, &mut items);
                    carry_settled_checks(&state.items, &mut items);
                    carry_evaluations(&state.items, &mut items);
                    let ts = now_secs();
                    let prev_items = std::mem::replace(&mut state.items, items.clone());
                    // Not selected (a Sync all takes every repository), or not since the last
                    // snapshot: it is brought up to date, and nothing it finds is news.
                    let watched = !std::mem::replace(&mut state.unwatched, !selected) && selected;
                    let had_synced = state.has_synced_once && watched;
                    state.has_synced_once = true;
                    state.last_synced = Some(ts);
                    state.last_full_fetch = Some(ts);
                    state.error = None;
                    state.consecutive_errors = 0;
                    state.next_retry_at = 0;
                    if etag.is_some() {
                        state.events_etag.clone_from(&etag);
                    }
                    let saved_etag = state.events_etag.clone();
                    let emitted = if had_synced {
                        let mut seq = inner.event_seq;
                        let diff = events::diff_items(&prev_items, &items, ts, &mut seq);
                        inner.event_seq = seq;
                        if !diff.is_empty() {
                            inner.events.push_many(diff.clone());
                            if let Some(file) = &self.events_file {
                                inner.events.save(file);
                            }
                        }
                        diff
                    } else {
                        Vec::new()
                    };
                    (Some((ts, items.clone(), saved_etag)), emitted, items)
                }
                Err(error) => {
                    state.error = Some(error);
                    state.consecutive_errors = state.consecutive_errors.saturating_add(1);
                    let shift = state.consecutive_errors.saturating_sub(1).min(3);
                    let backoff_secs = (120u64 << shift).min(MAX_BACKOFF_SECS);
                    state.next_retry_at = now_secs().saturating_add(backoff_secs);
                    (None, Vec::new(), Vec::new())
                }
            }
        };
        if let Some((ts, items, etag)) = cache_to_write
            && let Some(repo) = self.cached_repo(path)
        {
            save_repo_cache(&repo, ts, &items, etag);
        }
        drop(writing);
        if !emitted_events.is_empty()
            && let Some(listener) = lock(&self.on_events).clone()
        {
            listener(&emitted_events, &items_snapshot);
        }
        (self.notify)();
    }

    fn fetch_repo_items(
        &self,
        path: &str,
        use_memory: bool,
        force: bool,
    ) -> std::result::Result<SyncFetch, String> {
        const MAX_COLD_SYNC_RECALLS: usize = 15;
        let repo = Repo::open(Path::new(path)).map_err(|e| error_chain(&e))?;
        let search_path = self.agents.wait();
        let Some(gh) = agents::find_program("gh", &search_path) else {
            return Err("GitHub CLI (`gh`) is not installed on PATH".to_owned());
        };
        let (prev_by_key, prev_etag, shortcut) = {
            let mut inner = lock(&self.inner);
            let wanted = inner
                .by_path
                .get_mut(path)
                .is_some_and(|s| std::mem::take(&mut s.full_fetch_wanted));
            let state = inner.by_path.get(path);
            let prev_map = state.map_or_default(|s| {
                s.items
                    .iter()
                    .map(|i| ((i.kind, i.number), i.clone()))
                    .collect::<HashMap<(WorkKind, u64), HubItem>>()
            });
            let etag = state.and_then(|s| s.events_etag.clone());
            let shortcut = !wanted
                && state.is_some_and(|s| s.has_synced_once && s.etag_shortcut_allowed(now_secs()));
            (prev_map, etag, shortcut)
        };

        let check = check_events(
            &gh,
            repo.root(),
            &search_path,
            &prev_by_key,
            // Sent whether or not the shortcut may be taken: an unchanged feed costs no rate
            // limit, and a full fetch follows all the same when it may not.
            prev_etag.as_deref(),
        );
        let new_etag = match check {
            Some(github::EtagCheck::Unchanged) if !force && shortcut => {
                return Ok(SyncFetch::Unchanged);
            }
            Some(github::EtagCheck::Changed(etag)) => etag,
            Some(github::EtagCheck::Unchanged) => prev_etag,
            None => None,
        };

        let (issues, prs) = std::thread::scope(|scope| {
            let pr_handle = scope.spawn(|| github::list_prs(&gh, repo.root(), &search_path));
            let issues = github::list_issues(&gh, repo.root(), &search_path);
            let prs = pr_handle.join().expect("gh pr list thread does not panic");
            (issues, prs)
        });
        let issues = issues.map_err(|e| error_chain(&e))?;
        let prs = prs.map_err(|e| error_chain(&e))?;

        let repo_name = repo.name();
        let memory_repo = repo.memory_name();
        let components = repo_components(&repo);
        let mem_ready = use_memory && self.memory.is_ready();

        // Pre-evaluate deterministically so on cold sync we can cap hippius-mem recalls to the
        // highest-priority items instead of spawning 50+ CLI subprocesses at once.
        let mut items = Vec::with_capacity(issues.len() + prs.len());
        for issue in issues {
            items.push(evaluate_issue(
                path,
                &repo_name,
                issue,
                Vec::new(),
                &components,
            ));
        }
        for pr in prs {
            let prev = prev_by_key.get(&(WorkKind::PullRequest, pr.number));
            let cached_ci_excerpt = prev
                .filter(|p| p.head_oid.as_deref() == Some(pr.head_oid.as_str()))
                .and_then(|p| p.ci_failure_excerpt.clone());
            let mut evaluated = evaluate_pr(path, &repo_name, pr, Vec::new(), &components);
            evaluated.ci_failure_excerpt = cached_ci_excerpt;
            items.push(evaluated);
        }

        let recall_jobs = collect_recall_jobs(
            &items,
            &prev_by_key,
            use_memory,
            prev_by_key.is_empty().then_some(MAX_COLD_SYNC_RECALLS),
        );
        let fresh_memories = self.recall_batch(repo.root(), memory_repo.as_deref(), &recall_jobs);
        let checked_now = mem_ready || self.memory.is_ready();

        let items = items
            .into_iter()
            .map(|item| {
                let key = (item.kind, item.number);
                let (memories, checked) = resolve_item_memories(
                    use_memory,
                    prev_by_key.get(&key),
                    &item.revision,
                    fresh_memories.get(&key),
                    checked_now && fresh_memories.contains_key(&key),
                );
                let mut scored = re_score_item(item, memories, &components);
                scored.memories_checked = checked;
                scored
            })
            .collect();

        Ok(SyncFetch::Updated {
            items,
            etag: new_etag,
        })
    }

    fn recall_batch(
        &self,
        repo_dir: &Path,
        memory_repo: Option<&str>,
        jobs: &[((WorkKind, u64), String)],
    ) -> HashMap<(WorkKind, u64), Vec<HubMemoryHit>> {
        if jobs.is_empty() {
            return HashMap::new();
        }
        let workers = jobs.len().min(4);
        let next = std::sync::atomic::AtomicUsize::new(0);
        // One recall that fails stops the rest: without the daemon the CLI asks, or with
        // memory not ready, every one would fail alike. Those left are asked on a later sync.
        let failed = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    let next_ref = &next;
                    let failed_ref = &failed;
                    scope.spawn(move || {
                        let mut out = Vec::new();
                        loop {
                            if failed_ref.load(Ordering::Relaxed) {
                                return out;
                            }
                            let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                            let Some((key, query)) = jobs.get(idx) else {
                                return out;
                            };
                            match self.memory.recall_for_hub_repo(&HubRecallRequest {
                                repo_dir,
                                repo_name: memory_repo,
                                query,
                                limit: 3,
                                wait_for_check: true,
                            }) {
                                Ok(hits) => out.push((*key, hits)),
                                Err(_) => failed_ref.store(true, Ordering::Relaxed),
                            }
                        }
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap_or_default())
                .collect()
        })
    }

    /// Takes `hub.json`'s lock for a change to the monitored list, held until the change is
    /// saved ([`Self::save_locked`]). Taken before [`Self::inner`], so its wait (another Postil
    /// saving) holds up nothing else here. `None` with no file, or when the lock cannot be
    /// had: the change is then made all the same, as one Postil alone would.
    fn lock_file(&self) -> Option<std::fs::File> {
        let file = self.file.as_deref()?;
        crate::files::lock(&file.with_extension("lock")).ok()
    }

    /// Reads the monitored list in again when another Postil wrote `hub.json` since this one
    /// last read or wrote it: a change, under the file's lock ([`Self::lock_file`]), is made to
    /// the list as it is now, so neither process's save drops a repository the other added, or
    /// brings back one it removed. What this one kept for a repository no longer listed goes,
    /// its events too, as the other removed them. Returns the repositories newly listed, whose
    /// cached items [`Self::hydrate`] reads, outside the locks.
    fn reread(&self, inner: &mut Inner) -> Vec<String> {
        let Some(file) = self.file.as_deref() else {
            return Vec::new();
        };
        if inner.newer_file {
            return Vec::new();
        }
        let stamp = crate::repo::FileStamp::at(file);
        // Gone is no change: a list read back as empty would drop every repository.
        if stamp.is_none() || stamp == inner.seen {
            return Vec::new();
        }
        // A file written unreadable while this one runs (a hand edit gone wrong; its bytes are
        // kept aside) is no change either, as one gone is: this process still holds the list,
        // and its next save writes it whole. (At start, with no list held, such a file is read
        // as empty, as every Postil file is: `Stored::Nothing`.)
        let repos = match load_versioned::<HubFile>(file, HUB_VERSION) {
            Stored::Current(hub) => hub.repos,
            Stored::Newer => {
                inner.newer_file = true;
                return Vec::new();
            }
            Stored::Nothing => return Vec::new(),
        };
        let held: HashSet<String> = inner.repos.iter().map(|r| r.path.clone()).collect();
        let listed: HashSet<String> = repos.iter().map(|r| r.path.clone()).collect();
        let added = repos
            .iter()
            .filter(|r| !held.contains(&r.path))
            .map(|r| r.path.clone())
            .collect();
        let mut events_dropped = false;
        for gone in held.difference(&listed) {
            events_dropped |= inner.events.retain_repo_removed(gone, gone);
        }
        if events_dropped && let Some(events_file) = &self.events_file {
            inner.events.save(events_file);
        }
        inner.repos = repos;
        inner.seen = stamp;
        inner.by_path.retain(|path, _| listed.contains(path));
        inner.repo_cache.retain(|path, _| listed.contains(path));
        added
    }

    /// Picks up a change another Postil made to `hub.json` (see [`Self::reread`]): called as
    /// the scheduler looks for work and as the Hub is shown, so a repository the other window
    /// removed stops syncing here, and one it added starts. With no file lock: a save is a
    /// rename, so the file read is one save or the next, never half of one.
    fn follow_file(&self) {
        let (changed, added) = {
            let mut inner = lock(&self.inner);
            let seen = inner.seen;
            let added = self.reread(&mut inner);
            (inner.seen != seen, added)
        };
        self.hydrate(added);
        // A repository gone, with its events, or one come: a page waiting for a push reads.
        if changed {
            (self.notify)();
        }
    }

    /// Opens each of `paths`, newly listed by another Postil, and shows its cached items, as
    /// at start (`new`): read outside the locks, as opening runs `git`. A cache taken since the
    /// repository was listed makes its first sync here no first, so what changed since raises
    /// events; an older one (a repository added again, its cache from before) is shown but
    /// not trusted, as in [`Self::add_repo`]. A sync that started meanwhile, from nothing, is
    /// given the cache too, as it reads what it started from only once it ends.
    fn hydrate(&self, paths: Vec<String>) {
        for path in paths {
            let Ok(repo) = Repo::open(Path::new(&path)) else {
                continue;
            };
            let repo = Arc::new(repo);
            let cached = load_repo_cache(&repo);
            let mut inner = lock(&self.inner);
            let Some(added_at) = inner
                .repos
                .iter()
                .find(|r| r.path == path)
                .map(|r| r.added_at)
            else {
                continue;
            };
            inner
                .repo_cache
                .entry(path.clone())
                .or_insert_with(|| Arc::clone(&repo));
            let Some(cache) = cached else {
                continue;
            };
            let state = inner.by_path.entry(path).or_default();
            if state.has_synced_once || state.last_synced.is_some() || !state.items.is_empty() {
                continue;
            }
            state.has_synced_once = cache.synced_at >= added_at;
            state.items = cache.items;
            state.last_synced = Some(cache.synced_at);
            state.events_etag = cache.events_etag;
        }
    }

    /// Saves the monitored list. `held` is the file's lock, if [`Self::lock_file`] got it: with
    /// none (it waited too long), another Postil may have saved between this save and the stamp
    /// taken after it, so none is kept, and the next change reads the file again.
    fn save_locked(&self, inner: &mut Inner, held: Option<&std::fs::File>) {
        if inner.newer_file {
            return;
        }
        let Some(file) = &self.file else { return };
        let stored = HubFile {
            version: HUB_VERSION,
            repos: inner.repos.clone(),
        };
        if save_json_relaxed(file, &stored).is_ok() {
            inner.seen = held.and_then(|_| crate::repo::FileStamp::at(file));
        }
    }
}

enum SyncFetch {
    Unchanged,
    Updated {
        items: Vec<HubItem>,
        etag: Option<String>,
    },
}

fn collect_recall_jobs(
    items: &[HubItem],
    prev_by_key: &HashMap<(WorkKind, u64), HubItem>,
    use_memory: bool,
    cold_limit: Option<usize>,
) -> Vec<((WorkKind, u64), String)> {
    if !use_memory {
        return Vec::new();
    }
    let mut candidates: Vec<(u8, (WorkKind, u64), String)> = items
        .iter()
        .filter_map(|item| {
            let key = (item.kind, item.number);
            let has_cached = prev_by_key.get(&key).is_some_and(|p| {
                p.revision == item.revision && (p.memories_checked || !p.memories.is_empty())
            });
            if has_cached {
                return None;
            }
            Some((
                item.priority_score,
                key,
                format!("{} {}", item.title, item.labels.join(" ")),
            ))
        })
        .collect();
    if let Some(limit) = cold_limit
        && candidates.len() > limit
    {
        candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
        candidates.truncate(limit);
    }
    candidates
        .into_iter()
        .map(|(_, key, query)| (key, query))
        .collect()
}

fn resolve_item_memories(
    use_memory: bool,
    prev: Option<&HubItem>,
    rev: &str,
    fresh: Option<&Vec<HubMemoryHit>>,
    checked_now: bool,
) -> (Vec<HubMemoryHit>, bool) {
    if !use_memory {
        return (Vec::new(), false);
    }
    if let Some(p) = prev
        && p.revision == rev
        && (p.memories_checked || !p.memories.is_empty())
    {
        return (p.memories.clone(), true);
    }
    (fresh.cloned().unwrap_or_default(), checked_now)
}

/// Evaluates an open GitHub Issue deterministically + with `hippius-mem` context.
pub(crate) fn evaluate_issue(
    repo_path: &str,
    repo_name: &str,
    issue: GhIssue,
    memories: Vec<HubMemoryHit>,
    components: &[String],
) -> HubItem {
    let rev = issue.updated_at.clone();
    let base = HubItem {
        repo_path: repo_path.to_owned(),
        repo_name: repo_name.to_owned(),
        kind: WorkKind::Issue,
        number: issue.number,
        title: issue.title,
        body: issue.body,
        url: issue.url,
        labels: issue.labels,
        assignees: issue.assignees,
        author: issue.author,
        created_at: issue.created_at,
        updated_at: issue.updated_at,
        head_ref: None,
        head_oid: None,
        base_ref: None,
        is_draft: false,
        mergeable: None,
        review_decision: None,
        checks_state: None,
        checks: Vec::new(),
        additions: 0,
        deletions: 0,
        changed_files: 0,
        priority: Priority::P2,
        priority_score: 50,
        priority_reason: String::new(),
        recommended_lane: Lane::Middle,
        lane_reason: String::new(),
        memories: Vec::new(),
        affected_components: Vec::new(),
        revision: rev,
        memories_checked: false,
        ci_failure_excerpt: None,
        settled_checks: None,
        created_here: false,
        pipeline: None,
    };
    re_score_item(base, memories, components)
}

/// Evaluates an open GitHub Pull Request deterministically + with `hippius-mem` context.
pub(crate) fn evaluate_pr(
    repo_path: &str,
    repo_name: &str,
    pr: GhPr,
    memories: Vec<HubMemoryHit>,
    components: &[String],
) -> HubItem {
    let rev = format!("{}:{}", pr.updated_at, pr.head_oid);
    let head_oid = (!pr.head_oid.is_empty()).then_some(pr.head_oid);
    let checks_state = (!pr.checks_state.is_empty()).then_some(pr.checks_state);
    let settled_checks = SettledChecks::of(checks_state.as_deref(), head_oid.as_ref());
    let base = HubItem {
        repo_path: repo_path.to_owned(),
        repo_name: repo_name.to_owned(),
        kind: WorkKind::PullRequest,
        number: pr.number,
        title: pr.title,
        body: pr.body,
        url: pr.url,
        labels: pr.labels,
        assignees: pr.assignees,
        author: pr.author,
        created_at: pr.created_at,
        updated_at: pr.updated_at,
        head_ref: (!pr.head_ref.is_empty()).then_some(pr.head_ref),
        head_oid,
        base_ref: (!pr.base_ref.is_empty()).then_some(pr.base_ref),
        is_draft: pr.is_draft,
        mergeable: (!pr.mergeable.is_empty()).then_some(pr.mergeable),
        review_decision: (!pr.review_decision.is_empty()).then_some(pr.review_decision),
        checks_state,
        checks: pr.checks,
        additions: pr.additions,
        deletions: pr.deletions,
        changed_files: pr.changed_files,
        priority: Priority::P2,
        priority_score: 55,
        priority_reason: String::new(),
        recommended_lane: Lane::Middle,
        lane_reason: String::new(),
        memories: Vec::new(),
        affected_components: Vec::new(),
        revision: rev,
        memories_checked: false,
        ci_failure_excerpt: None,
        settled_checks,
        created_here: false,
        pipeline: None,
    };
    re_score_item(base, memories, components)
}

/// Gives each pull request of `items` whose checks have not settled since (running, or none)
/// what `prev` holds of how they last settled ([`HubItem::settled_checks`]).
fn carry_settled_checks(prev: &[HubItem], items: &mut [HubItem]) {
    for item in items
        .iter_mut()
        .filter(|item| item.kind == WorkKind::PullRequest && item.settled_checks.is_none())
    {
        item.settled_checks = prev
            .iter()
            .find(|old| old.kind == WorkKind::PullRequest && old.number == item.number)
            .and_then(|old| old.settled_checks.clone());
    }
}

/// Gives each item of `items` that kept its memories the memories `prev`, the items as they
/// are now, holds for it at the same revision, and scores it again with them. The sync copied
/// them from the items as they were when it began: a Re-evaluate that ended meanwhile
/// ([`Hub::evaluate_item`]) found memories newer than that copy. The score is worked out anew,
/// not copied: a pull request's revision is its update time and head, which a CI run that
/// ended or a base branch that moved leaves as it was, and its checks and mergeability count.
/// With team memory off the sync's items keep none, and take none.
fn carry_evaluations(prev: &[HubItem], items: &mut [HubItem]) {
    for item in items.iter_mut().filter(|item| item.memories_checked) {
        let Some(old) = prev.iter().find(|old| {
            old.kind == item.kind
                && old.number == item.number
                && old.revision == item.revision
                && old.memories_checked
        }) else {
            continue;
        };
        // The components the content names are the same at the same revision: the ones it
        // named before are the list to find them in.
        *item = re_score_item(item.clone(), old.memories.clone(), &old.affected_components);
    }
}

/// Gives each pull request of `items` without a CI failure excerpt the one `prev` holds for it
/// at the same head commit: a new push is a new CI run, so an older head's excerpt is dropped.
fn carry_ci_excerpts(prev: &[HubItem], items: &mut [HubItem]) {
    for item in items
        .iter_mut()
        .filter(|item| item.kind == WorkKind::PullRequest && item.ci_failure_excerpt.is_none())
    {
        item.ci_failure_excerpt = prev
            .iter()
            .find(|old| {
                old.kind == WorkKind::PullRequest
                    && old.number == item.number
                    && old.head_oid.is_some()
                    && old.head_oid == item.head_oid
            })
            .and_then(|old| old.ci_failure_excerpt.clone());
    }
}

/// Computes priority score (`0..=100`), tier (`P0..P3`), rationale, affected architecture map
/// components, and recommended execution lane (`Easy` / `Middle` / `Hard`).
fn re_score_item(mut item: HubItem, memories: Vec<HubMemoryHit>, components: &[String]) -> HubItem {
    let title_lower = item.title.to_ascii_lowercase();
    let haystack = format!(
        "{} {} {}",
        item.title,
        item.labels.join(" "),
        item.body.chars().take(1200).collect::<String>()
    )
    .to_ascii_lowercase();
    let labels_lower: Vec<String> = item.labels.iter().map(|l| l.to_ascii_lowercase()).collect();

    let mut score: i32 = match item.kind {
        WorkKind::PullRequest if !item.is_draft => 58,
        WorkKind::PullRequest => 42,
        WorkKind::Issue => 50,
    };
    let mut reasons: Vec<String> = Vec::new();
    score += score_severity_signals(&labels_lower, &haystack, &mut reasons);

    let arch_signal = has_architectural_signal(&labels_lower, &title_lower, &haystack);
    if arch_signal {
        score += 8;
        reasons.push("architectural/high-risk scope".to_owned());
    }

    if item.kind == WorkKind::PullRequest {
        score += score_pr_signals(&item, &mut reasons);
    }

    if has_any(&labels_lower, LOW_URGENCY_LABELS) && score < 70 {
        score -= 18;
        reasons.push("low-urgency docs/chore".to_owned());
    }

    if !memories.is_empty() {
        let boost = i32::try_from(memories.len().min(3)).unwrap_or(3) * 6;
        score += boost;
        reasons.push(format!(
            "matches {} team memor{}",
            memories.len(),
            if memories.len() == 1 { "y" } else { "ies" }
        ));
    }

    let affected_components: Vec<String> = components
        .iter()
        .filter(|comp| comp.len() >= 3 && contains_word(&haystack, &comp.to_ascii_lowercase()))
        .take(5)
        .cloned()
        .collect();
    if affected_components.len() >= 2 {
        score += 6;
        reasons.push(format!(
            "spans {} map components",
            affected_components.len()
        ));
    }

    let final_score = u8::try_from(score.clamp(5, 100)).unwrap_or(50);
    let priority = match final_score {
        82..=100 => Priority::P0,
        64..=81 => Priority::P1,
        42..=63 => Priority::P2,
        _ => Priority::P3,
    };

    let (recommended_lane, lane_reason) = recommend_lane(
        &item,
        priority,
        arch_signal,
        &memories,
        &affected_components,
        &title_lower,
        &labels_lower,
    );

    let priority_reason = if reasons.is_empty() {
        match item.kind {
            WorkKind::Issue => "Standard open issue".to_owned(),
            WorkKind::PullRequest => "Open pull request".to_owned(),
        }
    } else {
        reasons.join(" · ")
    };

    item.priority = priority;
    item.priority_score = final_score;
    item.priority_reason = priority_reason;
    item.recommended_lane = recommended_lane;
    item.lane_reason = lane_reason;
    item.memories = memories;
    item.affected_components = affected_components;
    item
}

const LOW_URGENCY_LABELS: &[&str] = &[
    "p3",
    "low",
    "docs",
    "documentation",
    "chore",
    "good first issue",
    "typo",
];

/// Returns true when `needle` appears in `haystack` bounded by non-alphanumeric characters,
/// preventing substring false positives such as `"race"` matching `"trace"` or `"auth"` matching
/// `"author"`. Both inputs must already be ASCII-lowercased.
fn contains_word(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let step = needle.chars().next().map_or(1, char::len_utf8);
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let pos = start + rel;
        let end = pos + needle.len();
        let left_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = pos + step;
    }
    false
}

/// Returns true when `prefix` appears in `haystack` starting at a word boundary (non-alphanumeric
/// character or start of string), allowing inflected suffixes such as `crashes`/`crashed`,
/// `panicked`, `deadlocks`, `regressions`, `migrations`, or `bugs`, while still blocking false
/// substring hits like `"debug"` matching `"bug"` or `"trace"` matching `"race"`.
fn contains_word_prefix(haystack: &str, prefix: &str) -> bool {
    if prefix.is_empty() || prefix.len() > haystack.len() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let step = prefix.chars().next().map_or(1, char::len_utf8);
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(prefix) {
        let pos = start + rel;
        let left_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
        if left_ok {
            return true;
        }
        start = pos + step;
    }
    false
}

fn has_any(labels_lower: &[String], needles: &[&str]) -> bool {
    labels_lower
        .iter()
        .any(|label| needles.iter().any(|needle| contains_word(label, needle)))
}

fn has_any_prefix(labels_lower: &[String], prefixes: &[&str]) -> bool {
    labels_lower.iter().any(|label| {
        prefixes
            .iter()
            .any(|prefix| contains_word_prefix(label, prefix))
    })
}

fn has_any_word(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| contains_word(text, needle))
}

fn has_any_word_prefix(text: &str, prefixes: &[&str]) -> bool {
    prefixes
        .iter()
        .any(|prefix| contains_word_prefix(text, prefix))
}

fn has_architectural_signal(labels_lower: &[String], title_lower: &str, haystack: &str) -> bool {
    has_any(
        labels_lower,
        &[
            "architecture",
            "security",
            "concurrency",
            "breaking",
            "rfc",
            "hard",
        ],
    ) || has_any_word_prefix(
        haystack,
        &[
            "architectur",
            "concurren",
            "deadlock",
            "race condition",
            "data race",
            "lock order",
            "encrypt",
            "distributed",
            "breaking change",
        ],
    ) || has_any_word_prefix(
        title_lower,
        &[
            "refactor",
            "migration",
            "protocol",
            "authenticat",
            "authoriz",
        ],
    ) || has_any_word(title_lower, &["auth"])
}

fn score_severity_signals(
    labels_lower: &[String],
    haystack: &str,
    reasons: &mut Vec<String>,
) -> i32 {
    if has_any(
        labels_lower,
        &["p0", "critical", "urgent", "security", "sev0", "sev1"],
    ) || has_any_word_prefix(
        haystack,
        &[
            "security",
            "vulnerabilit",
            "deadlock",
            "data loss",
            "crash",
            "panic",
        ],
    ) {
        reasons.push("critical/security or stability signal".to_owned());
        32
    } else if has_any(labels_lower, &["p1", "high", "blocker"])
        || has_any_prefix(labels_lower, &["bug", "regression"])
        || has_any_word_prefix(
            haystack,
            &[
                "regression",
                "race condition",
                "data race",
                "broken",
                "memory leak",
            ],
        )
    {
        reasons.push("high-priority bug or regression".to_owned());
        18
    } else {
        0
    }
}

fn score_pr_signals(item: &HubItem, reasons: &mut Vec<String>) -> i32 {
    let mut delta = 0;
    if item.checks_state.as_deref() == Some("failing") {
        delta += 12;
        reasons.push("CI failing".to_owned());
    }
    if item.mergeable.as_deref() == Some("CONFLICTING") {
        delta += 10;
        reasons.push("merge conflict".to_owned());
    }
    if item.review_decision.as_deref() == Some("CHANGES_REQUESTED") {
        delta += 10;
        reasons.push("changes requested".to_owned());
    } else if !item.is_draft && item.review_decision.as_deref() != Some("APPROVED") {
        delta += 6;
        reasons.push("ready for review".to_owned());
    }
    delta
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper split out of `re_score_item` to keep both functions concise"
)]
fn recommend_lane(
    item: &HubItem,
    priority: Priority,
    arch_signal: bool,
    memories: &[HubMemoryHit],
    affected_components: &[String],
    title_lower: &str,
    labels_lower: &[String],
) -> (Lane, String) {
    let churn = item.additions.saturating_add(item.deletions);
    let large_pr = item.kind == WorkKind::PullRequest && (churn > 400 || item.changed_files > 10);
    let multi_component = affected_components.len() >= 3;
    let hard_signal = large_pr
        || multi_component
        || (priority != Priority::P3 && (arch_signal || priority == Priority::P0));

    let easy_signal = !hard_signal
        && !matches!(priority, Priority::P0 | Priority::P1)
        && (has_any(
            labels_lower,
            &[
                "typo",
                "docs",
                "documentation",
                "trivial",
                "good first issue",
                "chore",
            ],
        ) || has_any_word(
            title_lower,
            &[
                "typo",
                "rename",
                "tooltip",
                "readme",
                "comment only",
                "wording",
            ],
        ) || (item.kind == WorkKind::PullRequest
            && churn > 0
            && churn <= 35
            && item.changed_files <= 2
            && memories.is_empty()));

    if hard_signal {
        let reason = if large_pr {
            format!(
                "Large PR (+{} -{} across {} files) — 2 Frontier audits + synthesis judge recommended",
                item.additions, item.deletions, item.changed_files
            )
        } else if multi_component {
            format!(
                "Spans {} architecture components — 2 Frontier models for planning & judging + dual review recommended",
                affected_components.len()
            )
        } else if priority == Priority::P0 && !arch_signal {
            "Critical (P0) issue — 2 Frontier models for planning & judging + dual review recommended"
                .to_owned()
        } else {
            "High-risk/architectural scope — 2 Frontier models for planning & judging + dual review recommended".to_owned()
        };
        (Lane::Hard, reason)
    } else if easy_signal {
        (
            Lane::Easy,
            "Small, low-risk change — single agent direct execution with no extra review needed"
                .to_owned(),
        )
    } else {
        (
            Lane::Middle,
            "Standard scope — main agent plus an independent peer review pass recommended"
                .to_owned(),
        )
    }
}

/// Attaches the active (or most recent finished) lane pipeline summary to each Hub item.
/// Uses live in-memory `open_pipelines` for `open_repo_root`, and reads persisted `pipelines.json`
/// summaries (skipping externalized `.diff` files) for any other monitored repositories.
#[cfg(test)]
pub(crate) fn attach_pipelines(
    items: &mut [HubItem],
    open_repo_root: Option<&str>,
    open_pipelines: &[PipelineRun],
) {
    let mut live_by_repo = HashMap::new();
    if let Some(root) = open_repo_root {
        live_by_repo.insert(canonical_or_raw(root), open_pipelines.to_vec());
    }
    attach_pipelines_with_repos(items, &live_by_repo, |path| {
        Repo::open(Path::new(path)).ok().map(Arc::new)
    });
}

/// As [`attach_pipelines`], resolving repository handles through `resolve_repo` and using live
/// in-memory pipelines for every repo present in `live_by_repo` (open repo + pooled background
/// runners) before falling back to persisted `pipelines.json` summaries.
pub(crate) fn attach_pipelines_with_repos(
    items: &mut [HubItem],
    live_by_repo: &HashMap<String, Vec<PipelineRun>>,
    resolve_repo: impl Fn(&str) -> Option<Arc<Repo>>,
) {
    let mut canonical_cache: HashMap<String, String> = HashMap::new();
    let mut repo_cache: HashMap<String, Option<Arc<Repo>>> = HashMap::new();
    let mut disk_cache: HashMap<String, Vec<PipelineRun>> = HashMap::new();
    let mut threads_cache: HashMap<String, HashMap<String, crate::thread::Thread>> = HashMap::new();
    for item in items.iter_mut() {
        let item_canonical = canonical_cache
            .entry(item.repo_path.clone())
            .or_insert_with(|| canonical_or_raw(&item.repo_path));
        let pipelines: &[PipelineRun] = if let Some(live) = live_by_repo.get(item_canonical) {
            live.as_slice()
        } else {
            let repo = repo_cache
                .entry(item_canonical.clone())
                .or_insert_with(|| resolve_repo(&item.repo_path));
            disk_cache
                .entry(item_canonical.clone())
                .or_insert_with(|| {
                    repo.as_deref().map_or_else(Vec::new, |r| {
                        pipeline::read_pipelines_summary(&r.postil_dir().join("pipelines.json"))
                    })
                })
                .as_slice()
        };
        if pipelines.is_empty() {
            item.pipeline = None;
            continue;
        }
        let threads = threads_cache
            .entry(item_canonical.clone())
            .or_insert_with(|| {
                let repo = repo_cache
                    .entry(item_canonical.clone())
                    .or_insert_with(|| resolve_repo(&item.repo_path));
                repo.as_deref()
                    .and_then(|r| crate::thread::all(r).ok())
                    .map_or_default(|list| list.into_iter().map(|t| (t.id.clone(), t)).collect())
            });
        item.pipeline = pick_pipeline_for_item(pipelines, threads, item.kind, item.number);
    }
}

fn pick_pipeline_for_item(
    pipelines: &[PipelineRun],
    threads: &HashMap<String, crate::thread::Thread>,
    kind: WorkKind,
    number: u64,
) -> Option<HubPipelineSummary> {
    let best = pipelines
        .iter()
        .filter(|p| p.kind == kind && p.number == number)
        .max_by(|a, b| {
            a.status
                .is_active()
                .cmp(&b.status.is_active())
                .then_with(|| a.created_at.cmp(&b.created_at))
                .then_with(|| a.id.cmp(&b.id))
        })?;
    let active_run_id = best
        .stages
        .get(best.current_stage)
        .and_then(|s| s.run_id.clone())
        .or_else(|| best.stages.iter().rev().find_map(|s| s.run_id.clone()))
        .or_else(|| Some(best.id.clone()));
    let thread = threads.get(&best.id);
    let pull_request = thread.and_then(|t| {
        t.pull_request.as_ref().map(|pr| HubPipelinePrSummary {
            url: pr.url.clone(),
            state: pr.state,
            is_draft: pr.is_draft,
        })
    });
    Some(HubPipelineSummary {
        id: best.id.clone(),
        lane: best.lane,
        status: best.status,
        current_stage: best.current_stage,
        stages: best
            .stages
            .iter()
            .map(|s| HubPipelineStageSummary {
                label: s.label.clone(),
                agent: s.agent.clone(),
                model: s.model.clone(),
                status: s.status,
                run_id: s.run_id.clone(),
            })
            .collect(),
        active_run_id,
        created_at: best.created_at,
        pull_request,
        pr_review_submitted: best.pr_review_submitted.is_some(),
        writable_pr: best.writable_pr,
        thread_state: thread.map(|t| t.state.clone()),
    })
}

fn canonical_or_raw(path: &str) -> String {
    std::fs::canonicalize(path)
        .ok()
        .and_then(|p| p.to_str().map(str::to_owned))
        .unwrap_or_else(|| path.to_owned())
}

fn repo_components(repo: &Repo) -> Vec<String> {
    analysis::node_labels(repo)
}

fn load_monitored(file: &Path) -> (Vec<MonitoredRepo>, bool) {
    match load_versioned::<HubFile>(file, HUB_VERSION) {
        Stored::Current(hub) => (hub.repos, false),
        Stored::Newer => (Vec::new(), true),
        Stored::Nothing => (Vec::new(), false),
    }
}

fn cache_path(repo: &Repo) -> PathBuf {
    repo.postil_dir().join("hub-cache.json")
}

fn load_repo_cache(repo: &Repo) -> Option<RepoCacheFile> {
    match load_versioned::<RepoCacheFile>(&cache_path(repo), CACHE_VERSION) {
        Stored::Current(mut cache) => {
            let components = repo_components(repo);
            cache.items = cache
                .items
                .into_iter()
                .map(|mut item| {
                    let memories = std::mem::take(&mut item.memories);
                    re_score_item(item, memories, &components)
                })
                .collect();
            Some(cache)
        }
        Stored::Newer | Stored::Nothing => None,
    }
}

/// Writes the repository's Hub cache, unless a newer Postil wrote it: that one's snapshot,
/// and the events its next sync would raise, are its own (as `hub.json`'s are).
fn save_repo_cache(repo: &Repo, synced_at: u64, items: &[HubItem], events_etag: Option<String>) {
    if crate::files::is_newer_version(&cache_path(repo), CACHE_VERSION) {
        return;
    }
    let file = RepoCacheFile {
        version: CACHE_VERSION,
        synced_at,
        items: items.to_vec(),
        events_etag,
    };
    drop(save_json_relaxed(&cache_path(repo), &file));
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn sample_issue(number: u64, title: &str, labels: &[&str]) -> GhIssue {
        GhIssue {
            number,
            title: title.to_owned(),
            body: String::new(),
            url: format!("https://github.com/org/repo/issues/{number}"),
            labels: labels.iter().map(|s| (*s).to_owned()).collect(),
            assignees: Vec::new(),
            author: "alice".to_owned(),
            created_at: "2026-11-28T10:00:00Z".to_owned(),
            updated_at: "2026-11-28T11:00:00Z".to_owned(),
        }
    }

    pub(super) fn test_manager() -> HubManager {
        let scanner = || crate::agents::Scanner::new(std::ffi::OsString::new);
        HubManager::new(
            None,
            scanner(),
            crate::memory::Memory::new(scanner()),
            Arc::new(|| {}),
        )
    }

    #[test]
    fn two_processes_changing_the_monitored_list_keep_each_other_s_changes() {
        let dir = crate::testing::TempDir::new("hub-two-writers");
        let file = dir.path().join("hub.json");
        let manager = || {
            let scanner = || crate::agents::Scanner::new(std::ffi::OsString::new);
            HubManager::new(
                Some(file.clone()),
                scanner(),
                crate::memory::Memory::new(scanner()),
                Arc::new(|| {}),
            )
        };
        let listed = |path: &str| MonitoredRepo {
            path: path.to_owned(),
            selected: true,
            added_at: 1,
        };
        save_json_relaxed(
            &file,
            &HubFile {
                version: HUB_VERSION,
                repos: vec![listed("/a"), listed("/b")],
            },
        )
        .unwrap();
        let (one, two) = (manager(), manager());
        let root = dir.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let added = Repo::init(&root)
            .unwrap()
            .root()
            .to_string_lossy()
            .into_owned();
        let paths = |hub: &HubManager| -> Vec<(String, bool)> {
            lock(&hub.inner)
                .repos
                .iter()
                .map(|r| (r.path.clone(), r.selected))
                .collect()
        };

        // A start goes on from the highest event id kept, so none repeats a stored one.
        let mut seq = 41;
        let mut store = EventStore::default();
        store.push_many(events::diff_items(
            &[],
            &[evaluate_issue(
                "/b",
                "o/b",
                sample_issue(1, "t", &[]),
                vec![],
                &[],
            )],
            1,
            &mut seq,
        ));
        store.save(&dir.path().join("hub-events.json"));
        assert_eq!(lock(&manager().inner).event_seq, 42);

        one.add_repo(&root, false).unwrap();
        lock(&one.inner)
            .by_path
            .insert("/a".to_owned(), RepoSyncState::default());
        // The second removes one: the first's addition stays.
        two.remove_repo("/a");
        assert_eq!(
            paths(&two),
            [("/b".to_owned(), true), (added.clone(), true)]
        );
        // The first changes them all: the second's removal stays.
        one.set_all_selected(false);
        let expected = [("/b".to_owned(), false), (added.clone(), false)];
        assert_eq!(paths(&one), expected);
        assert!(
            !lock(&one.inner).by_path.contains_key("/a"),
            "what was kept for the removed one goes with it"
        );
        assert_eq!(paths(&manager()), expected, "as saved");
        // One repository at a time too, and a file that is gone is no change.
        two.set_selected(&added, true);
        assert_eq!(paths(&manager())[1], (added.clone(), true));
        // A file that cannot be read is no change, as one gone is: nothing is dropped.
        std::fs::write(&file, "{ not json").unwrap();
        two.set_selected("/b", false);
        assert_eq!(paths(&two).len(), 2, "{:?}", paths(&two));
        std::fs::remove_file(&file).unwrap();
        one.set_selected("/b", true);
        assert_eq!(
            paths(&manager()),
            [("/b".to_owned(), true), (added, false)],
            "the first's list as it knew it, with its change"
        );
    }

    /// A window that changes nothing sees the other's changes to the list as it syncs or shows
    /// the Hub: one added shows with its cached items, and one removed goes with its events.
    #[test]
    fn a_window_follows_the_other_s_changes_to_the_list() {
        let dir = crate::testing::TempDir::new("hub-follow-file");
        let file = dir.path().join("hub.json");
        let told = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        // The second window's: the first's own syncs tell its page, not this one's.
        let manager = |told: Arc<std::sync::atomic::AtomicUsize>| {
            let scanner = || crate::agents::Scanner::new(std::ffi::OsString::new);
            HubManager::new(
                Some(file.clone()),
                scanner(),
                crate::memory::Memory::new(scanner()),
                Arc::new(move || {
                    told.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }),
            )
        };
        let told_count = || told.load(std::sync::atomic::Ordering::SeqCst);
        save_json_relaxed(
            &file,
            &HubFile {
                version: HUB_VERSION,
                repos: vec![MonitoredRepo {
                    path: "/b".to_owned(),
                    selected: true,
                    added_at: 1,
                }],
            },
        )
        .unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let repo = Repo::init(&root).unwrap();
        let added = repo.root().to_string_lossy().into_owned();
        let cached = evaluate_issue(&added, "o/r", sample_issue(5, "t", &[]), vec![], &[]);
        save_repo_cache(&repo, 7, std::slice::from_ref(&cached), None);
        let (one, two) = (manager(Arc::default()), manager(Arc::clone(&told)));
        let mut seq = 0;
        let from_b = events::diff_items(
            &[],
            &[evaluate_issue(
                "/b",
                "o/b",
                sample_issue(1, "t", &[]),
                vec![],
                &[],
            )],
            1,
            &mut seq,
        );
        {
            let mut inner = lock(&two.inner);
            inner.events.push_many(from_b);
            inner.events.save(&dir.path().join("hub-events.json"));
        }

        one.add_repo(&root, false).unwrap();
        let before = told_count();
        let view = two.view();
        assert_eq!(told_count(), before + 1, "the page is told of the change");
        two.view();
        assert_eq!(told_count(), before + 1, "and only of a change");
        assert_eq!(view.repos.len(), 2);
        assert_eq!(view.items.len(), 1, "its cached items show at once");
        let trusted = |hub: &HubManager| {
            let inner = lock(&hub.inner);
            let state = &inner.by_path[&added];
            (state.has_synced_once, state.last_synced, state.items.len())
        };
        // Its cache is from before it was added (an old one, of a repository added again):
        // shown, but its first sync here raises no events for all since.
        assert_eq!(trusted(&two), (false, Some(7), 1));

        one.remove_repo("/b");
        let view = two.view();
        assert_eq!(view.repos.len(), 1);
        assert!(view.events.is_empty(), "{:?}", view.events);
        assert!(
            EventStore::load(&dir.path().join("hub-events.json"))
                .all()
                .is_empty(),
            "nor saved back"
        );
    }

    /// A newer Postil's `hub.json` is neither read nor written, and the Hub says so; a save
    /// whose lock waited too long keeps no stamp, so the next change reads the file again.
    #[test]
    fn a_newer_postil_s_list_is_left_alone_and_an_unlocked_save_is_read_again() {
        let dir = crate::testing::TempDir::new("hub-newer-list");
        let file = dir.path().join("hub.json");
        let manager = || {
            let scanner = || crate::agents::Scanner::new(std::ffi::OsString::new);
            HubManager::new(
                Some(file.clone()),
                scanner(),
                crate::memory::Memory::new(scanner()),
                Arc::new(|| {}),
            )
        };
        save_json_relaxed(
            &file,
            &HubFile {
                version: HUB_VERSION,
                repos: vec![MonitoredRepo {
                    path: "/b".to_owned(),
                    selected: true,
                    added_at: 1,
                }],
            },
        )
        .unwrap();
        let two = manager();
        assert!(!two.view().list_not_saved);
        let added = "/b".to_owned();
        std::fs::write(
            &file,
            format!(r#"{{"version":{},"repos":[]}}"#, HUB_VERSION + 1),
        )
        .unwrap();
        let newer = std::fs::read(&file).unwrap();
        assert!(two.view().list_not_saved);
        two.set_selected(&added, false);
        assert_eq!(std::fs::read(&file).unwrap(), newer);

        // A save without the file's lock keeps no stamp, so the next change reads it again.
        let third = manager();
        let mut inner = lock(&third.inner);
        inner.newer_file = false;
        third.save_locked(&mut inner, None);
        assert_eq!(inner.seen, None);
    }

    /// A repository the other window added is shown with its cache; the cache is trusted (its
    /// first sync here raises the events since) only when taken since it was listed. A sync that
    /// started from nothing is given it; state a sync already set, any of it, is left alone.
    #[test]
    fn hydrate_trusts_only_a_cache_taken_since_the_repository_was_listed() {
        let dir = crate::testing::TempDir::new("hub-hydrate");
        let repo = Repo::init(dir.path()).unwrap();
        let path = repo.root().to_string_lossy().into_owned();
        let hub = test_manager();
        lock(&hub.inner).repos.push(MonitoredRepo {
            path: path.clone(),
            selected: true,
            added_at: 100,
        });
        let cached = evaluate_issue(&path, "o/r", sample_issue(5, "t", &[]), vec![], &[]);
        let state = |items: Vec<HubItem>, last_synced, has_synced_once| RepoSyncState {
            items,
            last_synced,
            has_synced_once,
            ..RepoSyncState::default()
        };
        let hydrated = |ts: u64, before: Option<RepoSyncState>| {
            save_repo_cache(&repo, ts, std::slice::from_ref(&cached), None);
            let mut inner = lock(&hub.inner);
            inner.by_path.remove(&path);
            if let Some(before) = before {
                inner.by_path.insert(path.clone(), before);
            }
            drop(inner);
            hub.hydrate(vec![path.clone(), "/not-listed".to_owned()]);
            let inner = lock(&hub.inner);
            assert!(!inner.repo_cache.contains_key("/not-listed"));
            let s = &inner.by_path[&path];
            (s.has_synced_once, s.last_synced, s.items.len())
        };
        assert_eq!(hydrated(50, None), (false, Some(50), 1), "from before");
        assert_eq!(hydrated(150, None), (true, Some(150), 1), "since");
        let started = Some(RepoSyncState::default());
        assert_eq!(
            hydrated(150, started),
            (true, Some(150), 1),
            "a sync under way"
        );
        let mut other = cached.clone();
        other.number = 6;
        for (before, after) in [
            (state(Vec::new(), None, true), (true, None, 0)),
            (state(Vec::new(), Some(1), false), (false, Some(1), 0)),
            (state(vec![other], None, false), (false, None, 1)),
        ] {
            assert_eq!(hydrated(150, Some(before)), after);
        }
    }

    #[test]
    fn the_view_counts_every_repository_s_items_and_lists_the_selected_ones() {
        let hub = test_manager();
        let issue = |path: &str, number: u64| {
            evaluate_issue(path, "o/r", sample_issue(number, "t", &[]), vec![], &[])
        };
        let mut pr = issue("/a", 2);
        pr.kind = WorkKind::PullRequest;
        let mut urgent = issue("/a", 1);
        urgent.priority_score = pr.priority_score.saturating_add(10);
        hub.seed_snapshot("/a", vec![pr, urgent]);
        hub.seed_snapshot("/b", vec![issue("/b", 3)]);
        hub.set_selected("/b", false);
        assert!(!hub.view().syncing);
        // A sync under way anywhere, an unselected repository's too, shows.
        lock(&hub.inner).by_path.get_mut("/b").unwrap().syncing = true;
        let view = hub.view();
        assert!(view.syncing);
        let counts: Vec<(&str, usize, usize, bool)> = view
            .repos
            .iter()
            .map(|r| (r.path.as_str(), r.open_issues, r.open_prs, r.selected))
            .collect();
        assert_eq!(counts, [("/a", 1, 1, true), ("/b", 1, 0, false)]);
        let shown: Vec<u64> = view.items.iter().map(|i| i.number).collect();
        assert_eq!(
            shown,
            [1, 2],
            "only the selected repository's, the highest priority first"
        );
    }

    fn synced_state(last_synced: u64) -> RepoSyncState {
        RepoSyncState {
            last_synced: Some(last_synced),
            has_synced_once: true,
            ..RepoSyncState::default()
        }
    }

    #[test]
    fn an_issue_created_here_stays_until_a_fetch_lists_it_or_its_grace_passes() {
        let item =
            |number| evaluate_issue("/r", "o/r", sample_issue(number, "t", &[]), vec![], &[]);
        let numbers = |items: &[HubItem]| items.iter().map(|i| i.number).collect::<Vec<_>>();
        let mut pending = vec![(item(7), 1_000), (item(8), 1_000), (item(9), 500)];
        // A fetch that lags behind: #7 and #8 are added and kept; #9 is past its grace. A
        // pull request numbered 7 is not the issue.
        let mut pull = item(7);
        pull.kind = WorkKind::PullRequest;
        let mut items = vec![item(1), pull];
        merge_created(&mut pending, &mut items, 1_000 + CREATED_GRACE_SECS - 1);
        assert_eq!(numbers(&items), [1, 7, 7, 8]);
        assert_eq!(
            numbers(&pending.iter().map(|(i, _)| i.clone()).collect::<Vec<_>>()),
            [7, 8]
        );
        // A fetch that lists #7 takes over from it; #8, past its grace now, is taken as gone.
        let mut fresh = item(7);
        fresh.title = "as fetched".to_owned();
        let mut items = vec![item(1), fresh];
        merge_created(&mut pending, &mut items, 1_000 + CREATED_GRACE_SECS);
        assert_eq!(numbers(&items), [1, 7]);
        assert_eq!(items[1].title, "as fetched");
        assert_eq!(pending, []);
        // Created at a time ahead of now: the clock was set back, and the grace is over.
        let mut pending = vec![(item(10), 2_000), (item(11), 1_000)];
        let mut items = vec![item(1)];
        merge_created(&mut pending, &mut items, 1_000);
        assert_eq!(numbers(&items), [1, 11]);
        assert_eq!(pending.len(), 1);
    }

    #[test]
    fn a_repo_is_due_after_the_interval_and_never_while_in_flight() {
        let state = synced_state(1_000);
        assert!(!state.is_due(1_059, 60));
        assert!(state.is_due(1_060, 60));
        assert!(RepoSyncState::default().is_due(5, 60), "never synced");
        let syncing = RepoSyncState {
            syncing: true,
            ..RepoSyncState::default()
        };
        assert!(!syncing.is_due(10_000, 60));
    }

    #[test]
    fn a_repo_synced_this_second_is_not_due_and_a_retry_due_now_holds_no_more() {
        assert!(!synced_state(1_000).is_due(1_000, 60));
        let retry_now = RepoSyncState {
            next_retry_at: 1_000,
            ..synced_state(0)
        };
        assert!(!retry_now.in_backoff(1_000));
        assert!(retry_now.is_due(1_000, 60));
        let retry_soon = RepoSyncState {
            next_retry_at: 1_001,
            ..synced_state(0)
        };
        assert!(retry_soon.in_backoff(1_000));
        assert!(!retry_soon.is_due(1_000, 60));
    }

    #[test]
    fn the_scheduler_sleeps_until_the_soonest_repository_is_due() {
        let dir = crate::testing::TempDir::new("hub-next-due");
        let manager = test_manager();
        let now = now_secs();
        let mut paths = Vec::new();
        for name in ["syncing", "backoff", "due", "fresh"] {
            let path = dir.path().join(name);
            std::fs::create_dir(&path).unwrap();
            paths.push(path.to_string_lossy().into_owned());
        }
        let wait = |states: Vec<(usize, RepoSyncState)>| {
            {
                let mut inner = lock(&manager.inner);
                inner.repos = states
                    .iter()
                    .map(|(index, _)| MonitoredRepo {
                        path: paths[*index].clone(),
                        selected: true,
                        added_at: 0,
                    })
                    .collect();
                inner.by_path = states
                    .into_iter()
                    .map(|(index, state)| (paths[index].clone(), state))
                    .collect();
            }
            manager.next_due_wait(600).as_secs()
        };

        assert_eq!(wait(Vec::new()), 600, "nothing selected: one interval");
        // Synced 100 s ago: due in 500 s, or 499 should a second have passed since `now`.
        let fresh = wait(vec![(3, synced_state(now - 100))]);
        assert!((499..=500).contains(&fresh), "{fresh}");
        // Backing off for 120 s more: woken then, not after the interval.
        let backoff = || RepoSyncState {
            next_retry_at: now + 120,
            ..synced_state(now - 10)
        };
        let backing_off = wait(vec![(1, backoff()), (3, synced_state(now - 100))]);
        assert!((119..=120).contains(&backing_off), "{backing_off}");
        // One already due: at once, which is one second.
        assert_eq!(wait(vec![(2, synced_state(now - 900)), (1, backoff())]), 1);
        // One syncing: looked at again within 5 s.
        let syncing = RepoSyncState {
            syncing: true,
            ..synced_state(now - 10)
        };
        assert_eq!(wait(vec![(0, syncing), (3, synced_state(now - 100))]), 5);
    }

    #[test]
    fn a_clock_that_went_back_makes_a_repo_due_rather_than_stalling_it() {
        // Synced "in the future": the wall clock moved back an hour since.
        assert!(synced_state(10_000).is_due(6_400, 60));
        // A backoff further ahead than the longest one is over, for the same reason.
        let backed_off = RepoSyncState {
            next_retry_at: 6_400 + MAX_BACKOFF_SECS + 1,
            ..synced_state(0)
        };
        assert!(!backed_off.in_backoff(6_400));
        assert!(backed_off.is_due(6_400, 60));
        let in_backoff = RepoSyncState {
            next_retry_at: 6_500,
            ..synced_state(0)
        };
        assert!(in_backoff.in_backoff(6_400));
        assert!(!in_backoff.is_due(6_400, 60));
    }

    #[test]
    fn next_due_wait_treats_a_future_sync_time_as_due() {
        let repo = crate::testing::TempDir::new("hub-next-due-skew");
        let manager = test_manager();
        let path = repo.path().to_string_lossy().into_owned();
        {
            let mut inner = lock(&manager.inner);
            inner.repos.push(MonitoredRepo {
                path: path.clone(),
                selected: true,
                added_at: 0,
            });
            inner.by_path.insert(path, synced_state(now_secs() + 3_600));
        }
        assert_eq!(manager.next_due_wait(600), Duration::from_secs(1));
    }

    #[test]
    fn the_etag_shortcut_needs_a_recent_full_fetch_and_no_pull_request_waiting_on_github() {
        let now = 100_000;
        let mut state = synced_state(now);
        assert!(
            !state.etag_shortcut_allowed(now),
            "no full fetch in this process"
        );
        state.last_full_fetch = Some(now - FULL_REFRESH_SECS);
        assert!(
            !state.etag_shortcut_allowed(now),
            "the full fetch is too old"
        );
        state.last_full_fetch = Some(now - 10);
        assert!(state.etag_shortcut_allowed(now));

        let pr = |checks: &str, mergeable: &str| {
            let mut item = evaluate_pr(
                "/tmp/r",
                "postil",
                GhPr {
                    number: 1,
                    title: "t".to_owned(),
                    body: String::new(),
                    url: "https://github.com/org/repo/pull/1".to_owned(),
                    labels: Vec::new(),
                    assignees: Vec::new(),
                    author: String::new(),
                    head_ref: String::new(),
                    head_oid: String::new(),
                    base_ref: String::new(),
                    is_draft: false,
                    mergeable: mergeable.to_owned(),
                    review_decision: String::new(),
                    checks_state: checks.to_owned(),
                    checks: Vec::new(),
                    additions: 0,
                    deletions: 0,
                    changed_files: 0,
                    created_at: String::new(),
                    updated_at: String::new(),
                },
                Vec::new(),
                &[],
            );
            item.kind = WorkKind::PullRequest;
            item
        };
        state.items = vec![pr("passing", "MERGEABLE")];
        assert!(state.etag_shortcut_allowed(now));
        // A CI result or a computed mergeability never shows in the events feed.
        state.items = vec![pr("pending", "MERGEABLE")];
        assert!(!state.etag_shortcut_allowed(now));
        state.items = vec![pr("passing", "UNKNOWN")];
        assert!(!state.etag_shortcut_allowed(now));
        // Pending on a pull request untouched for an hour: a run stuck in a queue, left to the
        // next full fetch. Touched within it, or at a time ahead of now, it still holds it off.
        let mut stuck = pr("pending", "MERGEABLE");
        for (updated, allowed) in [
            ("1970-01-02T02:46:40Z", true),
            ("1970-01-02T02:46:41Z", false),
            ("1970-01-02T04:00:00Z", false),
        ] {
            stuck.updated_at = updated.to_owned();
            state.items = vec![stuck.clone()];
            assert_eq!(state.etag_shortcut_allowed(now), allowed, "{updated}");
        }
        // Checks that wait only on a deployment's approval may wait for days: left to the next
        // full fetch, as a draft is. One still running beside them is not.
        let check = |status: &str| github::GhCheck {
            name: status.to_owned(),
            status: status.to_owned(),
            conclusion: String::new(),
            details_url: String::new(),
            workflow_name: String::new(),
        };
        let mut waiting = pr("pending", "MERGEABLE");
        waiting.checks = vec![check("COMPLETED"), check("SUCCESS"), check("WAITING")];
        state.items = vec![waiting.clone()];
        assert!(state.etag_shortcut_allowed(now));
        for running in ["IN_PROGRESS", "PENDING", "QUEUED"] {
            waiting.checks.push(check(running));
            state.items = vec![waiting.clone()];
            assert!(!state.etag_shortcut_allowed(now), "{running}");
            waiting.checks.pop();
        }
        waiting.checks = vec![check("COMPLETED")];
        state.items = vec![waiting];
        assert!(
            !state.etag_shortcut_allowed(now),
            "pending, with nothing waiting"
        );
    }

    #[test]
    fn a_wake_asked_for_while_the_scheduler_is_busy_is_kept() {
        let manager = test_manager();
        assert!(!*lock(&manager.scheduler.wake_lock));
        manager.wake_scheduler();
        assert!(
            *lock(&manager.scheduler.wake_lock),
            "the scheduler sees the wake on its next wait"
        );
    }

    #[test]
    fn critical_concurrency_issue_with_memories_ranks_p0_and_hard_lane() {
        let issue = sample_issue(
            84,
            "Race condition in worktree eviction lock order",
            &["bug", "critical"],
        );
        let memories = vec![
            HubMemoryHit {
                id: "mem_01K9".to_owned(),
                summary: "Slots lock order invariant".to_owned(),
                kind: Some("decision".to_owned()),
            },
            HubMemoryHit {
                id: "mem_01J4".to_owned(),
                summary: "Eviction thread lock gotcha".to_owned(),
                kind: Some("gotcha".to_owned()),
            },
        ];
        let item = evaluate_issue("/tmp/r", "postil", issue, memories, &[]);
        assert_eq!(item.priority, Priority::P0);
        assert!(item.priority_score >= 82);
        assert_eq!(item.recommended_lane, Lane::Hard);
    }

    #[test]
    fn typo_issue_ranks_low_and_recommends_easy_lane() {
        let issue = sample_issue(86, "Fix typo in Settings tooltip", &["docs", "typo"]);
        let item = evaluate_issue("/tmp/r", "postil", issue, Vec::new(), &[]);
        assert_eq!(item.priority, Priority::P3);
        assert_eq!(item.recommended_lane, Lane::Easy);
    }

    #[test]
    fn a_pull_request_s_settled_checks_are_kept_while_they_run_again() {
        let pr = |number, head: &str, checks: &str| {
            let pr = GhPr {
                number,
                title: "Fix".to_owned(),
                body: String::new(),
                url: String::new(),
                labels: Vec::new(),
                assignees: Vec::new(),
                author: "bob".to_owned(),
                head_ref: "fix".to_owned(),
                head_oid: head.to_owned(),
                base_ref: "main".to_owned(),
                is_draft: false,
                mergeable: String::new(),
                review_decision: String::new(),
                checks_state: checks.to_owned(),
                checks: Vec::new(),
                additions: 1,
                deletions: 1,
                changed_files: 1,
                created_at: String::new(),
                updated_at: String::new(),
            };
            evaluate_pr("/r", "o/r", pr, Vec::new(), &[])
        };
        let failed = pr(1, "a", "failing");
        let settled = SettledChecks {
            state: "failing".to_owned(),
            head_oid: Some("a".to_owned()),
        };
        assert_eq!(failed.settled_checks.as_ref(), Some(&settled));
        // What `gh` leaves empty is none; what it names is kept.
        assert_eq!(
            (failed.head_ref.as_deref(), failed.base_ref.as_deref()),
            (Some("fix"), Some("main"))
        );
        assert_eq!((&failed.mergeable, &failed.review_decision), (&None, &None));
        let issue = evaluate_issue("/r", "o/r", sample_issue(1, "t", &[]), vec![], &[]);
        // Running again at a new head: kept. Passing: its own. Another number's: not given.
        let mut items = vec![pr(1, "b", "pending"), pr(2, "c", "passing"), pr(3, "d", "")];
        carry_settled_checks(&[failed, issue], &mut items);
        assert_eq!(items[0].settled_checks.as_ref(), Some(&settled));
        assert_eq!(items[1].settled_checks.as_ref().unwrap().state, "passing");
        assert_eq!(items[2].settled_checks, None);
    }

    #[test]
    fn large_pr_recommends_hard_lane_and_small_pr_recommends_easy_lane() {
        let big = GhPr {
            number: 12,
            title: "Rewrite scheduler".to_owned(),
            body: String::new(),
            url: "https://github.com/org/repo/pull/12".to_owned(),
            labels: Vec::new(),
            assignees: Vec::new(),
            author: "bob".to_owned(),
            head_ref: "feat/sched".to_owned(),
            head_oid: "abc".to_owned(),
            base_ref: "main".to_owned(),
            is_draft: false,
            mergeable: "MERGEABLE".to_owned(),
            review_decision: String::new(),
            checks_state: "failing".to_owned(),
            checks: Vec::new(),
            additions: 450,
            deletions: 120,
            changed_files: 14,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let evaluated_big = evaluate_pr("/tmp/r", "postil", big, Vec::new(), &[]);
        assert_eq!(evaluated_big.recommended_lane, Lane::Hard);
        assert_eq!(evaluated_big.priority, Priority::P1);

        let small = GhPr {
            number: 13,
            title: "Update README badge".to_owned(),
            body: String::new(),
            url: "https://github.com/org/repo/pull/13".to_owned(),
            labels: vec!["docs".to_owned()],
            assignees: Vec::new(),
            author: "bob".to_owned(),
            head_ref: "docs/badge".to_owned(),
            head_oid: "def".to_owned(),
            base_ref: "main".to_owned(),
            is_draft: false,
            mergeable: "MERGEABLE".to_owned(),
            review_decision: String::new(),
            checks_state: "passing".to_owned(),
            checks: Vec::new(),
            additions: 4,
            deletions: 2,
            changed_files: 1,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let evaluated_small = evaluate_pr("/tmp/r", "postil", small, Vec::new(), &[]);
        assert_eq!(evaluated_small.recommended_lane, Lane::Easy);
    }

    #[test]
    fn substring_words_do_not_falsely_trigger_hard_lane_or_components() {
        let mut issue = sample_issue(82, "Page e2e tests fail intermittently on CI", &[]);
        issue.body = "Stack trace from the test runner authored by CI. \
                      The dialog bitmap timed out before graceful shutdown."
            .to_owned();
        let components = vec!["run".to_owned(), "log".to_owned(), "map".to_owned()];
        let item = evaluate_issue("/tmp/r", "postil", issue, Vec::new(), &components);
        assert_eq!(item.priority, Priority::P2);
        assert_eq!(item.recommended_lane, Lane::Middle);
        assert_eq!(item.affected_components, Vec::<String>::new());
    }

    #[test]
    fn p0_crash_recommends_hard_lane_and_p1_bug_is_not_downgraded_to_easy() {
        let mut crash = sample_issue(90, "App crash on empty workspace", &["bug"]);
        crash.body = "Crashes immediately on startup.".to_owned();
        let evaluated_crash = evaluate_issue("/tmp/r", "postil", crash, Vec::new(), &[]);
        assert_eq!(evaluated_crash.priority, Priority::P0);
        assert_eq!(evaluated_crash.recommended_lane, Lane::Hard);

        let mut bug = sample_issue(
            80,
            "kill_group(0) kills Postil's own process group",
            &["bug"],
        );
        bug.body = "Note in README: do not rename this helper; assert leader != 0.".to_owned();
        let evaluated_bug = evaluate_issue("/tmp/r", "postil", bug, Vec::new(), &[]);
        assert_eq!(evaluated_bug.priority, Priority::P1);
        assert_eq!(evaluated_bug.recommended_lane, Lane::Middle);
    }

    #[test]
    fn architectural_title_aligns_priority_reason_with_hard_lane() {
        let issue = sample_issue(91, "Refactor auth protocol handshake", &[]);
        let item = evaluate_issue("/tmp/r", "postil", issue, Vec::new(), &[]);
        assert_eq!(item.recommended_lane, Lane::Hard);
        assert!(item.priority_reason.contains("architectural/high-risk"));
        assert!(item.priority_score > 50);
    }

    #[test]
    fn attach_pipelines_prefers_active_pipeline_and_resolves_current_stage_run_id() {
        use crate::lane::StageKind;
        use crate::run::pipeline::PipelineStageRecord;
        use crate::settings::CapabilityTier;

        let make_pipe =
            |id: &str, status: PipelineStatus, created_at: u64, run_id: &str| PipelineRun {
                id: id.to_owned(),
                lane: Lane::Custom,
                kind: WorkKind::Issue,
                number: 80,
                title: "kill_group(0)".to_owned(),
                body: String::new(),
                url: String::new(),
                labels: Vec::new(),
                base_branch: None,
                head_branch: None,
                head_oid: None,
                pr_diff: None,
                human_gate: false,
                use_memory: false,
                status,
                current_stage: 0,
                stages: vec![PipelineStageRecord {
                    index: 0,
                    kind: StageKind::Implement,
                    label: "Implementer".to_owned(),
                    tier: CapabilityTier::Standard,
                    agent: "Antigravity".to_owned(),
                    model: Some("Gemini 4 Neon".to_owned()),
                    command: String::new(),
                    read_only: false,
                    diverse: false,
                    run_id: Some(run_id.to_owned()),
                    status: StageStatus::Running,
                    error: None,
                }],
                plan: None,
                plan_reply: None,
                plan_judge: None,
                accepted_proposals: Vec::new(),
                extra_instructions: None,
                ci_context: None,
                revision_feedback: None,
                findings: Vec::new(),
                memories: Vec::new(),
                implement_run_id: None,
                history_run_ids: Vec::new(),
                pr_review_submitted: None,
                writable_pr: false,
                owner_pid: Some(std::process::id()),
                created_at,
                seen: None,
            };

        let mut items = vec![evaluate_issue(
            "/tmp/r",
            "postil",
            sample_issue(80, "kill_group(0)", &["bug"]),
            Vec::new(),
            &[],
        )];
        let pipelines = vec![
            make_pipe("R5", PipelineStatus::Completed, 200, "R5"),
            make_pipe("R6", PipelineStatus::Running, 100, "R6"),
        ];
        attach_pipelines(&mut items, Some("/tmp/r"), &pipelines);
        let attached = items[0]
            .pipeline
            .as_ref()
            .expect("active pipeline attached");
        assert_eq!(attached.id, "R6");
        assert_eq!(attached.status, PipelineStatus::Running);
        assert_eq!(attached.active_run_id.as_deref(), Some("R6"));
    }

    #[test]
    fn contains_word_handles_multibyte_utf8_without_panicking() {
        assert!(!contains_word("aλb", "λ"));
        assert!(contains_word("aλb λ", "λ"));
        assert!(contains_word("café-bar", "café"));
    }

    #[test]
    fn inflected_severity_and_large_docs_pr_score_accurately() {
        let crashes = sample_issue(92, "App crashes when the workspace is empty", &[]);
        let eval_crashes = evaluate_issue("/tmp/r", "postil", crashes, Vec::new(), &[]);
        assert_eq!(eval_crashes.priority, Priority::P0);
        assert_eq!(eval_crashes.recommended_lane, Lane::Hard);

        let migrations = sample_issue(93, "Database migrations overhaul", &[]);
        let eval_migrations = evaluate_issue("/tmp/r", "postil", migrations, Vec::new(), &[]);
        assert_eq!(eval_migrations.recommended_lane, Lane::Hard);

        let large_docs_pr = GhPr {
            number: 94,
            title: "Massive docs reorganization".to_owned(),
            body: String::new(),
            url: "https://github.com/org/repo/pull/94".to_owned(),
            labels: vec!["docs".to_owned()],
            assignees: Vec::new(),
            author: "alice".to_owned(),
            head_ref: "docs/reorg".to_owned(),
            head_oid: "abc".to_owned(),
            base_ref: "main".to_owned(),
            is_draft: true,
            mergeable: "MERGEABLE".to_owned(),
            review_decision: String::new(),
            checks_state: "passing".to_owned(),
            checks: Vec::new(),
            additions: 1500,
            deletions: 800,
            changed_files: 40,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let eval_pr = evaluate_pr("/tmp/r", "postil", large_docs_pr, Vec::new(), &[]);
        assert_eq!(eval_pr.recommended_lane, Lane::Hard);
    }

    #[test]
    fn collect_recall_jobs_caps_cold_sync_to_highest_priority_items() {
        let mut items: Vec<HubItem> = (1..=20)
            .map(|n| {
                let mut item = evaluate_issue(
                    "/tmp/r",
                    "postil",
                    sample_issue(n, &format!("Issue {n}"), &[]),
                    Vec::new(),
                    &[],
                );
                item.priority_score = u8::try_from(n * 4).unwrap();
                item
            })
            .collect();
        // Give item #1 the highest score to verify sorting by priority_score, not number.
        items[0].priority_score = 99;
        let jobs = collect_recall_jobs(&items, &HashMap::new(), true, Some(5));
        assert_eq!(jobs.len(), 5);
        let nums: Vec<u64> = jobs.iter().map(|((_, n), _)| *n).collect();
        assert_eq!(nums, vec![1, 20, 19, 18, 17]);
    }
}

#[cfg(test)]
mod sync_tests {
    //! A sync against a fake `gh`: a shell script first on the search path, which answers
    //! `gh api` (the events check) and the issue and pull request lists from files beside it
    //! and logs every call. While `<key>.hold` is there, it says it started (`<key>.started`)
    //! and waits before it answers.
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::mpsc;

    use super::*;
    use crate::testing::TempDir;

    const FAKE_GH: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$*" >> "$dir/calls"
case "$1 $2" in
"api -i") key=api ;;
"issue list") key=issues ;;
"pr list") key=prs ;;
"issue create") key=create; cat > "$dir/create.body" ;;
"issue view") key=view ;;
"run view") key=runlog ;;
*) exit 0 ;;
esac
if [ -f "$dir/$key.hold" ]; then
  : > "$dir/$key.started"
  while [ -f "$dir/$key.hold" ]; do sleep 0.01; done
fi
cat "$dir/$key.out" 2>/dev/null
cat "$dir/$key.err" >&2 2>/dev/null
exit "$(cat "$dir/$key.code" 2>/dev/null || echo 0)"
"#;

    struct Fake {
        dir: TempDir,
        repo: String,
        hub: HubManager,
        events: mpsc::Receiver<Vec<HubEvent>>,
        /// The search path `gh` is found on, the fake's directory first.
        path: std::ffi::OsString,
    }

    impl Fake {
        fn new(name: &str) -> Self {
            Self::with_memory(name, None)
        }

        /// A fake whose search path also holds a `hippius-mem` running `memory`, a shell
        /// script's body, when one is given.
        fn with_memory(name: &str, memory: Option<&str>) -> Self {
            let dir = TempDir::new(name);
            let bin = dir.path().join("bin");
            fs::create_dir(&bin).unwrap();
            fs::write(bin.join("gh"), FAKE_GH).unwrap();
            fs::set_permissions(bin.join("gh"), fs::Permissions::from_mode(0o755)).unwrap();
            if let Some(body) = memory {
                let program = bin.join(crate::memory::PROGRAM);
                fs::write(&program, format!("#!/bin/sh\n{body}\n")).unwrap();
                fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
            }
            let home = dir.path().join("home");
            fs::create_dir(&home).unwrap();
            let root = dir.path().join("repo");
            fs::create_dir(&root).unwrap();
            let repo = Repo::init(&root).unwrap();
            // `gh` runs with this search path alone: the system's follows, for `cat`.
            let mut dirs = vec![bin];
            dirs.extend(std::env::split_paths(
                &std::env::var_os("PATH").expect("PATH is set"),
            ));
            let path = std::env::join_paths(dirs).unwrap();
            let scanner = || {
                crate::agents::Scanner::new({
                    let path = path.clone();
                    move || path.clone()
                })
            };
            let hub = HubManager::new(
                None,
                scanner(),
                crate::memory::Memory::new(scanner()).with_home(&home, None),
                Arc::new(|| {}),
            );
            let (sender, events) = mpsc::channel();
            hub.set_event_listener(Arc::new(move |events: &[HubEvent], _: &[HubItem]| {
                drop(sender.send(events.to_vec()));
            }));
            let repo = repo.root().to_string_lossy().into_owned();
            Self {
                dir,
                repo,
                hub,
                events,
                path,
            }
        }

        fn answer(&self, key: &str, out: &str, err: &str, code: i32) {
            let bin = self.dir.path().join("bin");
            fs::write(bin.join(format!("{key}.out")), out).unwrap();
            fs::write(bin.join(format!("{key}.err")), err).unwrap();
            fs::write(bin.join(format!("{key}.code")), code.to_string()).unwrap();
        }

        fn calls(&self) -> Vec<String> {
            fs::read_to_string(self.dir.path().join("bin/calls"))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }

        /// Runs one sync as the scheduler would, and returns the repository's state after it.
        fn sync(&self, force: bool) -> RepoSyncState {
            self.sync_using(force, false)
        }

        /// [`Fake::sync`], with team memory asked for when `use_memory`.
        fn sync_using(&self, force: bool, use_memory: bool) -> RepoSyncState {
            let generation = {
                let mut inner = lock(&self.hub.inner);
                let state = inner.by_path.entry(self.repo.clone()).or_default();
                state.syncing = true;
                state.generation += 1;
                state.generation
            };
            self.hub.run_sync(&self.repo, generation, use_memory, force);
            let inner = lock(&self.hub.inner);
            let state = &inner.by_path[&self.repo];
            RepoSyncState {
                items: state.items.clone(),
                last_synced: state.last_synced,
                error: state.error.clone(),
                has_synced_once: state.has_synced_once,
                consecutive_errors: state.consecutive_errors,
                next_retry_at: state.next_retry_at,
                events_etag: state.events_etag.clone(),
                last_full_fetch: state.last_full_fetch,
                ..RepoSyncState::default()
            }
        }
    }

    fn issues(numbers: &[u64]) -> String {
        let entries: Vec<String> = numbers
            .iter()
            .map(|n| {
                format!(
                    r#"{{"number":{n},"title":"Issue {n}","url":"https://github.com/o/r/issues/{n}","updatedAt":"2026-12-01T00:00:0{n}Z"}}"#
                )
            })
            .collect();
        format!("[{}]", entries.join(","))
    }

    #[test]
    fn a_sync_fetches_diffs_into_events_and_skips_the_lists_on_a_304() {
        let fake = Fake::new("hub-sync");
        fake.answer("api", "HTTP/2.0 200 OK\nEtag: W/\"1\"\n\n[]", "", 0);
        fake.answer("issues", &issues(&[1]), "", 0);
        fake.answer("prs", "[]", "", 0);

        let first = fake.sync(false);
        assert_eq!(first.error, None);
        assert_eq!(first.items.len(), 1);
        assert!(first.has_synced_once && first.last_full_fetch.is_some());
        // No item yet tells the repository's host, which `gh api` needs: no check, no etag.
        assert_eq!(first.events_etag, None);
        assert!(
            !fake.calls().iter().any(|call| call.starts_with("api")),
            "{:?}",
            fake.calls()
        );
        assert!(
            fake.events.try_recv().is_err(),
            "a first sync reports no events"
        );
        let cached = load_repo_cache(&Repo::open(Path::new(&fake.repo)).unwrap()).unwrap();
        assert_eq!(cached.items.len(), 1, "the snapshot is cached on disk");

        // A new issue: the check asks the items' host, and the diff becomes an event.
        fake.answer("issues", &issues(&[1, 2]), "", 0);
        let second = fake.sync(false);
        assert_eq!(second.items.len(), 2);
        assert_eq!(second.events_etag.as_deref(), Some("W/\"1\""));
        // A sync is shown done before its events reach the listener.
        let events = fake
            .events
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(
            (events[0].number, events[0].event_kind),
            (2, HubEventKind::IssueOpened)
        );
        assert_eq!(
            fake.calls()
                .iter()
                .filter(|call| call.starts_with("api"))
                .collect::<Vec<_>>(),
            ["api -i repos/{owner}/{repo}/events?per_page=1 --hostname github.com"]
        );

        // The next check sends the etag it has.
        fake.answer("api", "HTTP/2.0 200 OK\nEtag: W/\"2\"\n\n[]", "", 0);
        let changed = fake.sync(false);
        assert_eq!(changed.events_etag.as_deref(), Some("W/\"2\""));
        assert!(
            fake.calls()
                .iter()
                .any(|call| call.contains("If-None-Match: W/\"1\"")),
            "{:?}",
            fake.calls()
        );

        // Nothing changed on GitHub: no list is fetched.
        fake.answer("api", "HTTP/2.0 304 Not Modified\n\n", "gh: HTTP 304\n", 1);
        let lists = || {
            fake.calls()
                .iter()
                .filter(|call| call.starts_with("issue list"))
                .count()
        };
        let before = lists();
        let third = fake.sync(false);
        assert_eq!(lists(), before, "a 304 skips the lists");
        assert_eq!(third.items.len(), 2);

        // Forced, the lists are fetched whatever the events say; the check still sends its
        // etag, so an unchanged feed costs no rate limit.
        fake.sync(true);
        assert_eq!(lists(), before + 1);
        let last_check = fake
            .calls()
            .into_iter()
            .rfind(|call| call.starts_with("api"))
            .unwrap();
        assert!(
            last_check.contains("If-None-Match: W/\"2\""),
            "{last_check}"
        );

        // Marked ready here, which the events feed does not list: the next sync reads GitHub
        // again, though the feed is unchanged.
        fake.hub.mark_ready(&fake.repo, "7");
        let marked = fake.sync(false);
        assert_eq!(lists(), before + 2, "a full fetch after Mark ready");
        assert_eq!(marked.items.len(), 2);
        fake.sync(false);
        assert_eq!(lists(), before + 2, "and only once");

        // A full fetch longer ago than `FULL_REFRESH_SECS`: the lists are read again, though
        // the feed is unchanged, so what it never lists (checks ending) is seen.
        lock(&fake.hub.inner)
            .by_path
            .get_mut(&fake.repo)
            .unwrap()
            .last_full_fetch = Some(now_secs() - FULL_REFRESH_SECS);
        fake.sync(false);
        assert_eq!(lists(), before + 3, "a full fetch once the last is old");
    }

    #[test]
    fn a_failed_sync_keeps_the_items_and_backs_off_longer_each_time() {
        let fake = Fake::new("hub-sync-fail");
        fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
        fake.answer("issues", &issues(&[1]), "", 0);
        fake.answer("prs", "[]", "", 0);
        fake.sync(false);

        fake.answer("issues", "", "gh: HTTP 502\n", 1);
        let failed = fake.sync(true);
        assert_eq!(failed.items.len(), 1, "the last snapshot stays");
        assert!(
            failed.error.as_deref().is_some_and(|e| e.contains("502")),
            "{failed:?}"
        );
        assert_eq!(failed.consecutive_errors, 1);
        let first_wait = failed.next_retry_at.saturating_sub(now_secs());
        let again = fake.sync(true);
        assert_eq!(again.consecutive_errors, 2);
        assert!(again.next_retry_at.saturating_sub(now_secs()) > first_wait);

        fake.answer("issues", &issues(&[1]), "", 0);
        let recovered = fake.sync(true);
        assert_eq!((recovered.error, recovered.consecutive_errors), (None, 0));

        // A sync whose generation moved on (the repository was removed meanwhile) changes
        // nothing.
        lock(&fake.hub.inner)
            .by_path
            .get_mut(&fake.repo)
            .unwrap()
            .generation = 99;
        fake.answer("issues", "", "gh: HTTP 502\n", 1);
        fake.hub.run_sync(&fake.repo, 1, false, true);
        assert_eq!(lock(&fake.hub.inner).by_path[&fake.repo].error, None);
    }

    /// Monitors the fake's repository, unselected, without the sync `add_repo` starts.
    fn monitor(fake: &Fake) {
        lock(&fake.hub.inner).repos.push(MonitoredRepo {
            path: fake.repo.clone(),
            selected: false,
            added_at: 1,
        });
    }

    #[test]
    fn an_issue_made_while_its_repository_was_removed_is_kept_nowhere() {
        let fake = Fake::new("hub-create-removed");
        monitor(&fake);
        fake.answer(
            "create",
            "Creating issue\nhttps://github.com/o/r/issues/9\n",
            "",
            0,
        );
        fake.answer("view", "", "gh: HTTP 502\n", 1);
        let bin = fake.dir.path().join("bin");
        fs::write(bin.join("create.hold"), "").unwrap();
        std::thread::scope(|scope| {
            let made = scope.spawn(|| {
                fake.hub.create_issue(
                    &fake.repo,
                    &github::NewIssue {
                        title: "Crash",
                        body: "",
                        labels: &[],
                    },
                    false,
                )
            });
            while !bin.join("create.started").exists() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            fake.hub.remove_repo(&fake.repo);
            fs::remove_file(bin.join("create.hold")).unwrap();
            assert_eq!(made.join().unwrap().unwrap().number, 9, "it was made");
        });
        let inner = lock(&fake.hub.inner);
        assert_eq!(inner.repos, []);
        assert!(
            !inner.by_path.contains_key(&fake.repo),
            "no state outlives the removal"
        );
    }

    /// The other window unselected the repository while GitHub made the issue: selecting it
    /// again changes the list, so it waits for the file's lock and keeps the other's change.
    #[test]
    fn an_issue_made_for_a_repository_unselected_elsewhere_selects_it_under_the_lock() {
        let mut fake = Fake::new("hub-create-unselected");
        let file = fake.dir.path().join("config/hub.json");
        let scanner = || {
            let path = fake.path.clone();
            crate::agents::Scanner::new(move || path.clone())
        };
        fake.hub = HubManager::new(
            Some(file.clone()),
            scanner(),
            crate::memory::Memory::new(scanner()),
            Arc::new(|| {}),
        );
        let listed = |path: &str, selected: bool| MonitoredRepo {
            path: path.to_owned(),
            selected,
            added_at: 1,
        };
        lock(&fake.hub.inner).repos.push(listed(&fake.repo, true));
        fake.answer(
            "create",
            "Creating issue\nhttps://github.com/o/r/issues/9\n",
            "",
            0,
        );
        fake.answer("view", "", "gh: HTTP 502\n", 1);
        let bin = fake.dir.path().join("bin");
        fs::write(bin.join("create.hold"), "").unwrap();
        std::thread::scope(|scope| {
            let made = scope.spawn(|| {
                fake.hub.create_issue(
                    &fake.repo,
                    &github::NewIssue {
                        title: "Crash",
                        body: "",
                        labels: &[],
                    },
                    false,
                )
            });
            while !bin.join("create.started").exists() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            // The other window: it unselected the repository, and is in the middle of a change
            // that adds another, holding the lock.
            let other = crate::files::lock(&file.with_extension("lock")).unwrap();
            let save = |repos| {
                save_json_relaxed(
                    &file,
                    &HubFile {
                        version: HUB_VERSION,
                        repos,
                    },
                )
                .unwrap();
            };
            save(vec![listed(&fake.repo, false)]);
            fs::remove_file(bin.join("create.hold")).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
            save(vec![listed(&fake.repo, false), listed("/x", true)]);
            drop(other);
            assert_eq!(made.join().unwrap().unwrap().number, 9);
        });
        let saved: HubFile = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(
            saved.repos,
            [listed(&fake.repo, true), listed("/x", true)],
            "selected again, and the other's addition kept"
        );
        // Found unselected with no lock asked for: nothing is kept or saved yet, to be done
        // again under the lock.
        lock(&fake.hub.inner).repos[0].selected = false;
        let before = fs::read(&file).unwrap();
        let item = lock(&fake.hub.inner).by_path[&fake.repo].items[0].clone();
        let (kept, _) = fake.hub.keep_created(&fake.repo, &item, false, None);
        assert!(matches!(kept, Kept::LockFirst));
        assert!(!lock(&fake.hub.inner).repos[0].selected);
        assert_eq!(fs::read(&file).unwrap(), before);
        // Kept again, it replaces its own earlier copy, and only that: another issue, and a
        // pull request of the same number, stay.
        let mut other = item.clone();
        other.number = 10;
        let mut pr = item.clone();
        pr.kind = WorkKind::PullRequest;
        lock(&fake.hub.inner)
            .by_path
            .get_mut(&fake.repo)
            .unwrap()
            .items
            .extend([other, pr]);
        fake.hub.keep_created(&fake.repo, &item, true, None);
        let mut kept: Vec<(bool, u64)> = lock(&fake.hub.inner).by_path[&fake.repo]
            .items
            .iter()
            .map(|it| (it.kind == WorkKind::PullRequest, it.number))
            .collect();
        kept.sort_unstable();
        assert_eq!(kept, [(false, 9), (false, 10), (true, 9)]);
    }

    #[test]
    fn creating_an_issue_selects_its_repository_and_queues_and_caches_the_issue() {
        let fake = Fake::new("hub-create-issue");
        let new = |title| github::NewIssue {
            title,
            body: "Steps\n\n",
            labels: &[],
        };
        let refused = fake.hub.create_issue(&fake.repo, &new("  "), false);
        assert!(matches!(refused, Err(Error::BadRequest(_))), "{refused:?}");
        let unmonitored = fake.hub.create_issue(&fake.repo, &new("Crash"), false);
        assert!(
            matches!(&unmonitored, Err(Error::BadRequest(m)) if m.contains("not in Hub")),
            "{unmonitored:?}"
        );

        monitor(&fake);
        // `gh issue view` fails: the issue is built from what was submitted.
        fake.answer(
            "create",
            "Creating issue\nhttps://github.com/o/r/issues/7\n",
            "",
            0,
        );
        fake.answer("view", "", "gh: HTTP 502\n", 1);
        {
            // Synced once before, and syncing again now.
            let mut inner = lock(&fake.hub.inner);
            let state = inner.by_path.entry(fake.repo.clone()).or_default();
            state.syncing = true;
            state.has_synced_once = true;
            state.last_synced = Some(5);
        }
        let labels = vec![" bug ".to_owned(), " ".to_owned()];
        let item = fake
            .hub
            .create_issue(
                &fake.repo,
                &github::NewIssue {
                    title: "  Crash on open  ",
                    body: "Steps\n\n",
                    labels: &labels,
                },
                false,
            )
            .unwrap();
        assert_eq!((item.number, item.title.as_str()), (7, "Crash on open"));
        assert_eq!(item.labels, ["bug"]);
        assert!(!item.memories_checked);
        let body = fs::read_to_string(fake.dir.path().join("bin/create.body")).unwrap();
        assert_eq!(body, "Steps", "the body is sent trimmed at its end");
        {
            let inner = lock(&fake.hub.inner);
            assert!(
                inner.repos[0].selected,
                "the repository is selected to show it"
            );
            let state = &inner.by_path[&fake.repo];
            assert_eq!(state.items.len(), 1);
            assert_eq!(
                state.pending_created.len(),
                1,
                "kept until a full fetch lists it, so a sync's older list does not drop it"
            );
        }
        assert!(fake.hub.find_item(&fake.repo, WorkKind::Issue, 7).is_some());
        let cached = load_repo_cache(&Repo::open(Path::new(&fake.repo)).unwrap()).unwrap();
        assert_eq!(cached.items.len(), 1);

        // Created again under the same number, it replaces the first rather than doubling.
        fake.hub
            .create_issue(&fake.repo, &new("Crash"), false)
            .unwrap();
        assert_eq!(lock(&fake.hub.inner).by_path[&fake.repo].items.len(), 1);
        assert_eq!(
            lock(&fake.hub.inner).by_path[&fake.repo]
                .pending_created
                .len(),
            1,
            "kept once"
        );
        // Until `gh` lists it, it is no part of the list `gh` gave.
        let inner = lock(&fake.hub.inner);
        let state = &inner.by_path[&fake.repo];
        assert!(state.items[0].created_here && state.pending_created[0].0.created_here);
        drop(inner);
        let cached = load_repo_cache(&Repo::open(Path::new(&fake.repo)).unwrap()).unwrap();
        assert!(cached.items[0].created_here, "kept across a restart");

        fake.answer("create", "done\n", "", 0);
        let no_url = fake.hub.create_issue(&fake.repo, &new("Crash"), false);
        assert!(matches!(no_url, Err(Error::GitHub { .. })), "{no_url:?}");
    }

    /// An issue made in a repository never synced (its first sync failed, say) does not make
    /// it look synced: its next sync stays due, and no cache claims a snapshot of one issue.
    #[test]
    fn an_issue_made_in_a_repository_never_synced_leaves_it_unsynced() {
        let fake = Fake::new("hub-create-unsynced");
        monitor(&fake);
        fake.answer(
            "create",
            "Creating issue\nhttps://github.com/o/r/issues/4\n",
            "",
            0,
        );
        fake.answer("view", "", "gh: HTTP 502\n", 1);
        let new = github::NewIssue {
            title: "Crash",
            body: "",
            labels: &[],
        };
        assert_eq!(
            fake.hub
                .create_issue(&fake.repo, &new, false)
                .unwrap()
                .number,
            4
        );
        let inner = lock(&fake.hub.inner);
        let state = &inner.by_path[&fake.repo];
        assert_eq!(state.last_synced, None);
        assert!(state.is_due(now_secs(), 3600), "still due");
        drop(inner);
        assert!(load_repo_cache(&Repo::open(Path::new(&fake.repo)).unwrap()).is_none());
        assert!(
            fake.hub.find_item(&fake.repo, WorkKind::Issue, 4).is_some(),
            "shown"
        );
    }

    /// Syncs started by separate calls share the four slots: a fifth waits for one to end.
    #[test]
    fn at_most_four_syncs_run_at_once_however_they_were_started() {
        let slots = Arc::new(SyncSlots::default());
        let held: Vec<_> = (0..MAX_CONCURRENT_SYNCS).map(|_| slots.take()).collect();
        let (started, waited) = std::sync::mpsc::channel();
        let fifth = {
            let slots = Arc::clone(&slots);
            std::thread::spawn(move || {
                let _slot = slots.take();
                started.send(()).unwrap();
            })
        };
        assert!(
            waited
                .recv_timeout(std::time::Duration::from_millis(100))
                .is_err(),
            "the fifth waits"
        );
        drop(held);
        waited
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("a slot freed lets it run");
        fifth.join().unwrap();
        assert_eq!(*lock(&slots.taken), 0, "every slot given back");
    }

    /// Waits until `fake`'s repository is synced and no sync is under way.
    fn synced(fake: &Fake) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            {
                let inner = lock(&fake.hub.inner);
                if inner
                    .by_path
                    .get(&fake.repo)
                    .is_some_and(|s| !s.syncing && s.has_synced_once)
                {
                    return;
                }
            }
            assert!(std::time::Instant::now() < deadline, "{:?}", fake.calls());
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn a_repository_added_again_shows_its_last_snapshot_and_makes_no_events_for_the_gap() {
        let fake = Fake::new("hub-added-again");
        fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
        fake.answer("issues", &issues(&[1]), "", 0);
        fake.answer("prs", "[]", "", 0);
        fake.hub.add_repo(Path::new(&fake.repo), false).unwrap();
        synced(&fake);
        fake.hub.remove_repo(&fake.repo);

        // Weeks later: #1 closed, #2 opened. Added again, the old snapshot shows at once.
        fake.answer("issues", &issues(&[2]), "", 0);
        fake.hub.add_repo(Path::new(&fake.repo), false).unwrap();
        synced(&fake);
        assert!(fake.hub.find_item(&fake.repo, WorkKind::Issue, 2).is_some());
        assert!(fake.hub.find_item(&fake.repo, WorkKind::Issue, 1).is_none());
        assert!(
            fake.events.try_recv().is_err(),
            "a first sync raises no events"
        );
    }

    /// Not selected, a repository is synced only by Sync all: what changed meanwhile is no
    /// news, whether found then or by the first sync once it is selected again.
    #[test]
    fn a_repository_not_selected_raises_no_events_for_what_changed_meanwhile() {
        let fake = Fake::new("hub-unselected");
        fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
        fake.answer("issues", &issues(&[1]), "", 0);
        fake.answer("prs", "[]", "", 0);
        fake.hub.add_repo(Path::new(&fake.repo), false).unwrap();
        synced(&fake);
        fake.hub.set_selected(&fake.repo, false);
        let quiet = |numbers: &[u64], why: &str| {
            fake.answer("issues", &issues(numbers), "", 0);
            assert_eq!(fake.sync(true).items.len(), numbers.len());
            assert!(fake.events.try_recv().is_err(), "{why}");
        };
        quiet(&[1, 2], "synced while not selected");
        fake.hub.set_selected(&fake.repo, true);
        quiet(&[1, 2, 3], "the first sync once selected again");
        // Watched since: news again.
        fake.answer("issues", &issues(&[1, 2, 3, 4]), "", 0);
        fake.sync(true);
        let events = fake
            .events
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].number, 4);
    }

    /// Selecting a repository that is selected already, alone or with every other, leaves it
    /// watched: its next sync still raises events.
    #[test]
    fn selecting_a_selected_repository_again_keeps_its_events() {
        let fake = Fake::new("hub-selected-again");
        fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
        fake.answer("issues", &issues(&[1]), "", 0);
        fake.answer("prs", "[]", "", 0);
        fake.hub.add_repo(Path::new(&fake.repo), false).unwrap();
        synced(&fake);
        for (number, all) in [(2, false), (3, true)] {
            if all {
                fake.hub.set_all_selected(true);
            } else {
                fake.hub.set_selected(&fake.repo, true);
            }
            let numbers: Vec<u64> = (1..=number).collect();
            fake.answer("issues", &issues(&numbers), "", 0);
            fake.sync(true);
            let events = fake
                .events
                .recv_timeout(std::time::Duration::from_secs(20))
                .unwrap();
            assert_eq!(events.len(), 1, "{events:?}");
            assert_eq!(events[0].number, number);
        }
    }

    /// Another window listed the repository a moment ago; its cache is weeks older. Added here,
    /// the cache is shown, but the first sync is a first: no events for the gap.
    #[test]
    fn a_repository_another_window_just_listed_trusts_no_cache_from_before() {
        let fake = Fake::new("hub-listed-elsewhere");
        fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
        fake.answer("issues", &issues(&[2]), "", 0);
        fake.answer("prs", "[]", "", 0);
        let repo = Repo::open(Path::new(&fake.repo)).unwrap();
        let key = canonical_or_raw(&fake.repo);
        let old = evaluate_issue(
            &key,
            "r",
            serde_json::from_value(serde_json::json!({
                "number": 1,
                "title": "Issue 1",
                "url": "https://github.com/o/r/issues/1",
            }))
            .unwrap(),
            Vec::new(),
            &[],
        );
        save_repo_cache(&repo, 50, &[old], None);
        // As `reread` finds it, written by the other window.
        lock(&fake.hub.inner).repos.push(MonitoredRepo {
            path: key,
            selected: true,
            added_at: now_secs(),
        });

        fake.hub.add_repo(Path::new(&fake.repo), false).unwrap();
        synced(&fake);
        assert!(fake.hub.find_item(&fake.repo, WorkKind::Issue, 2).is_some());
        assert!(
            fake.events.try_recv().is_err(),
            "a first sync raises no events"
        );
    }

    /// Another window listed the repository and synced it since: its cache counts, and the
    /// first sync here raises events for what changed after it.
    #[test]
    fn a_repository_another_window_listed_and_synced_trusts_that_cache() {
        let fake = Fake::new("hub-synced-elsewhere");
        fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
        fake.answer("issues", &issues(&[2]), "", 0);
        fake.answer("prs", "[]", "", 0);
        let repo = Repo::open(Path::new(&fake.repo)).unwrap();
        let key = canonical_or_raw(&fake.repo);
        let old = evaluate_issue(
            &key,
            "r",
            serde_json::from_value(serde_json::json!({
                "number": 1,
                "title": "Issue 1",
                "url": "https://github.com/o/r/issues/1",
            }))
            .unwrap(),
            Vec::new(),
            &[],
        );
        save_repo_cache(&repo, now_secs(), &[old], None);
        lock(&fake.hub.inner).repos.push(MonitoredRepo {
            path: key,
            selected: true,
            added_at: 100,
        });

        fake.hub.add_repo(Path::new(&fake.repo), false).unwrap();
        synced(&fake);
        assert!(
            // A sync is shown done before its events reach the listener.
            fake.events
                .recv_timeout(std::time::Duration::from_secs(20))
                .is_ok(),
            "#1 closed and #2 opened since that sync"
        );
    }

    /// At a start, a repository's cache from before it was last added is shown, but not
    /// counted as synced: its first sync raises no events for all that changed since. One from
    /// after it is.
    #[test]
    fn a_start_trusts_a_cache_only_from_after_its_repository_was_added() {
        let fake = Fake::new("hub-start-old-cache");
        let repo = Repo::open(Path::new(&fake.repo)).unwrap();
        let key = canonical_or_raw(&fake.repo);
        let file = fake.dir.path().join("hub.json");
        let start = |synced_at: u64| {
            save_repo_cache(&repo, synced_at, &[], None);
            save_json_relaxed(
                &file,
                &HubFile {
                    version: HUB_VERSION,
                    repos: vec![MonitoredRepo {
                        path: key.clone(),
                        selected: true,
                        added_at: 100,
                    }],
                },
            )
            .unwrap();
            let scanner = || crate::agents::Scanner::new(std::ffi::OsString::new);
            let hub = HubManager::new(
                Some(file.clone()),
                scanner(),
                crate::memory::Memory::new(scanner()),
                Arc::new(|| {}),
            );
            let inner = lock(&hub.inner);
            let state = &inner.by_path[&key];
            (state.has_synced_once, state.last_synced)
        };
        assert_eq!(start(50), (false, Some(50)), "taken before the add");
        assert_eq!(start(100), (true, Some(100)), "taken after it");
    }

    /// Sync all syncs every monitored repository, a selected one or not, now.
    #[test]
    fn sync_all_syncs_every_monitored_repository() {
        let fake = Fake::new("hub-sync-all");
        fake.answer("issues", &issues(&[1]), "", 0);
        fake.answer("prs", "[]", "", 0);
        monitor(&fake);
        assert!(!lock(&fake.hub.inner).repos[0].selected);
        fake.hub.sync_all(false);
        synced(&fake);
        assert!(fake.hub.find_item(&fake.repo, WorkKind::Issue, 1).is_some());
    }

    #[test]
    fn one_repository_s_sync_runs_on_a_thread_of_its_own_and_ends() {
        let fake = Fake::new("hub-sync-one");
        fake.hub.sync_repo(&fake.repo, false);
        assert!(
            !lock(&fake.hub.inner).by_path.contains_key(&fake.repo),
            "a repository not monitored is not synced"
        );
        monitor(&fake);
        fake.hub.sync_repo(&fake.repo, false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let state = loop {
            {
                let inner = lock(&fake.hub.inner);
                let state = &inner.by_path[&fake.repo];
                if !state.syncing {
                    break (state.last_synced, state.error.clone());
                }
            }
            assert!(std::time::Instant::now() < deadline, "the sync never ended");
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert!(state.0.is_some() || state.1.is_some(), "it ran: {state:?}");
        assert!(!fake.calls().is_empty(), "gh was asked");
    }

    #[test]
    fn an_item_missing_past_the_end_of_a_full_list_may_still_be_open() {
        let hub = super::tests::test_manager();
        let issue = |number: u64, created: &str| {
            let mut item = evaluate_issue(
                "/r",
                "r",
                super::tests::sample_issue(number, "t", &[]),
                Vec::new(),
                &[],
            );
            item.created_at = created.to_owned();
            item
        };
        let full: Vec<HubItem> = (0..=github::LIST_LIMIT as u64)
            .map(|n| issue(n + 1, &format!("2026-12-{:02}", n % 28 + 2)))
            .collect();
        hub.seed_snapshot("/r", full);
        assert!(
            hub.may_be_past_the_end("/r", &issue(500, "2026-12-01")),
            "older than the oldest"
        );
        assert!(
            !hub.may_be_past_the_end("/r", &issue(501, "2026-12-30")),
            "newer: it is gone"
        );
        assert!(!hub.may_be_past_the_end("/elsewhere", &issue(500, "2026-12-01")));
        hub.seed_snapshot("/r", vec![issue(1, "2026-12-05")]);
        assert!(
            !hub.may_be_past_the_end("/r", &issue(500, "2026-12-01")),
            "not a full list"
        );
    }

    /// A cache a newer Postil wrote is not written over.
    #[test]
    fn a_newer_postil_s_repository_cache_is_left_alone() {
        let fake = Fake::new("hub-cache-newer");
        let repo = Repo::open(Path::new(&fake.repo)).unwrap();
        let newer = format!(r#"{{"version": {}, "later": true}}"#, CACHE_VERSION + 1);
        fs::create_dir_all(cache_path(&repo).parent().unwrap()).unwrap();
        fs::write(cache_path(&repo), &newer).unwrap();
        assert!(load_repo_cache(&repo).is_none());
        save_repo_cache(&repo, 1, &[], None);
        assert_eq!(fs::read_to_string(cache_path(&repo)).unwrap(), newer);
    }

    /// A cache an older Postil wrote (version 2 kept fields since dropped) is let go: the Hub
    /// starts with no snapshot for it, and the next save replaces it.
    #[test]
    fn an_older_postil_s_repository_cache_is_let_go() {
        let fake = Fake::new("hub-cache-older");
        let repo = Repo::open(Path::new(&fake.repo)).unwrap();
        let older = format!(
            r#"{{"version": {}, "syncedAt": 1, "items": []}}"#,
            CACHE_VERSION - 1
        );
        fs::create_dir_all(cache_path(&repo).parent().unwrap()).unwrap();
        fs::write(cache_path(&repo), older).unwrap();
        assert!(load_repo_cache(&repo).is_none());
        save_repo_cache(&repo, 9, &[], None);
        let saved = load_repo_cache(&repo).unwrap();
        assert_eq!((saved.version, saved.synced_at), (CACHE_VERSION, 9));
    }

    #[test]
    fn evaluating_an_item_scores_it_again_and_caches_it() {
        let fake = Fake::new("hub-evaluate");
        let missing = fake
            .hub
            .evaluate_item(&fake.repo, WorkKind::Issue, 3, false);
        assert!(matches!(missing, Err(Error::BadRequest(_))), "{missing:?}");

        let issue = github::GhIssue {
            number: 3,
            title: "Security: token leaks in logs".to_owned(),
            body: String::new(),
            url: "https://github.com/o/r/issues/3".to_owned(),
            labels: vec!["security".to_owned()],
            assignees: Vec::new(),
            author: String::new(),
            created_at: String::new(),
            updated_at: "2026-12-01T00:00:00Z".to_owned(),
        };
        let mut seeded = evaluate_issue(&fake.repo, "r", issue, Vec::new(), &[]);
        let fresh_score = seeded.priority_score;
        seeded.priority_score = 0;
        fake.hub.seed_snapshot(&fake.repo, vec![seeded]);

        let evaluated = fake
            .hub
            .evaluate_item(&fake.repo, WorkKind::Issue, 3, false)
            .unwrap();
        assert_eq!(evaluated.priority_score, fresh_score);
        assert!(
            evaluated.priority_score > 50,
            "a security issue ranks high: {evaluated:?}"
        );
        assert!(!evaluated.memories_checked);
        // Asked to use team memory that is not set up (no hippius-mem here): not checked.
        let asked = fake
            .hub
            .evaluate_item(&fake.repo, WorkKind::Issue, 3, true)
            .unwrap();
        assert!(!asked.memories_checked, "{asked:?}");
        assert_eq!(
            fake.hub
                .find_item(&fake.repo, WorkKind::Issue, 3)
                .unwrap()
                .priority_score,
            fresh_score
        );
        let cached = load_repo_cache(&Repo::open(Path::new(&fake.repo)).unwrap()).unwrap();
        assert_eq!(cached.items[0].priority_score, fresh_score);

        // The item unchanged since, it takes what this evaluation found: with team memory off,
        // none, in place of what an earlier recall found.
        let mut remembered = fake.hub.find_item(&fake.repo, WorkKind::Issue, 3).unwrap();
        remembered.memories = vec![HubMemoryHit {
            id: "mem_01K9".to_owned(),
            summary: "Tokens are redacted at the logger".to_owned(),
            kind: None,
        }];
        fake.hub.seed_snapshot(&fake.repo, vec![remembered]);
        let evaluated = fake
            .hub
            .evaluate_item(&fake.repo, WorkKind::Issue, 3, false)
            .unwrap();
        assert!(evaluated.memories.is_empty(), "{evaluated:?}");
        let stored = fake.hub.find_item(&fake.repo, WorkKind::Issue, 3).unwrap();
        assert!(stored.memories.is_empty(), "{stored:?}");
    }

    /// A repository never synced is not made to look synced by what is stored on its items:
    /// no cache is written, which a restart would read as a whole snapshot of them.
    #[test]
    fn a_repository_never_synced_writes_no_cache_when_an_item_is_scored_or_its_log_stored() {
        let fake = Fake::new("hub-unsynced-cache");
        let pr = evaluate_pr(
            &fake.repo,
            "r",
            serde_json::from_str(
                r#"{"number":5,"title":"Fix","url":"https://github.com/o/r/pull/5","headOid":"aaa","updatedAt":"2026-12-01T00:00:00Z"}"#,
            )
            .unwrap(),
            Vec::new(),
            &[],
        );
        fake.hub.seed_snapshot(&fake.repo, vec![pr]);
        let key = canonical_or_raw(&fake.repo);
        lock(&fake.hub.inner)
            .by_path
            .get_mut(&key)
            .unwrap()
            .last_synced = None;
        let repo = Repo::open(Path::new(&fake.repo)).unwrap();

        fake.hub
            .set_ci_failure_excerpt(&fake.repo, 5, "aaa", "error: boom".to_owned());
        fake.hub
            .evaluate_item(&fake.repo, WorkKind::PullRequest, 5, false)
            .unwrap();
        assert!(
            !cache_path(&repo).exists(),
            "no cache for a repository never synced"
        );
        // Kept in memory all the same, and the log with it.
        let item = fake
            .hub
            .find_item(&fake.repo, WorkKind::PullRequest, 5)
            .unwrap();
        assert_eq!(item.ci_failure_excerpt.as_deref(), Some("error: boom"));
    }

    /// A handle cached for a repository whose `.git` went (the folder kept) is let go and the
    /// repository opened again, without the lookup waiting on a lock it holds itself.
    #[test]
    fn a_cached_repository_whose_git_folder_went_is_let_go_without_a_deadlock() {
        let fake = Fake::new("hub-cached-gone");
        fake.hub.seed_snapshot(&fake.repo, Vec::new());
        let key = canonical_or_raw(&fake.repo);
        assert!(fake.hub.cached_repo(&key).is_some());
        fs::rename(
            Path::new(&key).join(".git"),
            fake.dir.path().join("git-moved"),
        )
        .unwrap();
        let hub = fake.hub.clone();
        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || done.send(hub.cached_repo(&key).is_none()).unwrap());
        assert_eq!(
            finished.recv_timeout(std::time::Duration::from_secs(10)),
            Ok(true),
            "the lookup ended, and found no repository"
        );
    }

    #[test]
    fn a_cache_from_before_settled_checks_is_let_go_and_replaced() {
        let fake = Fake::new("hub-cache-v1");
        let repo = Repo::open(Path::new(&fake.repo)).unwrap();
        fs::create_dir_all(repo.postil_dir()).unwrap();
        fs::write(
            cache_path(&repo),
            r#"{"version":1,"syncedAt":1,"items":[]}"#,
        )
        .unwrap();
        assert!(load_repo_cache(&repo).is_none());
        fake.answer("issues", &issues(&[1]), "", 0);
        fake.answer("prs", "[]", "", 0);
        fake.sync(true);
        assert_eq!(load_repo_cache(&repo).unwrap().version, CACHE_VERSION);
    }

    #[test]
    fn a_sync_keeps_each_item_s_memories_and_a_failed_recall_leaves_them_unchecked() {
        // `hippius-mem` is ready; each recall logs its query and answers one pointer, unless
        // `fail` is there.
        let fake = Fake::with_memory(
            "hub-sync-memory",
            Some(
                r#"dir=$(dirname "$0")
case "$1" in
doctor) exit 0 ;;
recall)
  for arg in "$@"; do last=$arg; done
  echo "$last" >> "$dir/recalls"
  [ -f "$dir/fail" ] && exit 1
  echo '{"pointers":[{"id":"mem_01J00000000000000000000001","summary":"Retry on 429","type":"gotcha"}]}' ;;
*) exit 9 ;;
esac"#,
            ),
        );
        let bin = fake.dir.path().join("bin");
        let recalls = || {
            fs::read_to_string(bin.join("recalls"))
                .unwrap_or_default()
                .lines()
                .count()
        };
        fake.answer("issues", &issues(&[1, 2]), "", 0);
        fake.answer("prs", "[]", "", 0);

        fs::write(bin.join("fail"), "").unwrap();
        let state = fake.sync_using(true, true);
        assert_eq!(state.error, None);
        assert_eq!(state.items.len(), 2);
        assert!(
            state
                .items
                .iter()
                .all(|item| !item.memories_checked && item.memories.is_empty()),
            "{:?}",
            state.items
        );
        assert!(recalls() >= 1, "a recall was made");

        fs::remove_file(bin.join("fail")).unwrap();
        let before = recalls();
        let state = fake.sync_using(true, true);
        assert_eq!(
            recalls() - before,
            2,
            "each unchecked item is asked about again"
        );
        for item in &state.items {
            assert!(item.memories_checked, "{item:?}");
            assert_eq!(item.memories.len(), 1, "{item:?}");
            assert_eq!(item.memories[0].summary, "Retry on 429");
        }

        // Checked and unchanged: not asked again.
        let before = recalls();
        let state = fake.sync_using(true, true);
        assert_eq!(recalls(), before);
        assert!(state.items.iter().all(|item| item.memories.len() == 1));
    }

    #[test]
    fn a_pull_request_marked_ready_is_drawn_ready_by_its_url_or_number_and_cached() {
        let fake = Fake::new("hub-mark-ready");
        fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
        fake.answer("issues", "[]", "", 0);
        fake.answer(
            "prs",
            r#"[{"number":5,"title":"Fix","url":"https://github.com/o/r/pull/5","isDraft":true,"updatedAt":"2026-12-01T00:00:00Z"},{"number":6,"title":"Add","url":"https://github.com/o/r/pull/6","isDraft":true,"updatedAt":"2026-12-01T00:00:00Z"}]"#,
            "",
            0,
        );
        fake.sync(true);
        let draft = |number| {
            fake.hub
                .find_item(&fake.repo, WorkKind::PullRequest, number)
                .unwrap()
                .is_draft
        };
        assert!(draft(5) && draft(6));

        // Only the one named, by number, though an earlier draft is listed first.
        fake.hub.mark_ready(&fake.repo, "6");
        assert!(draft(5) && !draft(6));
        fake.hub
            .mark_ready(&fake.repo, "https://github.com/o/r/pull/5");
        assert!(!draft(5));
        let cached = load_repo_cache(&Repo::open(Path::new(&fake.repo)).unwrap()).unwrap();
        assert!(cached.items.iter().all(|item| !item.is_draft));
    }

    #[test]
    fn a_ci_failure_excerpt_is_kept_for_its_head_and_dropped_for_a_new_push() {
        let fake = Fake::new("hub-ci-excerpt");
        fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
        fake.answer("issues", "[]", "", 0);
        let prs = |head: &str| {
            format!(
                r#"[{{"number":5,"title":"Fix","url":"https://github.com/o/r/pull/5","headRefOid":"{head}","updatedAt":"2026-12-01T00:00:00Z"}}]"#
            )
        };
        fake.answer("prs", &prs("aaa"), "", 0);
        fake.sync(true);
        let excerpt = |fake: &Fake| {
            fake.hub
                .find_item(&fake.repo, WorkKind::PullRequest, 5)
                .unwrap()
                .ci_failure_excerpt
        };

        // Only for the head it was fetched for.
        fake.hub
            .set_ci_failure_excerpt(&fake.repo, 5, "bbb", "stale".to_owned());
        assert_eq!(excerpt(&fake), None);
        fake.hub
            .set_ci_failure_excerpt(&fake.repo, 5, "aaa", "error: boom".to_owned());
        assert_eq!(excerpt(&fake).as_deref(), Some("error: boom"));
        let cached = load_repo_cache(&Repo::open(Path::new(&fake.repo)).unwrap()).unwrap();
        assert_eq!(
            cached.items[0].ci_failure_excerpt.as_deref(),
            Some("error: boom")
        );

        fake.sync(true);
        assert_eq!(excerpt(&fake).as_deref(), Some("error: boom"), "same head");
        fake.answer("prs", &prs("ccc"), "", 0);
        fake.sync(true);
        assert_eq!(excerpt(&fake), None, "a new push is a new CI run");
    }

    #[test]
    fn a_re_evaluation_that_ended_while_a_sync_fetched_survives_the_sync() {
        let hit = HubMemoryHit {
            id: "mem_01K9".to_owned(),
            summary: "Slots lock order invariant".to_owned(),
            kind: Some("decision".to_owned()),
        };
        let item = |updated: &str, memories: Vec<HubMemoryHit>, checked: bool| {
            let mut item = evaluate_issue(
                "/r",
                "r",
                serde_json::from_value(serde_json::json!({
                    "number": 7,
                    "title": "Crash on save",
                    "url": "https://github.com/o/r/issues/7",
                    "updatedAt": updated,
                }))
                .unwrap(),
                memories,
                &[],
            );
            item.memories_checked = checked;
            item
        };
        let evaluated = item("t1", vec![hit.clone()], true);
        // The sync copied the memories the item had when it began: none.
        let mut fetched = vec![item("t1", Vec::new(), true)];
        carry_evaluations(std::slice::from_ref(&evaluated), &mut fetched);
        assert_eq!(fetched[0].memories, [hit]);
        assert_eq!(fetched[0].priority_reason, evaluated.priority_reason);
        // Changed since: the sync's own score, recalled for the new content.
        let mut changed = vec![item("t2", Vec::new(), true)];
        carry_evaluations(std::slice::from_ref(&evaluated), &mut changed);
        assert_eq!(changed[0].memories, []);
        // Team memory turned off: the sync's items keep no memories.
        let mut off = vec![item("t1", Vec::new(), false)];
        carry_evaluations(&[evaluated], &mut off);
        assert_eq!(off[0].memories, []);
    }

    /// A pull request's CI that failed, or its base that moved, leaves its revision as it was:
    /// the memories are carried, but the score is the new state's.
    #[test]
    fn a_carried_evaluation_scores_a_pull_request_s_new_checks() {
        let hit = HubMemoryHit {
            id: "mem_01K9".to_owned(),
            summary: "Slots lock order invariant".to_owned(),
            kind: None,
        };
        let pr = |checks: &str, mergeable: &str, memories: Vec<HubMemoryHit>| {
            let mut item = evaluate_pr(
                "/r",
                "r",
                serde_json::from_value(serde_json::json!({
                    "number": 8,
                    "title": "Tidy slots",
                    "url": "https://github.com/o/r/pull/8",
                    "updatedAt": "t1",
                    "headOid": "abc",
                    "checksState": checks,
                    "mergeable": mergeable,
                }))
                .unwrap(),
                memories,
                &[],
            );
            item.memories_checked = true;
            item
        };
        let evaluated = pr("pending", "MERGEABLE", vec![hit.clone()]);
        let mut fetched = vec![pr("failing", "CONFLICTING", Vec::new())];
        assert_eq!(fetched[0].revision, evaluated.revision);
        carry_evaluations(std::slice::from_ref(&evaluated), &mut fetched);
        assert_eq!(fetched[0].memories, std::slice::from_ref(&hit));
        let scored = pr("failing", "CONFLICTING", vec![hit]);
        assert_eq!(fetched[0].priority_score, scored.priority_score);
        assert_eq!(fetched[0].priority_reason, scored.priority_reason);
        assert!(
            fetched[0].priority_reason.contains("CI failing"),
            "{}",
            fetched[0].priority_reason
        );
        assert!(fetched[0].priority_score > evaluated.priority_score);
    }

    #[test]
    fn an_excerpt_stored_while_a_sync_fetched_survives_the_sync() {
        let item = |head: &str, excerpt: Option<&str>| {
            let mut item = evaluate_pr(
                "/r",
                "r",
                serde_json::from_value(serde_json::json!({
                    "number": 5,
                    "title": "Fix",
                    "url": "https://github.com/o/r/pull/5",
                    "headOid": head,
                }))
                .unwrap(),
                Vec::new(),
                &[],
            );
            item.ci_failure_excerpt = excerpt.map(str::to_owned);
            item
        };
        let mut fetched = vec![item("aaa", None)];
        carry_ci_excerpts(&[item("aaa", Some("boom"))], &mut fetched);
        assert_eq!(fetched[0].ci_failure_excerpt.as_deref(), Some("boom"));
        let mut pushed = vec![item("bbb", None)];
        carry_ci_excerpts(&[item("aaa", Some("boom"))], &mut pushed);
        assert_eq!(pushed[0].ci_failure_excerpt, None);
        // One the fetched item already has is its own, and newer.
        let mut own = vec![item("aaa", Some("fresh"))];
        carry_ci_excerpts(&[item("aaa", Some("boom"))], &mut own);
        assert_eq!(own[0].ci_failure_excerpt.as_deref(), Some("fresh"));
    }

    #[test]
    fn a_failing_run_s_log_tail_is_fetched_once_and_kept_for_its_head() {
        let fake = Fake::new("hub-ci-fetch");
        fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
        fake.answer("issues", "[]", "", 0);
        fake.answer(
            "prs",
            r#"[{"number":5,"title":"Fix","url":"https://github.com/o/r/pull/5","headRefOid":"aaa","updatedAt":"2026-12-01T00:00:00Z"}]"#,
            "",
            0,
        );
        fake.sync(true);
        let path = fake.path.clone();
        let agents = crate::agents::Scanner::new(move || path.clone());
        let check = |conclusion: &str, url: &str| GhCheck {
            name: "test".to_owned(),
            status: "COMPLETED".to_owned(),
            conclusion: conclusion.to_owned(),
            details_url: url.to_owned(),
            workflow_name: "test".to_owned(),
        };
        let mut item = fake
            .hub
            .find_item(&fake.repo, WorkKind::PullRequest, 5)
            .unwrap();
        let runs = |fake: &Fake| {
            fake.calls()
                .iter()
                .filter(|call| call.starts_with("run view"))
                .count()
        };

        // A passing check, and a failing one that is not an Actions run: nothing to fetch.
        item.checks = vec![
            check("SUCCESS", "https://github.com/o/r/actions/runs/1/job/2"),
            check("FAILURE", "https://ci.example.com/build/9"),
        ];
        assert_eq!(
            crate::autopilot::fetch_ci_failure_excerpt_sync(&agents, &fake.hub, &item),
            None
        );
        assert_eq!(runs(&fake), 0);

        // A log of blank lines only says nothing, and is not kept.
        item.checks.push(check(
            "FAILURE",
            "https://github.com/o/r/actions/runs/42/job/7",
        ));
        fake.answer("runlog", "\n  \n", "", 0);
        assert_eq!(
            crate::autopilot::fetch_ci_failure_excerpt_sync(&agents, &fake.hub, &item),
            None
        );
        // Nor is anything when `gh` fails.
        fake.answer("runlog", "", "HTTP 404", 1);
        assert_eq!(
            crate::autopilot::fetch_ci_failure_excerpt_sync(&agents, &fake.hub, &item),
            None
        );

        fake.answer("runlog", "build\n\nerror: boom\n", "", 0);
        assert_eq!(
            crate::autopilot::fetch_ci_failure_excerpt_sync(&agents, &fake.hub, &item).as_deref(),
            Some("build\nerror: boom")
        );
        assert!(
            fake.calls()
                .contains(&"run view 42 --log-failed".to_owned()),
            "{:?}",
            fake.calls()
        );
        assert_eq!(runs(&fake), 3);
        // The item passed in is the one from before the fetch: the Hub's copy answers.
        assert_eq!(
            crate::autopilot::fetch_ci_failure_excerpt_sync(&agents, &fake.hub, &item).as_deref(),
            Some("build\nerror: boom")
        );
        assert_eq!(runs(&fake), 3, "kept, not fetched again");
    }

    #[test]
    fn a_pr_whose_ci_turned_red_has_its_log_fetched_in_the_background() {
        let fake = Fake::new("hub-ci-prefetch");
        fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
        fake.answer("issues", "[]", "", 0);
        fake.answer(
            "prs",
            r#"[{"number":5,"title":"Fix","url":"https://github.com/o/r/pull/5","headRefOid":"aaa","updatedAt":"2026-12-01T00:00:00Z"}]"#,
            "",
            0,
        );
        fake.sync(true);
        fake.answer("runlog", "error: boom\n", "", 0);
        let path = fake.path.clone();
        let agents = crate::agents::Scanner::new(move || path.clone());
        let mut item = fake
            .hub
            .find_item(&fake.repo, WorkKind::PullRequest, 5)
            .unwrap();
        item.checks = vec![GhCheck {
            name: "test".to_owned(),
            status: "COMPLETED".to_owned(),
            conclusion: "FAILURE".to_owned(),
            details_url: "https://github.com/o/r/actions/runs/42".to_owned(),
            workflow_name: "test".to_owned(),
        }];
        let event = |event_kind: HubEventKind| HubEvent {
            id: "ev-1".to_owned(),
            timestamp: 100,
            repo_path: item.repo_path.clone(),
            repo_name: item.repo_name.clone(),
            kind: item.kind,
            number: item.number,
            title: item.title.clone(),
            url: item.url.clone(),
            revision: item.revision.clone(),
            priority: item.priority,
            event_kind,
            summary: String::new(),
            read: false,
        };

        // Only a failed CI is fetched for, and only for an item without an excerpt.
        crate::autopilot::prefetch_ci_failures(
            agents.clone(),
            fake.hub.clone(),
            &[event(HubEventKind::PrOpened)],
            std::slice::from_ref(&item),
        );
        let mut with_excerpt = item.clone();
        with_excerpt.ci_failure_excerpt = Some("old".to_owned());
        crate::autopilot::prefetch_ci_failures(
            agents.clone(),
            fake.hub.clone(),
            &[event(HubEventKind::PrCiFailed)],
            &[with_excerpt],
        );
        // Listed first, an issue of the same number and a pull request of another repository
        // whose checks fail in other runs: only the event's own pull request is fetched for.
        let failing_in = |run: &str| {
            vec![GhCheck {
                conclusion: "FAILURE".to_owned(),
                details_url: format!("https://github.com/o/r/actions/runs/{run}"),
                ..item.checks[0].clone()
            }]
        };
        let mut issue = item.clone();
        issue.kind = WorkKind::Issue;
        issue.checks = failing_in("98");
        let mut elsewhere = item.clone();
        elsewhere.repo_path = "/elsewhere".to_owned();
        elsewhere.checks = failing_in("99");
        crate::autopilot::prefetch_ci_failures(
            agents,
            fake.hub.clone(),
            &[event(HubEventKind::PrCiFailed)],
            &[issue, elsewhere, item.clone()],
        );
        let mut tries = 0;
        let excerpt = loop {
            let found = fake
                .hub
                .find_item(&fake.repo, WorkKind::PullRequest, 5)
                .unwrap()
                .ci_failure_excerpt;
            if let Some(excerpt) = found {
                break excerpt;
            }
            tries += 1;
            assert!(tries < 600, "the log was never fetched: {:?}", fake.calls());
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert_eq!(excerpt, "error: boom");
        let runs = fake
            .calls()
            .into_iter()
            .filter(|call| call.starts_with("run view"))
            .count();
        assert_eq!(runs, 1);
        assert!(
            fake.calls()
                .contains(&"run view 42 --log-failed".to_owned()),
            "{:?}",
            fake.calls()
        );
    }

    #[test]
    fn a_wake_before_the_scheduler_starts_leaves_its_grace_in_place() {
        let fake = Fake::new("hub-scheduler-early-wake");
        fake.hub.wake_scheduler();
        let ticks = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let counted = Arc::clone(&ticks);
        fake.hub.start_scheduler(
            Arc::new(|| Duration::from_secs(600)),
            Arc::new(|| false),
            Arc::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                false
            }),
        );
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(ticks.load(Ordering::SeqCst), 0, "still in its grace");
        fake.hub.stop_scheduler();
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while fake.hub.scheduler.running.load(Ordering::SeqCst) {
            assert!(std::time::Instant::now() < deadline, "never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            ticks.load(Ordering::SeqCst),
            0,
            "stopped before it ever ticked"
        );
    }

    #[test]
    fn the_scheduler_syncs_a_selected_repository_when_woken_and_ends_when_stopped() {
        let fake = Fake::new("hub-scheduler");
        fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
        fake.answer("issues", &issues(&[1]), "", 0);
        fake.answer("prs", "[]", "", 0);
        lock(&fake.hub.inner).repos.push(MonitoredRepo {
            path: fake.repo.clone(),
            selected: true,
            added_at: 0,
        });
        let ticks = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let counted = Arc::clone(&ticks);
        fake.hub.start_scheduler(
            Arc::new(|| Duration::from_secs(600)),
            Arc::new(|| false),
            Arc::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                false
            }),
        );
        // Started twice, it runs once.
        fake.hub.start_scheduler(
            Arc::new(|| Duration::from_secs(600)),
            Arc::new(|| false),
            Arc::new(|| panic!("a second scheduler")),
        );

        // Woken, it skips its start-up grace and syncs the due repository.
        fake.hub.wake_scheduler();
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while fake.hub.find_item(&fake.repo, WorkKind::Issue, 1).is_none()
            || ticks.load(Ordering::SeqCst) == 0
        {
            assert!(std::time::Instant::now() < deadline, "{:?}", fake.calls());
            std::thread::sleep(Duration::from_millis(20));
        }

        fake.hub.stop_scheduler();
        while fake.hub.scheduler.running.load(Ordering::SeqCst) {
            assert!(
                std::time::Instant::now() < deadline,
                "the scheduler never ended"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
