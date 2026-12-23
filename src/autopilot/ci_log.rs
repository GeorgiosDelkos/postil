//! The log of a pull request's failed CI run: fetched before a fix launches, cut to its tail,
//! and kept on the pull request in the Hub.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::Path;
use std::sync::{Condvar, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use crate::agents::{self, Scanner};
use crate::github;
use crate::hub::{HubEvent, HubEventKind, HubItem, HubManager};
use crate::lane::WorkKind;
use crate::sync::lock;

pub(super) const MAX_CI_EXCERPT_LINES: usize = 40;
pub(super) const MAX_CI_EXCERPT_BYTES: usize = 2400;

/// The failed GitHub Actions log tail kept for `item` at its head, on the item or in the Hub's
/// snapshot; asks nothing of GitHub. A CI fix launches with this, as the launch holds
/// Autopilot's lock, which closing the window waits on.
pub(crate) fn cached_ci_failure_excerpt(hub: &HubManager, item: &HubItem) -> Option<String> {
    item.ci_failure_excerpt
        .clone()
        .or_else(|| excerpt_in_hub(hub, &item.repo_path, item.number, item.head_oid.as_deref()))
}

/// The excerpt the Hub's snapshot holds for pull request `number` while it is at `head`.
fn excerpt_in_hub(
    hub: &HubManager,
    repo_path: &str,
    number: u64,
    head: Option<&str>,
) -> Option<String> {
    hub.find_item(repo_path, WorkKind::PullRequest, number)
        .filter(|item| item.head_oid.as_deref() == head)
        .and_then(|item| item.ci_failure_excerpt)
}

/// Fetches and caches the failed GitHub Actions log tail for `item` if none is kept
/// ([`cached_ci_failure_excerpt`]), waiting for `gh` (and for the same fetch under way). Run
/// before Autopilot's lock is taken, so a CI fix launches with the log on the first
/// `PrCiFailed` transition, and closing the window never waits for `gh`.
pub(crate) fn fetch_ci_failure_excerpt_sync(
    agents: &Scanner,
    hub: &HubManager,
    item: &HubItem,
) -> Option<String> {
    if let Some(kept) = cached_ci_failure_excerpt(hub, item) {
        return Some(kept);
    }

    let target = CiTarget::of(item)?;
    let search_path = agents.wait();
    let gh = agents::find_program("gh", &search_path)?;

    target.fetch_and_cache(&gh, &search_path, hub)
}

/// Spawns a background worker to pre-fetch the failed GitHub Actions log tail for any newly
/// failing PR that doesn't already have a cached excerpt for its current `head_oid`.
pub(crate) fn prefetch_ci_failures(
    agents: Scanner,
    hub: HubManager,
    events: &[HubEvent],
    items: &[HubItem],
) {
    let targets: Vec<CiTarget> = events
        .iter()
        .filter(|ev| ev.event_kind == HubEventKind::PrCiFailed)
        .filter_map(|ev| {
            let item = items.iter().find(|i| {
                i.kind == WorkKind::PullRequest
                    && i.number == ev.number
                    && i.repo_path == ev.repo_path
            })?;
            if item.ci_failure_excerpt.is_some() {
                return None;
            }
            CiTarget::of(item)
        })
        .collect();

    if targets.is_empty() {
        return;
    }

    drop(
        std::thread::Builder::new()
            .name("hub-ci-prefetch".to_owned())
            .spawn(move || {
                let search_path = agents.wait();
                let Some(gh) = agents::find_program("gh", &search_path) else {
                    return;
                };
                for target in targets {
                    target.fetch_and_cache(&gh, &search_path, &hub);
                }
            }),
    );
}

/// Waiter count for [`CI_FETCHES`], used by tests to synchronize without fixed sleeps.
#[cfg(test)]
pub(super) static CI_FETCH_WAITERS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// The failed-log fetches under way, by repository, pull request, head and run, and the
/// condition their ends signal.
static CI_FETCHES: LazyLock<(Mutex<HashSet<String>>, Condvar)> = LazyLock::new(Default::default);

/// A fetch under way, by its key in [`CI_FETCHES`]: dropped, it ends the fetch however it
/// ended, and wakes whoever waits for it.
struct Fetched(String);

impl Drop for Fetched {
    fn drop(&mut self) {
        let (fetching, done) = &*CI_FETCHES;
        lock(fetching).remove(&self.0);
        done.notify_all();
    }
}

/// How long a fetch waits for the same one under way: past `gh`'s own 45 s limit.
const CI_FETCH_PATIENCE: Duration = Duration::from_secs(50);

/// A failing pull request's CI run whose log explains the failure, at the head it ran on.
pub(super) struct CiTarget {
    pub(super) repo_path: String,
    pub(super) number: u64,
    pub(super) head_oid: String,
    pub(super) run_id: String,
}

impl CiTarget {
    /// `item`'s first failing check that links to a GitHub Actions run. `None` when `item` has
    /// no head, or no failing check is an Actions run (a third-party status, for one).
    fn of(item: &HubItem) -> Option<Self> {
        let run_id = item
            .checks
            .iter()
            .filter(|c| c.is_failing())
            .find_map(|c| github::extract_actions_run_id(&c.details_url))?;
        Some(Self {
            repo_path: item.repo_path.clone(),
            number: item.number,
            head_oid: item.head_oid.clone()?,
            run_id,
        })
    }

    /// Fetches the failed jobs' log, keeps its tail, and stores it on the pull request while
    /// that is still at the same head. `None` when `gh` fails or the log has no lines. A fetch
    /// of the same log under way (the prefetch, when a CI fix launches at once) is waited for
    /// and its excerpt taken, rather than the log downloaded twice.
    pub(super) fn fetch_and_cache(
        &self,
        gh: &Path,
        search_path: &OsStr,
        hub: &HubManager,
    ) -> Option<String> {
        let key = format!(
            "{}\0{}\0{}\0{}",
            self.repo_path, self.number, self.head_oid, self.run_id
        );

        let (fetching, done) = &*CI_FETCHES;
        {
            let mut under_way = lock(fetching);
            if under_way.contains(&key) {
                #[cfg(test)]
                CI_FETCH_WAITERS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);

                let (under_way, _) = done
                    .wait_timeout_while(under_way, CI_FETCH_PATIENCE, |under_way| {
                        under_way.contains(&key)
                    })
                    .unwrap_or_else(PoisonError::into_inner);

                #[cfg(test)]
                CI_FETCH_WAITERS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                drop(under_way);

                return excerpt_in_hub(hub, &self.repo_path, self.number, Some(&self.head_oid));
            }
            under_way.insert(key.clone());
        }

        let _fetched = Fetched(key);
        let raw = github::run_failed_log(gh, Path::new(&self.repo_path), search_path, &self.run_id)
            .ok()?;
        let excerpt = compact_ci_excerpt(&raw);
        if excerpt.is_empty() {
            return None;
        }

        hub.set_ci_failure_excerpt(
            &self.repo_path,
            self.number,
            &self.head_oid,
            excerpt.clone(),
        );

        Some(excerpt)
    }
}

pub(super) fn compact_ci_excerpt(raw: &str) -> String {
    let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail_start = lines.len().saturating_sub(MAX_CI_EXCERPT_LINES);
    let joined = lines[tail_start..].join("\n");
    if joined.len() <= MAX_CI_EXCERPT_BYTES {
        return joined;
    }

    // The mark that says the start was cut counts toward the limit too.
    let mark = "…\n";
    let start = joined.ceil_char_boundary(joined.len() - (MAX_CI_EXCERPT_BYTES - mark.len()));

    format!("{mark}{}", &joined[start..])
}
