//! Typed Hub change events (`HubEvent`) emitted when background GitHub syncs observe state
//! transitions across monitored repositories, persisted as a bounded ring buffer in
//! `<config dir>/hub-events.json`.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::files::{Stored, load_versioned, save_json_relaxed};
use crate::hub::{HubItem, Priority};
use crate::lane::WorkKind;

const EVENTS_VERSION: u32 = 1;
const MAX_EVENTS: usize = 200;

/// Specific state transition observed for a monitored issue or pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum HubEventKind {
    IssueOpened,
    IssueUpdated,
    IssueClosed,
    PrOpened,
    PrUpdated,
    PrReadyForReview,
    PrCiFailed,
    PrCiRecovered,
    PrConflicting,
    PrChangesRequested,
    PrApproved,
    PrClosedOrMerged,
}

impl HubEventKind {
    /// Whether this event warrants a high-signal notification by default.
    pub(crate) const fn is_high_signal(self, priority: Priority) -> bool {
        match self {
            Self::PrCiFailed | Self::PrChangesRequested | Self::PrConflicting => true,
            Self::IssueOpened | Self::PrOpened | Self::PrReadyForReview => {
                matches!(priority, Priority::P0 | Priority::P1)
            }
            Self::IssueUpdated
            | Self::IssueClosed
            | Self::PrUpdated
            | Self::PrCiRecovered
            | Self::PrApproved
            | Self::PrClosedOrMerged => false,
        }
    }

    /// Short human-readable label describing the transition.
    pub(crate) const fn summary(self) -> &'static str {
        match self {
            Self::IssueOpened => "New issue opened",
            Self::IssueUpdated => "Issue updated",
            Self::IssueClosed => "Issue closed",
            Self::PrOpened => "New pull request opened",
            Self::PrUpdated => "New commits pushed",
            Self::PrReadyForReview => "PR marked ready for review",
            Self::PrCiFailed => "CI checks failing",
            Self::PrCiRecovered => "CI checks recovered",
            Self::PrConflicting => "Merge conflict detected",
            Self::PrChangesRequested => "Changes requested on PR",
            Self::PrApproved => "PR approved",
            Self::PrClosedOrMerged => "PR closed or merged",
        }
    }
}

/// One persisted change event emitted by the Hub snapshot differ.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubEvent {
    pub(crate) id: String,
    pub(crate) timestamp: u64,
    pub(crate) repo_path: String,
    pub(crate) repo_name: String,
    pub(crate) kind: WorkKind,
    pub(crate) number: u64,
    pub(crate) title: String,
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) revision: String,
    pub(crate) priority: Priority,
    pub(crate) event_kind: HubEventKind,
    pub(crate) summary: String,
    #[serde(default)]
    pub(crate) read: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EventsFile {
    version: u32,
    events: Vec<HubEvent>,
}

/// Bounded in-memory + disk-persisted event feed.
#[derive(Debug, Default)]
pub(crate) struct EventStore {
    events: Vec<HubEvent>,
    newer_file: bool,
}

impl EventStore {
    /// Loads persisted events from `file` if present and compatible.
    pub(crate) fn load(file: &Path) -> Self {
        match load_versioned::<EventsFile>(file, EVENTS_VERSION) {
            Stored::Current(stored) => {
                let mut events = stored.events;
                if events.len() > MAX_EVENTS {
                    events.truncate(MAX_EVENTS);
                }
                Self {
                    events,
                    newer_file: false,
                }
            }
            Stored::Newer => Self {
                events: Vec::new(),
                newer_file: true,
            },
            Stored::Nothing => Self::default(),
        }
    }

    /// Prepends `new_events` (newest first) and trims to [`MAX_EVENTS`].
    pub(crate) fn push_many(&mut self, mut new_events: Vec<HubEvent>) {
        if new_events.is_empty() {
            return;
        }
        new_events.append(&mut self.events);
        if new_events.len() > MAX_EVENTS {
            new_events.truncate(MAX_EVENTS);
        }
        self.events = new_events;
    }

    /// Marks one event (by `id`) or all events (`None`) as read. Returns `true` if any changed.
    pub(crate) fn mark_read(&mut self, id: Option<&str>) -> bool {
        let mut changed = false;
        for ev in &mut self.events {
            if !ev.read && (id.is_none() || id == Some(ev.id.as_str())) {
                ev.read = true;
                changed = true;
            }
        }
        changed
    }

    /// Removes events belonging to a removed repository.
    pub(crate) fn retain_repo_removed(&mut self, raw: &str, canonical: &str) -> bool {
        let before = self.events.len();
        self.events
            .retain(|ev| ev.repo_path != raw && ev.repo_path != canonical);
        self.events.len() != before
    }

    pub(crate) fn all(&self) -> Vec<HubEvent> {
        self.events.clone()
    }

    pub(crate) fn unread_count(&self) -> usize {
        self.events.iter().filter(|ev| !ev.read).count()
    }

    pub(crate) fn save(&self, file: &Path) {
        if self.newer_file {
            return;
        }
        let stored = EventsFile {
            version: EVENTS_VERSION,
            events: self.events.clone(),
        };
        drop(save_json_relaxed(file, &stored));
    }
}

fn make_event(item: &HubItem, event_kind: HubEventKind, now: u64, seq: &mut u64) -> HubEvent {
    *seq = seq.saturating_add(1);
    HubEvent {
        id: format!("ev-{now}-{}", *seq),
        timestamp: now,
        repo_path: item.repo_path.clone(),
        repo_name: item.repo_name.clone(),
        kind: item.kind,
        number: item.number,
        title: item.title.clone(),
        url: item.url.clone(),
        revision: item.revision.clone(),
        priority: item.priority,
        event_kind,
        summary: event_kind.summary().to_owned(),
        read: false,
    }
}

fn diff_pr_transition(
    prev: &HubItem,
    next: &HubItem,
    now: u64,
    seq: &mut u64,
    out: &mut Vec<HubEvent>,
) {
    if prev.is_draft && !next.is_draft {
        out.push(make_event(next, HubEventKind::PrReadyForReview, now, seq));
    }
    let was_failing = prev.checks_state.as_deref() == Some("failing");
    let now_failing = next.checks_state.as_deref() == Some("failing");
    let now_passing = next.checks_state.as_deref() == Some("passing");
    if !was_failing && now_failing {
        out.push(make_event(next, HubEventKind::PrCiFailed, now, seq));
    } else if was_failing && now_passing {
        out.push(make_event(next, HubEventKind::PrCiRecovered, now, seq));
    }
    if prev.mergeable.as_deref() != Some("CONFLICTING")
        && next.mergeable.as_deref() == Some("CONFLICTING")
    {
        out.push(make_event(next, HubEventKind::PrConflicting, now, seq));
    }
    if prev.review_decision.as_deref() != Some("CHANGES_REQUESTED")
        && next.review_decision.as_deref() == Some("CHANGES_REQUESTED")
    {
        out.push(make_event(next, HubEventKind::PrChangesRequested, now, seq));
    } else if prev.review_decision.as_deref() != Some("APPROVED")
        && next.review_decision.as_deref() == Some("APPROVED")
    {
        out.push(make_event(next, HubEventKind::PrApproved, now, seq));
    }
    if prev.head_oid != next.head_oid && next.head_oid.is_some() {
        out.push(make_event(next, HubEventKind::PrUpdated, now, seq));
    }
}

/// Computes typed [`HubEvent`] transitions between a repository's previous snapshot and its new
/// snapshot. Callers should skip diffing on the very first cold sync of a newly added repository
/// so pre-existing issues and PRs do not trigger a burst of notifications.
pub(crate) fn diff_items(
    prev: &[HubItem],
    next: &[HubItem],
    now: u64,
    seq: &mut u64,
) -> Vec<HubEvent> {
    let prev_map: HashMap<(WorkKind, u64), &HubItem> =
        prev.iter().map(|i| ((i.kind, i.number), i)).collect();
    let next_map: HashMap<(WorkKind, u64), &HubItem> =
        next.iter().map(|i| ((i.kind, i.number), i)).collect();
    let mut out = Vec::new();

    for item in next {
        match prev_map.get(&(item.kind, item.number)) {
            None => {
                let kind = match item.kind {
                    WorkKind::Issue => HubEventKind::IssueOpened,
                    WorkKind::PullRequest => HubEventKind::PrOpened,
                };
                out.push(make_event(item, kind, now, seq));
            }
            Some(old) => match item.kind {
                WorkKind::PullRequest => diff_pr_transition(old, item, now, seq, &mut out),
                WorkKind::Issue => {
                    if old.revision != item.revision {
                        out.push(make_event(item, HubEventKind::IssueUpdated, now, seq));
                    }
                }
            },
        }
    }

    for old in prev {
        if !next_map.contains_key(&(old.kind, old.number)) {
            let kind = match old.kind {
                WorkKind::Issue => HubEventKind::IssueClosed,
                WorkKind::PullRequest => HubEventKind::PrClosedOrMerged,
            };
            out.push(make_event(old, kind, now, seq));
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::{GhIssue, GhPr};
    use crate::hub::{evaluate_issue, evaluate_pr};

    fn make_issue(number: u64, title: &str, updated_at: &str) -> HubItem {
        evaluate_issue(
            "/tmp/repo",
            "postil",
            GhIssue {
                number,
                title: title.to_owned(),
                body: String::new(),
                url: format!("https://github.com/org/repo/issues/{number}"),
                labels: Vec::new(),
                assignees: Vec::new(),
                author: "alice".to_owned(),
                created_at: "2026-11-28T10:00:00Z".to_owned(),
                updated_at: updated_at.to_owned(),
                comments_count: 0,
            },
            Vec::new(),
            &[],
        )
    }

    fn make_pr(number: u64, head_oid: &str) -> HubItem {
        evaluate_pr(
            "/tmp/repo",
            "postil",
            GhPr {
                number,
                title: format!("PR #{number}"),
                body: String::new(),
                url: format!("https://github.com/org/repo/pull/{number}"),
                labels: Vec::new(),
                assignees: Vec::new(),
                author: "bob".to_owned(),
                head_ref: "feat/x".to_owned(),
                head_oid: head_oid.to_owned(),
                base_ref: "main".to_owned(),
                is_draft: true,
                mergeable: "MERGEABLE".to_owned(),
                review_decision: String::new(),
                checks_state: "passing".to_owned(),
                checks: Vec::new(),
                additions: 10,
                deletions: 2,
                changed_files: 1,
                created_at: "2026-11-28T10:00:00Z".to_owned(),
                updated_at: "2026-11-28T10:00:00Z".to_owned(),
            },
            Vec::new(),
            &[],
        )
    }

    #[test]
    fn diff_detects_issue_open_update_and_close() {
        let mut seq = 0;
        let prev = vec![make_issue(1, "Old", "t1"), make_issue(2, "Gone", "t1")];
        let next = vec![make_issue(1, "Old", "t2"), make_issue(3, "New", "t2")];
        let events = diff_items(&prev, &next, 100, &mut seq);
        let kinds: Vec<(u64, HubEventKind)> =
            events.iter().map(|e| (e.number, e.event_kind)).collect();
        assert_eq!(
            kinds,
            vec![
                (1, HubEventKind::IssueUpdated),
                (3, HubEventKind::IssueOpened),
                (2, HubEventKind::IssueClosed),
            ]
        );
    }

    #[test]
    fn diff_detects_pr_transitions() {
        let mut seq = 0;
        let prev = vec![make_pr(10, "sha1")];
        let mut updated = make_pr(10, "sha2");
        updated.is_draft = false;
        updated.checks_state = Some("failing".to_owned());
        updated.mergeable = Some("CONFLICTING".to_owned());
        updated.review_decision = Some("CHANGES_REQUESTED".to_owned());

        let events = diff_items(&prev, &[updated], 200, &mut seq);
        let kinds: Vec<HubEventKind> = events.iter().map(|e| e.event_kind).collect();
        assert_eq!(
            kinds,
            vec![
                HubEventKind::PrReadyForReview,
                HubEventKind::PrCiFailed,
                HubEventKind::PrConflicting,
                HubEventKind::PrChangesRequested,
                HubEventKind::PrUpdated,
            ]
        );
    }

    #[test]
    fn event_store_marks_read_and_caps_ring_buffer() {
        let mut store = EventStore::default();
        let mut seq = 0;
        let item = make_issue(1, "Test", "t1");
        let batch: Vec<HubEvent> = (0..220)
            .map(|i| make_event(&item, HubEventKind::IssueOpened, i, &mut seq))
            .collect();
        store.push_many(batch);
        assert_eq!(store.all().len(), MAX_EVENTS);
        assert_eq!(store.unread_count(), MAX_EVENTS);

        let first_id = store.all()[0].id.clone();
        assert!(store.mark_read(Some(&first_id)));
        assert_eq!(store.unread_count(), MAX_EVENTS - 1);
        assert!(store.mark_read(None));
        assert_eq!(store.unread_count(), 0);
    }
}
