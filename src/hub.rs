//! Multi-repo Agentic Developer Hub: monitored repositories (`hub.json`), background GitHub
//! issue/PR sync, `hippius-mem` recall enrichment, and cached priority/lane triage.

pub(crate) mod events;

use std::collections::HashMap;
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
const CACHE_VERSION: u32 = 1;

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
    #[serde(default)]
    pub(crate) comments_count: usize,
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
    /// Active or most recent lane pipeline working on this item (populated dynamically on view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pipeline: Option<HubPipelineSummary>,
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
}

/// Callback invoked outside internal locks whenever a sync produces new [`HubEvent`]s.
pub(crate) type EventCallback = Arc<dyn Fn(&[HubEvent], &[HubItem]) + Send + Sync>;

#[derive(Debug, Default)]
struct SchedulerControl {
    running: AtomicBool,
    stop: AtomicBool,
    wake_lock: Mutex<()>,
    wake_cv: Condvar,
}

#[derive(Debug, Default)]
struct RepoSyncState {
    items: Vec<HubItem>,
    /// Issues created locally while a background sync was already in flight, merged when it lands.
    pending_created: Vec<HubItem>,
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
    events: EventStore,
    event_seq: u64,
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

impl HubManager {
    /// Creates a new Hub manager backed by `<config dir>/hub.json` when `file` is `Some`.
    pub(crate) fn new(
        file: Option<PathBuf>,
        agents: Scanner,
        memory: Memory,
        notify: Notify,
    ) -> Self {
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
                by_path.insert(
                    path,
                    RepoSyncState {
                        items: cached.items,
                        pending_created: Vec::new(),
                        syncing: false,
                        generation: 0,
                        last_synced: Some(cached.synced_at),
                        error: None,
                        has_synced_once: true,
                        consecutive_errors: 0,
                        next_retry_at: 0,
                        events_etag: cached.events_etag,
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
                events,
                event_seq: 0,
            })),
            on_events: Arc::new(Mutex::new(None)),
            scheduler: Arc::new(SchedulerControl::default()),
        }
    }

    /// Registers a listener invoked outside internal locks whenever a sync emits new events.
    pub(crate) fn set_event_listener(&self, listener: EventCallback) {
        *lock(&self.on_events) = Some(listener);
    }

    /// Starts the backend background sync scheduler (idempotent).
    /// Sleeps until the exact next due repo deadline (instead of polling every 15s) and invokes
    /// `on_tick` on each wake so deferred Autopilot items can drain as slots or quota free up.
    pub(crate) fn start_scheduler(
        &self,
        interval_fn: Arc<dyn Fn() -> Duration + Send + Sync>,
        use_memory_fn: Arc<dyn Fn() -> bool + Send + Sync>,
        on_tick: Arc<dyn Fn() + Send + Sync>,
    ) {
        if self.scheduler.running.swap(true, Ordering::SeqCst) {
            return;
        }
        self.scheduler.stop.store(false, Ordering::SeqCst);
        let manager = self.clone();
        let control = Arc::clone(&self.scheduler);
        let spawned = std::thread::Builder::new()
            .name("hub-scheduler".to_owned())
            .spawn(move || {
                // Brief initial grace period so app startup and login-shell PATH scan settle.
                let mut wait = Duration::from_secs(3);
                loop {
                    let guard = lock(&control.wake_lock);
                    if control.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    drop(control.wake_cv.wait_timeout(guard, wait));
                    if control.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let interval =
                        interval_fn().clamp(Duration::from_secs(30), Duration::from_secs(3600));
                    manager.sync_due(interval.as_secs(), use_memory_fn());
                    on_tick();
                    wait = manager.next_due_wait(interval.as_secs());
                }
                control.running.store(false, Ordering::SeqCst);
            });
        if spawned.is_err() {
            self.scheduler.running.store(false, Ordering::SeqCst);
        }
    }

    /// Computes the exact wait duration until the next selected repository becomes due for sync.
    pub(crate) fn next_due_wait(&self, interval_secs: u64) -> Duration {
        let now = now_secs();
        let inner = lock(&self.inner);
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
                Some(s) if s.next_retry_at > now => s.next_retry_at,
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

    /// Wakes the background scheduler immediately (e.g., on settings change or window focus).
    pub(crate) fn wake_scheduler(&self) {
        let _guard = lock(&self.scheduler.wake_lock);
        self.scheduler.wake_cv.notify_all();
    }

    /// Signals the background scheduler thread to exit cleanly.
    pub(crate) fn stop_scheduler(&self) {
        self.scheduler.stop.store(true, Ordering::SeqCst);
        let _guard = lock(&self.scheduler.wake_lock);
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
        let canonical = canonical_or_raw(repo_path);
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
            let Some(slot) = state.items.iter_mut().find(|i| {
                i.kind == WorkKind::PullRequest
                    && i.number == number
                    && i.head_oid.as_deref() == Some(head_oid)
            }) else {
                return;
            };
            slot.ci_failure_excerpt = Some(excerpt);
            (
                key,
                state.last_synced.unwrap_or_else(now_secs),
                state.items.clone(),
                state.events_etag.clone(),
            )
        };
        if let Ok(repo) = Repo::open(Path::new(&to_save.0)) {
            save_repo_cache(&repo, to_save.1, &to_save.2, to_save.3);
        }
        (self.notify)();
    }

    /// Syncs selected monitored repositories whose cache is older than `interval_secs` and whose
    /// backoff window has elapsed, using conditional `ETag` (`304 Not Modified`) checks to avoid
    /// unnecessary full issue/PR fetches.
    pub(crate) fn sync_due(&self, interval_secs: u64, use_memory: bool) {
        let now = now_secs();
        let due_paths: Vec<String> = {
            let inner = lock(&self.inner);
            let mut selected_due = Vec::new();
            for repo in &inner.repos {
                if !repo.selected || !Path::new(&repo.path).is_dir() {
                    continue;
                }
                let state = inner.by_path.get(&repo.path);
                if state.is_some_and(|s| s.syncing) {
                    continue;
                }
                if state.is_some_and(|s| s.next_retry_at > now) {
                    continue;
                }
                let stale = state
                    .and_then(|s| s.last_synced)
                    .is_none_or(|ts| now.saturating_sub(ts) >= interval_secs);
                if stale {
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
        if let Some(repo) = lock(&self.inner).repo_cache.get(path).cloned() {
            if repo.postil_dir().parent().is_some_and(Path::exists) {
                return Some(repo);
            }
            lock(&self.inner).repo_cache.remove(path);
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
        {
            let mut inner = lock(&self.inner);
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
                        has_synced_once: true,
                        consecutive_errors: 0,
                        next_retry_at: 0,
                        events_etag: cache.events_etag,
                    });
            }
            self.save_locked(&inner);
        }
        self.sync_repo(&canonical, use_memory);
        self.wake_scheduler();
        Ok(())
    }

    /// Removes `path` from the monitored list.
    pub(crate) fn remove_repo(&self, path: &str) {
        let canonical = canonical_or_raw(path);
        let mut inner = lock(&self.inner);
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
        self.save_locked(&inner);
    }

    /// Selects or unselects `path` for the active priority queue filter.
    pub(crate) fn set_selected(&self, path: &str, selected: bool) {
        let canonical = canonical_or_raw(path);
        let mut inner = lock(&self.inner);
        if let Some(repo) = inner
            .repos
            .iter_mut()
            .find(|r| r.path == path || r.path == canonical)
        {
            repo.selected = selected;
            self.save_locked(&inner);
        }
        drop(inner);
        if selected {
            self.wake_scheduler();
        }
    }

    /// Selects or unselects all monitored repositories.
    pub(crate) fn set_all_selected(&self, selected: bool) {
        let mut inner = lock(&self.inner);
        for repo in &mut inner.repos {
            repo.selected = selected;
        }
        self.save_locked(&inner);
        drop(inner);
        if selected {
            self.wake_scheduler();
        }
    }

    /// Triggers a forced background GitHub + `hippius-mem` sync for all monitored repositories,
    /// bounded to at most 4 concurrent worker threads so large repo lists never flood `gh` or OS.
    pub(crate) fn sync_all(&self, use_memory: bool) {
        let paths: Vec<String> = lock(&self.inner)
            .repos
            .iter()
            .map(|r| r.path.clone())
            .collect();
        self.sync_paths(paths, use_memory, true);
    }

    fn sync_paths(&self, paths: Vec<String>, use_memory: bool, force: bool) {
        const MAX_CONCURRENT_SYNCS: usize = 4;
        let jobs: Vec<(String, u64)> = {
            let mut inner = lock(&self.inner);
            let mut scheduled = Vec::new();
            for path in paths {
                if inner.by_path.get(&path).is_some_and(|e| e.syncing) {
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
                    while let Some((path, generation)) = lock(&worker_queue).pop_front() {
                        manager.run_sync(&path, generation, use_memory, force);
                    }
                });
            if spawned.is_ok() {
                spawned_count += 1;
            }
        }
        if spawned_count == 0 {
            while let Some((path, generation)) = lock(&queue).pop_front() {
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
        let generation = {
            let mut inner = lock(&self.inner);
            if inner.by_path.get(path).is_some_and(|e| e.syncing) {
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
        let memories = if use_memory {
            let query = format!("{} {}", existing.title, existing.labels.join(" "));
            self.memory.recall_for_hub_repo(&HubRecallRequest {
                repo_dir: repo.root(),
                repo_name: memory_repo.as_deref(),
                query: &query,
                limit: 4,
                wait_for_check: false,
            })
        } else {
            Vec::new()
        };
        let mut updated = re_score_item(existing, memories, &components);
        updated.memories_checked = use_memory && self.memory.is_ready();

        let to_save = {
            let mut inner = lock(&self.inner);
            inner.by_path.get_mut(&key_used).map(|state| {
                if let Some(slot) = state
                    .items
                    .iter_mut()
                    .find(|i| i.kind == kind && i.number == number)
                {
                    *slot = updated.clone();
                }
                (
                    state.last_synced.unwrap_or_else(now_secs),
                    state.items.clone(),
                    state.events_etag.clone(),
                )
            })
        };
        if let Some((ts, items_snapshot, etag)) = to_save {
            save_repo_cache(&repo, ts, &items_snapshot, etag);
        }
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
        let memories = if use_memory {
            let query = format!("{} {}", created.title, created.labels.join(" "));
            self.memory.recall_for_hub_repo(&HubRecallRequest {
                repo_dir: repo.root(),
                repo_name: memory_repo.as_deref(),
                query: &query,
                limit: 3,
                wait_for_check: false,
            })
        } else {
            Vec::new()
        };
        let mut item = evaluate_issue(&key_used, &repo_name, created, memories, &components);
        item.memories_checked = use_memory && self.memory.is_ready();

        let to_save = {
            let mut inner = lock(&self.inner);
            // Ensure the target repo is selected so the newly created issue is visible immediately.
            if let Some(entry) = inner.repos.iter_mut().find(|r| r.path == key_used)
                && !entry.selected
            {
                entry.selected = true;
                self.save_locked(&inner);
            }
            let state = inner.by_path.entry(key_used.clone()).or_default();
            state.items.retain(|existing| {
                !(existing.kind == WorkKind::Issue && existing.number == item.number)
            });
            state.items.push(item.clone());
            if state.syncing {
                state.pending_created.retain(|existing| {
                    !(existing.kind == WorkKind::Issue && existing.number == item.number)
                });
                state.pending_created.push(item.clone());
            }
            let ts = state.last_synced.unwrap_or_else(now_secs);
            state.last_synced = Some(ts);
            (ts, state.items.clone(), state.events_etag.clone())
        };
        save_repo_cache(&repo, to_save.0, &to_save.1, to_save.2);
        (self.notify)();
        Ok(item)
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

    /// Current view of all monitored repos and the priority-ranked queue for selected repos.
    pub(crate) fn view(&self) -> HubView {
        struct RepoSnapshot {
            entry: MonitoredRepo,
            syncing: bool,
            last_synced: Option<u64>,
            error: Option<String>,
            items: Vec<HubItem>,
        }
        let (gh_available, gh_scanning) = match self.agents.find_program("gh") {
            agents::ProgramLookup::Found(_) => (true, false),
            agents::ProgramLookup::Scanning => (false, true),
            agents::ProgramLookup::Missing => (false, false),
        };
        // Snapshot in-memory state under the lock, then perform git/fs checks unlocked.
        let snapshot: Vec<RepoSnapshot> = {
            let inner = lock(&self.inner);
            inner
                .repos
                .iter()
                .map(|entry| {
                    let sync = inner.by_path.get(&entry.path);
                    RepoSnapshot {
                        entry: entry.clone(),
                        syncing: sync.is_some_and(|s| s.syncing),
                        last_synced: sync.and_then(|s| s.last_synced),
                        error: sync.and_then(|s| s.error.clone()),
                        items: sync.map_or_else(Vec::new, |s| s.items.clone()),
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
            let open_issues = repo_items
                .iter()
                .filter(|i| i.kind == WorkKind::Issue)
                .count();
            let open_prs = repo_items
                .iter()
                .filter(|i| i.kind == WorkKind::PullRequest)
                .count();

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

            if entry.selected {
                items.extend(repo_items);
            }
        }

        // Sort highest priority score first, then P0..P3, then newest updated_at.
        items.sort_by(|a, b| {
            b.priority_score
                .cmp(&a.priority_score)
                .then_with(|| a.priority.cmp(&b.priority))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| b.number.cmp(&a.number))
        });

        let (events, unread_events) = {
            let inner = lock(&self.inner);
            (inner.events.all(), inner.events.unread_count())
        };

        HubView {
            repos,
            items,
            syncing: any_syncing,
            gh_available,
            gh_scanning,
            events,
            unread_events,
        }
    }

    fn run_sync(&self, path: &str, generation: u64, use_memory: bool, force: bool) {
        let result = self.fetch_repo_items(path, use_memory, force);
        let (cache_to_write, emitted_events, items_snapshot) = {
            let mut inner = lock(&self.inner);
            let Some(state) = inner.by_path.get_mut(path) else {
                return;
            };
            if state.generation != generation {
                return;
            }
            state.syncing = false;
            match result {
                Ok(SyncFetch::Unchanged) => {
                    state.last_synced = Some(now_secs());
                    state.error = None;
                    state.consecutive_errors = 0;
                    state.next_retry_at = 0;
                    (None, Vec::new(), Vec::new())
                }
                Ok(SyncFetch::Updated { mut items, etag }) => {
                    for created in std::mem::take(&mut state.pending_created) {
                        if !items
                            .iter()
                            .any(|i| i.kind == created.kind && i.number == created.number)
                        {
                            items.push(created);
                        }
                    }
                    let ts = now_secs();
                    let prev_items = std::mem::replace(&mut state.items, items.clone());
                    let had_synced = state.has_synced_once;
                    state.has_synced_once = true;
                    state.last_synced = Some(ts);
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
                    state.pending_created.clear();
                    state.error = Some(error);
                    state.consecutive_errors = state.consecutive_errors.saturating_add(1);
                    let shift = state.consecutive_errors.saturating_sub(1).min(3);
                    let backoff_secs = (120u64 << shift).min(900);
                    state.next_retry_at = now_secs().saturating_add(backoff_secs);
                    (None, Vec::new(), Vec::new())
                }
            }
        };
        if let Some((ts, items, etag)) = cache_to_write
            && let Ok(repo) = Repo::open(Path::new(path))
        {
            save_repo_cache(&repo, ts, &items, etag);
        }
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
        let (prev_by_key, prev_etag, had_synced) = {
            let inner = lock(&self.inner);
            let state = inner.by_path.get(path);
            let prev_map = state.map_or_default(|s| {
                s.items
                    .iter()
                    .map(|i| ((i.kind, i.number), i.clone()))
                    .collect::<HashMap<(WorkKind, u64), HubItem>>()
            });
            let etag = state.and_then(|s| s.events_etag.clone());
            let synced = state.is_some_and(|s| s.has_synced_once);
            (prev_map, etag, synced)
        };

        let new_etag = match github::check_repo_events_etag(
            &gh,
            repo.root(),
            &search_path,
            (!force && had_synced)
                .then_some(prev_etag.as_deref())
                .flatten(),
        ) {
            github::EtagCheck::Unchanged if !force && had_synced => {
                return Ok(SyncFetch::Unchanged);
            }
            github::EtagCheck::Changed(etag) => etag,
            github::EtagCheck::Unchanged => prev_etag,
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
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    let next_ref = &next;
                    scope.spawn(move || {
                        let mut out = Vec::new();
                        loop {
                            let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                            let Some((key, query)) = jobs.get(idx) else {
                                return out;
                            };
                            let hits = self.memory.recall_for_hub_repo(&HubRecallRequest {
                                repo_dir,
                                repo_name: memory_repo,
                                query,
                                limit: 3,
                                wait_for_check: true,
                            });
                            out.push((*key, hits));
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

    fn save_locked(&self, inner: &Inner) {
        if inner.newer_file {
            return;
        }
        let Some(file) = &self.file else { return };
        let stored = HubFile {
            version: HUB_VERSION,
            repos: inner.repos.clone(),
        };
        drop(save_json_relaxed(file, &stored));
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
        comments_count: issue.comments_count,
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
        comments_count: 0,
        head_ref: (!pr.head_ref.is_empty()).then_some(pr.head_ref),
        head_oid: (!pr.head_oid.is_empty()).then_some(pr.head_oid),
        base_ref: (!pr.base_ref.is_empty()).then_some(pr.base_ref),
        is_draft: pr.is_draft,
        mergeable: (!pr.mergeable.is_empty()).then_some(pr.mergeable),
        review_decision: (!pr.review_decision.is_empty()).then_some(pr.review_decision),
        checks_state: (!pr.checks_state.is_empty()).then_some(pr.checks_state),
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
        pipeline: None,
    };
    re_score_item(base, memories, components)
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

fn save_repo_cache(repo: &Repo, synced_at: u64, items: &[HubItem], events_etag: Option<String>) {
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

    fn sample_issue(number: u64, title: &str, labels: &[&str]) -> GhIssue {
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
            comments_count: 1,
        }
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
                findings: Vec::new(),
                memories: Vec::new(),
                implement_run_id: None,
                history_run_ids: Vec::new(),
                pr_review_submitted: None,
                writable_pr: false,
                owner_pid: Some(std::process::id()),
                created_at,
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
