//! Following a pull request Postil just changed on GitHub: its checks are read every
//! [`FOLLOW_SECS`] until they end, where the next sync may be an hour away.

use super::{HubItem, HubManager, RepoSyncState, WorkKind, canonical_or_raw, pr_number_of_target};
use crate::sync::lock;

/// How often the repository of a followed pull request is synced.
pub(super) const FOLLOW_SECS: u64 = 15;

/// How long a pull request is followed at most: a repository with slower checks is synced at
/// its own interval from then on.
pub(super) const FOLLOW_FOR_SECS: u64 = 10 * 60;

/// How long after a change what GitHub says of the checks is not believed: it lists those the
/// change starts a moment later, and shows the skipped ones of a draft until then.
pub(super) const CHECKS_GRACE_SECS: u64 = 60;

/// A pull request Postil pushed to or marked ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Followed {
    pub(super) number: u64,
    /// When Postil changed it.
    pub(super) since: u64,
    /// The head the Hub held when Postil pushed another: the checks of an item still at it say
    /// nothing of the push. Not the pushed commit, which someone else may push past.
    pub(super) stale_head: Option<String>,
}

impl RepoSyncState {
    /// Whether the checks of pull request `item` are still to be told: Postil changed it, and
    /// no full fetch has landed since that shows what the change started.
    pub(super) fn is_settling(&self, item: &HubItem, now: u64) -> bool {
        self.followed.iter().any(|followed| {
            let stale_head = followed.stale_head.is_some() && followed.stale_head == item.head_oid;
            let told = self
                .last_full_fetch
                .is_some_and(|ts| ts >= followed.since + CHECKS_GRACE_SECS);
            item.kind == WorkKind::PullRequest
                && item.number == followed.number
                && followed.holds(now)
                && (stale_head || !told)
        })
    }

    /// The items as the page is shown them at `now`, each saying whether it is settling, and
    /// a pull request since when its head is known ([`HubItem::head_as_of`]).
    pub(super) fn shown_items(&self, now: u64) -> Vec<HubItem> {
        let shown = |item: &HubItem| {
            let settling = self.is_settling(item, now);
            let pull = item.kind == WorkKind::PullRequest;
            HubItem {
                settling,
                head_as_of: self.heads_read_at.filter(|_| pull && !settling),
                ..item.clone()
            }
        };
        self.items.iter().map(shown).collect()
    }

    /// Whether a followed pull request still waits on GitHub: for what the change started, for
    /// its checks to end, or for whether it can be merged.
    pub(super) fn is_following(&self, now: u64) -> bool {
        self.followed
            .iter()
            .filter(|followed| followed.holds(now))
            .any(|followed| {
                self.items
                    .iter()
                    .find(|item| {
                        item.kind == WorkKind::PullRequest && item.number == followed.number
                    })
                    .is_some_and(|item| {
                        self.is_settling(item, now)
                            || item.checks_state.as_deref() == Some("pending")
                            || item.mergeable.as_deref() == Some("UNKNOWN")
                    })
            })
    }

    /// The interval this repository is synced at, where the settings say `interval_secs`.
    pub(super) fn interval(&self, now: u64, interval_secs: u64) -> u64 {
        if self.is_following(now) {
            interval_secs.min(FOLLOW_SECS)
        } else {
            interval_secs
        }
    }
}

impl Followed {
    fn holds(&self, now: u64) -> bool {
        self.since <= now && now - self.since < FOLLOW_FOR_SECS
    }
}

impl HubManager {
    /// Follows the pull request of `repo_path` that `target` names (its URL or number), which
    /// Postil just changed on GitHub: `pushed` is the commit it pushed, if it did. Wakes the
    /// scheduler to read it, and tells the pages.
    pub(crate) fn follow_pr(&self, repo_path: &str, target: &str, pushed: Option<&str>) {
        self.follow(repo_path, target, pushed);
        (self.notify)();
    }

    /// [`Self::follow_pr`], for a caller that tells the pages itself.
    pub(super) fn follow(&self, repo_path: &str, target: &str, pushed: Option<&str>) {
        let canonical = canonical_or_raw(repo_path);
        let Some(number) = pr_number_of_target(target) else {
            return;
        };
        {
            let mut inner = lock(&self.inner);
            let Some(key) = inner.state_key(&canonical, repo_path).map(str::to_owned) else {
                return;
            };
            let selected = inner.repos.iter().any(|r| r.selected && r.path == key);
            let Some(state) = inner.by_path.get_mut(&key) else {
                return;
            };
            // One under way read GitHub before the change.
            state.full_fetch_wanted = true;

            // The scheduler syncs no other, so nothing would end the wait.
            if !selected {
                return;
            }

            let now = super::now_secs();
            let stale_head = pushed.and_then(|pushed| {
                state
                    .items
                    .iter()
                    .find(|item| item.kind == WorkKind::PullRequest && item.number == number)
                    .and_then(|item| item.head_oid.clone())
                    .filter(|head| head != pushed)
            });

            state
                .followed
                .retain(|followed| followed.number != number && followed.holds(now));
            state.followed.push(Followed {
                number,
                since: now,
                stale_head,
            });
        }
        self.wake_scheduler();
    }
}
