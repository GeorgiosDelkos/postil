//! Hub per-repo cache persistence, recall job collection, and sync state carry-over.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde::Serialize;

use super::events;
use super::{
    CACHE_VERSION, HUB_VERSION, HubFile, HubItem, MonitoredRepo, RepoCacheFile, SyncMarks,
    re_score_item,
};
use crate::analysis;
use crate::files::{Stored, load_versioned, save_json_relaxed};
use crate::lane::WorkKind;
use crate::memory::HubMemoryHit;
use crate::repo::Repo;
use crate::thread::PullState;

pub(super) enum SyncFetch {
    Stale,
    Unchanged,
    Updated {
        items: Vec<HubItem>,
        /// Where GitHub's lists were cut, as it gave them.
        cut: events::ListCut,
        etag: Option<String>,
        /// How the pull requests gone from GitHub's open list ended, by number
        /// ([`super::ended::settle_gone`]).
        ended: HashMap<u64, PullState>,
        /// When the full fetch started and landed, when it is another window's taken from the
        /// cache (`adopt_cache`) rather than made now.
        adopted: Option<(u64, u64)>,
    },
}

/// The labels GitHub gives every new repository. They say what kind of item it is, not what it is
/// about, and a word of them that a memory also holds (`bug`) makes a weak match a strong one:
/// seen 2026-12-17, two memories of other repositories in each prompt of an issue's pipeline.
const DEFAULT_LABELS: [&str; 9] = [
    "bug",
    "documentation",
    "duplicate",
    "enhancement",
    "good first issue",
    "help wanted",
    "invalid",
    "question",
    "wontfix",
];

/// What `hippius-mem` is asked for an item: its title, and its labels that name a subject.
pub(super) fn recall_query(title: &str, labels: &[String]) -> String {
    let subjects = labels.iter().filter(|label| {
        !DEFAULT_LABELS
            .iter()
            .any(|default| label.eq_ignore_ascii_case(default))
    });
    std::iter::once(title)
        .chain(subjects.map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `prev`, the item as last held, when its memories are those of revision `rev`.
fn recalled_before<'a>(prev: Option<&'a HubItem>, rev: &str) -> Option<&'a HubItem> {
    prev.filter(|p| p.revision == rev && (p.memories_checked || !p.memories.is_empty()))
}

/// What to ask team memory for: each of `items` whose memories `prev_by_key` does not hold at
/// its revision, with its query; the `limit` of highest priority when there are more.
pub(super) fn collect_recall_jobs(
    items: &[HubItem],
    prev_by_key: &HashMap<(WorkKind, u64), HubItem>,
    use_memory: bool,
    limit: usize,
) -> Vec<((WorkKind, u64), String)> {
    if !use_memory {
        return Vec::new();
    }

    let mut candidates: Vec<(u8, (WorkKind, u64), String)> = items
        .iter()
        .filter_map(|item| {
            let key = (item.kind, item.number);
            if recalled_before(prev_by_key.get(&key), &item.revision).is_some() {
                return None;
            }

            Some((
                item.priority_score,
                key,
                recall_query(&item.title, &item.labels),
            ))
        })
        .collect();
    if candidates.len() > limit {
        candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
        candidates.truncate(limit);
    }

    candidates
        .into_iter()
        .map(|(_, key, query)| (key, query))
        .collect()
}

pub(super) fn resolve_item_memories(
    use_memory: bool,
    prev: Option<&HubItem>,
    rev: &str,
    fresh: Option<&Vec<HubMemoryHit>>,
    checked_now: bool,
) -> (Vec<HubMemoryHit>, bool) {
    if !use_memory {
        return (Vec::new(), false);
    }
    if let Some(p) = recalled_before(prev, rev) {
        return (p.memories.clone(), true);
    }
    (fresh.cloned().unwrap_or_default(), checked_now)
}

#[derive(Default)]
pub(super) struct Reread {
    pub(super) added: Vec<String>,
    pub(super) events_to_save: Option<(Vec<events::HubEvent>, Vec<String>)>,
}

/// Carries forward per-item state written concurrently while a sync was in flight: CI failure
/// excerpts and pull request briefs at the same head, last settled checks, whether it merges, how
/// far its comments were read, and team-memory evaluations at the same revision. Indexed in O(N)
/// once across `prev`.
pub(super) fn carry_sync_state(prev: &[HubItem], items: &mut [HubItem], use_memory: bool) {
    if prev.is_empty() || items.is_empty() {
        return;
    }
    let prev_by_key: HashMap<(WorkKind, u64), &HubItem> = prev
        .iter()
        .map(|old| ((old.kind, old.number), old))
        .collect();
    for item in items.iter_mut() {
        let Some(&old) = prev_by_key.get(&(item.kind, item.number)) else {
            continue;
        };
        if item.kind == WorkKind::PullRequest {
            if item.ci_failure_excerpt.is_none()
                && old.head_oid.is_some()
                && old.head_oid == item.head_oid
            {
                item.ci_failure_excerpt.clone_from(&old.ci_failure_excerpt);
            }
            // Of the commit and the base it was read against: a new one of either has another diff.
            if item.brief.is_none()
                && old.head_oid == item.head_oid
                && old.base_ref == item.base_ref
            {
                item.brief.clone_from(&old.brief);
            }
            if item.settled_checks.is_none() {
                item.settled_checks.clone_from(&old.settled_checks);
            }
            if item.known_mergeable.is_none() {
                item.known_mergeable.clone_from(&old.known_mergeable);
            }
            item.talk = match item.talk.take() {
                Some(talk) => Some(talk.or_later(old.talk.as_ref())),
                None => old.talk.clone(),
            };
        }

        if use_memory
            && old.memories_checked
            && old.revision == item.revision
            && (!item.memories_checked || old.memories != item.memories)
        {
            let components = item.affected_components.clone();
            *item = re_score_item(item.clone(), old.memories.clone(), &components);
            item.memories_checked = true;
        }

        // Carry forward the latest background AI evaluation at the same revision so a GitHub sync
        // never wipes it before the next evaluation; when the item's revision changed (or a PR's
        // CI/conflict/draft/review status shifted), let fresh heuristic triage take effect.
        let pr_status_unchanged = item.kind != WorkKind::PullRequest
            || (old.checks_state == item.checks_state
                && old.mergeable == item.mergeable
                && old.is_draft == item.is_draft
                && old.review_decision == item.review_decision);
        if item.ai_evaluation.is_none()
            && pr_status_unchanged
            && let Some(eval) = &old.ai_evaluation
            && eval.issue_revision == item.revision
        {
            item.apply_ai_evaluation(eval.clone());
        }
    }
}

/// Keeps what the engineer said of each pull request of `items` (`own_review`), of the commit it is
/// at or of an earlier one, which the page tells apart: as GitHub had it, or as `prev` has it from
/// here where that is newer and GitHub was read (from `read_at` on) no later. After that GitHub has
/// it too, unless it was dismissed or replaced.
pub(super) fn keep_own_reviews(prev: &[HubItem], items: &mut [HubItem], read_at: u64) {
    let said: HashMap<u64, &super::OwnReview> = prev
        .iter()
        .filter(|old| old.kind == WorkKind::PullRequest)
        .filter_map(|old| Some((old.number, old.own_review.as_ref()?)))
        .collect();
    for item in items.iter_mut().filter(|i| i.kind == WorkKind::PullRequest) {
        let known = said.get(&item.number).copied().cloned();
        item.own_review = item
            .own_review
            .take()
            .into_iter()
            .chain(known.filter(|own| own.at >= read_at))
            .max_by_key(|own| own.at);
    }
}

/// Takes back the request for the engineer's review of each pull request of `items` they reviewed
/// from here (`reviewed`, with when) no earlier than GitHub was read, from `read_at` on: it listed
/// them as asked still. A later read tells itself, and that review is let go.
pub(super) fn end_requests(reviewed: &mut Vec<(u64, u64)>, items: &mut [HubItem], read_at: u64) {
    reviewed.retain(|&(_, at)| at >= read_at);
    for item in items.iter_mut().filter(|i| i.kind == WorkKind::PullRequest) {
        if reviewed.iter().any(|&(number, _)| number == item.number) {
            item.review_asked = item.review_asked.map(|_| false);
        }
    }
}

/// Has a pull request of `items` that is new since `prev`, a list cut at `cut`, read as not asked
/// of the engineer while GitHub was not read for it: a request the next read finds is news.
pub(super) fn await_requests(prev: &[HubItem], cut: &events::ListCut, items: &mut [HubItem]) {
    let known: HashSet<(WorkKind, u64)> = prev.iter().map(|i| (i.kind, i.number)).collect();
    for item in items.iter_mut().filter(|i| i.kind == WorkKind::PullRequest) {
        if !known.contains(&(item.kind, item.number)) && !cut.may_hide(item) {
            item.review_asked.get_or_insert(false);
        }
    }
}

pub(crate) fn canonical_or_raw(path: &str) -> String {
    std::fs::canonicalize(path)
        .ok()
        .and_then(|p| p.to_str().map(str::to_owned))
        .unwrap_or_else(|| trim_trailing_slashes(path).to_owned())
}

pub(super) fn trim_trailing_slashes(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() && !path.is_empty() {
        "/"
    } else {
        trimmed
    }
}

pub(super) fn repo_components(repo: &Repo) -> Vec<String> {
    analysis::node_labels(repo)
}

pub(super) fn load_monitored(file: &Path) -> (Vec<MonitoredRepo>, bool) {
    match load_versioned::<HubFile>(file, HUB_VERSION) {
        Stored::Current(hub) => (hub.repos, false),
        Stored::Newer => (Vec::new(), true),
        Stored::Nothing => (Vec::new(), false),
    }
}

/// Opens each of `repos` and reads its cache, a few at a time: each open runs `git`. One that
/// does not open is left out.
pub(super) fn open_with_caches(
    repos: &[MonitoredRepo],
) -> Vec<(String, Arc<Repo>, Option<RepoCacheFile>)> {
    let workers = std::thread::available_parallelism()
        .map_or(2, std::num::NonZeroUsize::get)
        .min(8)
        .min(repos.len());
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let next = &next;
                scope.spawn(move || {
                    let mut out = Vec::new();
                    while let Some(entry) = repos.get(next.fetch_add(1, Ordering::Relaxed)) {
                        if let Ok(repo) = Repo::open(Path::new(&entry.path)) {
                            let cached = load_repo_cache(&repo);
                            out.push((entry.path.clone(), Arc::new(repo), cached));
                        }
                    }
                    out
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap_or_default())
            .collect()
    })
}

pub(super) fn cache_path(repo: &Repo) -> PathBuf {
    repo.postil_dir().join("hub-cache.json")
}

pub(super) fn load_repo_cache(repo: &Repo) -> Option<RepoCacheFile> {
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
pub(super) fn save_repo_cache(repo: &Repo, synced_at: u64, items: &[HubItem], marks: SyncMarks) {
    /// [`RepoCacheFile`] as it is written, borrowing the items rather than copying every one
    /// (their bodies and checks) for each write.
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Borrowed<'a> {
        version: u32,
        synced_at: u64,
        items: &'a [HubItem],
        #[serde(skip_serializing_if = "Option::is_none")]
        events_etag: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        full_fetch_started_at: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        full_fetch_at: Option<u64>,
        list_cut: events::ListCut,
    }

    let path = cache_path(repo);
    let Ok(_held) = crate::files::lock(&path.with_extension("lock")) else {
        return;
    };

    if crate::files::is_newer_version(&path, CACHE_VERSION) {
        return;
    }

    let file = Borrowed {
        version: CACHE_VERSION,
        synced_at,
        items,
        events_etag: marks.events_etag,
        full_fetch_started_at: marks.full_fetch.map(|(started, _)| started),
        full_fetch_at: marks.full_fetch.map(|(_, landed)| landed),
        list_cut: marks.list_cut,
    };
    drop(save_json_relaxed(&path, &file));
}

/// How long a sync waits for another window's sync of the same repository to end
/// ([`hold_fetch`]): longer than one takes, lists and team memory included; past it, the
/// other is taken as stuck, and the sync goes on without the lock.
pub(super) const FETCH_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// Takes the lock beside `repo`'s cache that a window holds from asking GitHub to writing what
/// it read, so two windows do not fetch the same repository at once: the second waits, up to
/// `wait`, and then finds the first's fetch in the cache ([`super::adopt_cache`]).
/// `None` when the lock cannot be made or `wait` passes, and the sync goes on without it.
pub(super) fn hold_fetch(repo: &Repo, wait: std::time::Duration) -> Option<std::fs::File> {
    let path = repo.postil_dir().join("hub-fetch.lock");
    std::fs::create_dir_all(path.parent()?).ok()?;

    let file = std::fs::File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .ok()?;

    let deadline = std::time::Instant::now() + wait;

    loop {
        match file.try_lock() {
            Ok(()) => return Some(file),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(_) => return None,
        }
    }
}
