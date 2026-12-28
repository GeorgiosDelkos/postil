//! Typed Hub change events (`HubEvent`) emitted when background GitHub syncs observe state
//! transitions across monitored repositories, persisted as a bounded ring buffer in
//! `<config dir>/hub-events.json`.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::files::{Stored, load_versioned_migrating, lock as lock_file, save_json_relaxed};
use crate::hub::talk::PullTalk;
use crate::hub::{HubItem, Priority};
use crate::lane::WorkKind;

/// Version 2 added the events of a run that waits for the engineer ([`HubEventKind::AgentWaits`],
/// [`HubEventKind::AgentStopped`]), version 3 that of an agent that ran a gated call unasked
/// ([`HubEventKind::AgentUnasked`]), version 4 that of a review asked of the engineer
/// ([`HubEventKind::PrReviewAsked`]), and version 5 that of comments
/// ([`HubEventKind::PrCommented`]): an older Postil cannot read an event kind it does
/// not know, and would set aside the whole file as unreadable and start a new one, so each
/// new kind raises the version, and an older Postil then leaves the file alone. A file of
/// version 1 to 4 has the same shape, with fewer kinds, and reads as it is.
const EVENTS_VERSION: u32 = 5;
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
    /// Someone asks the engineer for their review ([`HubItem::review_asked`]), the first time or
    /// again once a sync saw it answered. Of a draft it is told once it is ready.
    PrReviewAsked,
    PrCiFailed,
    PrCiRecovered,
    PrConflicting,
    PrChangesRequested,
    PrApproved,
    PrClosedOrMerged,
    /// Others wrote on the engineer's own pull request, or replied to them on another's
    /// ([`HubItem::talk`]): one event for all the comments a sync finds.
    PrCommented,
    /// An agent of a pipeline of the item asks the engineer: a permission request Postil left
    /// to them, or a question; or the pipeline itself waits, for its plan's approval or a
    /// decision. Raised by Postil, not by a sync (`HubManager::raise_for_engineer`).
    AgentWaits,
    /// That agent's stage was stopped as nobody answered it in time, or a stage failed.
    AgentStopped,
    /// An agent of a run ran a merge, a push, a GitHub write or a command that destroys work
    /// without asking Postil, where a gate of Postil's would have refused it
    /// (`run/events.rs`, `unasked_warning`). Raised by Postil, as [`Self::AgentWaits`] is.
    AgentUnasked,
}

impl HubEventKind {
    /// The event of an item of `kind` seen for the first time.
    const fn opened(kind: WorkKind) -> Self {
        match kind {
            WorkKind::Issue => Self::IssueOpened,
            WorkKind::PullRequest => Self::PrOpened,
        }
    }

    /// Whether this event warrants a high-signal notification by default.
    pub(crate) const fn is_high_signal(self, priority: Priority) -> bool {
        match self {
            // A run that waits for the engineer is urgent: nothing goes on until they answer.
            // A review asked of them by name is, too: someone waits for it.
            Self::PrReviewAsked
            | Self::PrCiFailed
            | Self::PrChangesRequested
            | Self::PrConflicting
            | Self::AgentWaits
            | Self::AgentStopped
            | Self::AgentUnasked => true,
            Self::IssueOpened | Self::PrOpened | Self::PrReadyForReview => {
                matches!(priority, Priority::P0 | Priority::P1)
            }
            Self::IssueUpdated
            | Self::IssueClosed
            | Self::PrUpdated
            | Self::PrCiRecovered
            | Self::PrApproved
            | Self::PrClosedOrMerged
            | Self::PrCommented => false,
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
            Self::PrReviewAsked => "Your review was asked for",
            Self::PrCiFailed => "CI checks failing",
            Self::PrCiRecovered => "CI checks recovered",
            Self::PrConflicting => "Merge conflict detected",
            Self::PrChangesRequested => "Changes requested on PR",
            Self::PrApproved => "PR approved",
            Self::PrClosedOrMerged => "PR closed or merged",
            Self::PrCommented => "New comments",
            Self::AgentWaits => "An agent waits for your answer",
            Self::AgentStopped => "Stopped: nobody answered its agent",
            Self::AgentUnasked => "An agent ran a gated action without asking",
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
        match load_events(file) {
            Stored::Current(stored) => {
                let mut events = stored.events;
                events.truncate(MAX_EVENTS);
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

    pub(crate) fn iter(&self) -> impl Iterator<Item = &HubEvent> {
        self.events.iter()
    }

    /// Prepends `new_events` (newest first) and trims to [`MAX_EVENTS`].
    pub(crate) fn push_many(&mut self, mut new_events: Vec<HubEvent>) {
        if new_events.is_empty() {
            return;
        }

        new_events.append(&mut self.events);
        new_events.truncate(MAX_EVENTS);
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

    /// The highest sequence number among the kept events' ids (`ev-<time>-<seq>`), 0 for none.
    pub(crate) fn highest_seq(&self) -> u64 {
        self.events
            .iter()
            .filter_map(|ev| ev.id.rsplit_once('-')?.1.parse::<u64>().ok())
            .max()
            .unwrap_or(0)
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

    pub(crate) fn snapshot(&self) -> Option<Vec<HubEvent>> {
        (!self.newer_file).then(|| self.events.clone())
    }

    #[cfg(test)]
    pub(crate) fn save(&self, file: &Path) {
        if let Some(events) = self.snapshot() {
            save_events_file(file, events, &[]);
        }
    }
}

/// Persists `events` to `file` under a cross-process lock, merging any unseen events written by
/// another Postil process (except those for `removed_repos`) and preserving read flags. Leaves a
/// newer Postil version's file untouched.
pub(crate) fn save_events_file(file: &Path, events: Vec<HubEvent>, removed_repos: &[String]) {
    let lock_path = file.with_extension("lock");
    let Ok(held) = lock_file(&lock_path) else {
        return;
    };

    let mut merged = events;
    match load_events(file) {
        Stored::Newer => {
            drop(held);

            return;
        }
        Stored::Current(on_disk) => {
            let mut by_id: HashMap<String, usize> = merged
                .iter()
                .enumerate()
                .map(|(i, ev)| (ev.id.clone(), i))
                .collect();
            for disk_ev in on_disk.events {
                if removed_repos.iter().any(|r| r == &disk_ev.repo_path) {
                    continue;
                }
                if let Some(&idx) = by_id.get(&disk_ev.id) {
                    merged[idx].read |= disk_ev.read;
                } else {
                    let idx = merged.len();
                    by_id.insert(disk_ev.id.clone(), idx);
                    merged.push(disk_ev);
                }
            }
        }
        Stored::Nothing => {}
    }

    merged.sort_by(|a, b| {
        let seq = |id: &str| id.rsplit_once('-').and_then(|(_, n)| n.parse::<u64>().ok());
        b.timestamp
            .cmp(&a.timestamp)
            .then_with(|| seq(&b.id).cmp(&seq(&a.id)))
            .then_with(|| b.id.cmp(&a.id))
    });
    merged.truncate(MAX_EVENTS);
    let stored = EventsFile {
        version: EVENTS_VERSION,
        events: merged,
    };
    drop(save_json_relaxed(file, &stored));
    drop(held);
}

/// The events in `file`: one of version 1 to 4 has the same shape, with fewer kinds.
fn load_events(file: &Path) -> Stored<EventsFile> {
    load_versioned_migrating(file, EVENTS_VERSION, |stored, raw| {
        matches!(stored, 1..=4)
            .then(|| serde_json::from_value::<EventsFile>(raw).ok())
            .flatten()
    })
}

/// The event `event_kind` of `item` at `now`, unread, with the next number of `seq` in its id.
pub(super) fn make_event(
    item: &HubItem,
    event_kind: HubEventKind,
    now: u64,
    seq: &mut u64,
) -> HubEvent {
    *seq = seq.saturating_add(1);
    HubEvent {
        id: format!("ev-{now}-{}-{}", std::process::id(), *seq),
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

/// The event `event_kind` of `item` as it stands, not a change a sync saw: said as `summary`,
/// already read (the engineer is told of nothing new), and kept in no feed.
pub(crate) fn standing_event(item: &HubItem, event_kind: HubEventKind, summary: &str) -> HubEvent {
    let now = crate::usage::now_secs();
    let mut seq = 0;
    let mut event = make_event(item, event_kind, now, &mut seq);
    event.id = format!("standing-{now}-{}-{}", std::process::id(), item.number);
    summary.clone_into(&mut event.summary);
    event.read = true;

    event
}

/// What `items` would raise had each just been opened, as a sync raises for one it sees for
/// the first time ([`diff_items`]): its opening, and a pull request's checks failing at the
/// commit it is at. Autopilot considers these when it is turned on, said as `summary`.
pub(crate) fn standing_events(items: &[HubItem], summary: &str) -> Vec<HubEvent> {
    let mut out = Vec::new();
    for item in items {
        out.push(standing_event(
            item,
            HubEventKind::opened(item.kind),
            summary,
        ));
        // Failing at the commit it is at, not at an older one a push since left behind (an
        // issue has no checks).
        if settled(item) == Some(("failing", item.head_oid.as_deref())) {
            out.push(standing_event(item, HubEventKind::PrCiFailed, summary));
        }
    }
    out
}

/// How `item`'s checks last settled, and at which head ([`HubItem::settled_checks`]).
fn settled(item: &HubItem) -> Option<(&str, Option<&str>)> {
    item.settled_checks
        .as_ref()
        .map(|checks| (checks.state.as_str(), checks.head_oid.as_deref()))
}

/// Whether someone waits for the engineer's review of `item`: of a draft nobody does yet, as the
/// page has it (`isReviewAsked`, ui/hub.js).
fn awaits_review(item: &HubItem) -> bool {
    item.review_asked == Some(true) && !item.is_draft
}

fn diff_pr_transition(
    prev: &HubItem,
    next: &HubItem,
    now: u64,
    seq: &mut u64,
    out: &mut Vec<HubEvent>,
) {
    // First, as a notification of several events says the first in words.
    if prev.review_asked.is_some() && !awaits_review(prev) && awaits_review(next) {
        out.push(make_event(next, HubEventKind::PrReviewAsked, now, seq));
    }
    if prev.is_draft && !next.is_draft {
        out.push(make_event(next, HubEventKind::PrReadyForReview, now, seq));
    }

    // Compared as the checks last settled: a run under way between two snapshots (a fix
    // pushed, pending, then passing) is not a state of its own. A head that fails after
    // another failed is a new failure, which a fix of the new head answers.
    match (settled(prev), settled(next)) {
        (before, Some(("failing", head))) if before != Some(("failing", head)) => {
            out.push(make_event(next, HubEventKind::PrCiFailed, now, seq));
        }
        (Some(("failing", _)), Some(("passing", _))) => {
            out.push(make_event(next, HubEventKind::PrCiRecovered, now, seq));
        }
        _ => {}
    }

    let became = |before: &Option<String>, after: &Option<String>, state: &str| {
        before.as_deref() != Some(state) && after.as_deref() == Some(state)
    };
    if became(&prev.known_mergeable, &next.known_mergeable, "CONFLICTING") {
        out.push(make_event(next, HubEventKind::PrConflicting, now, seq));
    }

    let (before, after) = (&prev.review_decision, &next.review_decision);
    let decided = [
        ("CHANGES_REQUESTED", HubEventKind::PrChangesRequested),
        ("APPROVED", HubEventKind::PrApproved),
    ]
    .into_iter()
    .find(|(state, _)| became(before, after, state));
    let verdict = decided.and_then(|(state, _)| {
        let talk = next.talk.as_ref()?;

        talk.verdict_since(prev.talk.as_ref(), state)
    });
    if let Some((_, kind)) = decided {
        let mut event = make_event(next, kind, now, seq);
        if let Some(verdict) = verdict {
            event.summary.clone_from(&verdict.says);
        }
        out.push(event);
    }

    if prev.head_oid != next.head_oid && next.head_oid.is_some() {
        out.push(make_event(next, HubEventKind::PrUpdated, now, seq));
    }

    // What the reviewer wrote is told with their decision.
    let says = match verdict {
        Some(verdict) => verdict.others.as_ref(),
        None => said_since(prev.talk.as_ref(), next),
    };
    push_commented(says, next, now, seq, out);
}

/// What the feed says of what others wrote on `item` since `before` was read, if they did.
fn said_since<'a>(before: Option<&PullTalk>, item: &'a HubItem) -> Option<&'a String> {
    let news = item.talk.as_ref()?.news_since(before)?;

    Some(&news.says)
}

/// Adds the event of the comments on `item` that `says` tells of, if any.
fn push_commented(
    says: Option<&String>,
    item: &HubItem,
    now: u64,
    seq: &mut u64,
    out: &mut Vec<HubEvent>,
) {
    if let Some(says) = says {
        let mut event = make_event(item, HubEventKind::PrCommented, now, seq);
        event.summary.clone_from(says);
        out.push(event);
    }
}

/// Per kind, the creation time of the oldest item of a list that `gh` cut at
/// [`crate::github::LIST_LIMIT`], or `None` for a list it gave whole. Taken from the lists as
/// GitHub gave them ([`Self::of`]) and kept beside the snapshot made of them: what is merged or
/// closed here leaves the snapshot, which by its length would then look whole.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ListCut {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    issues: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pulls: Option<String>,
}

impl ListCut {
    /// Where the lists of `fetched`, a full fetch with nothing added or taken out, were cut.
    pub(crate) fn of(fetched: &[HubItem]) -> Self {
        let oldest = |kind| {
            let listed = || fetched.iter().filter(move |item| item.kind == kind);
            (listed().count() > crate::github::LIST_LIMIT)
                .then(|| listed().map(|item| item.created_at.clone()).min())
                .flatten()
        };

        Self {
            issues: oldest(WorkKind::Issue),
            pulls: oldest(WorkKind::PullRequest),
        }
    }

    fn oldest(&self, kind: WorkKind) -> Option<&str> {
        match kind {
            WorkKind::Issue => self.issues.as_deref(),
            WorkKind::PullRequest => self.pulls.as_deref(),
        }
    }

    /// Whether the list of `kind` was given whole: what is not in it is not open.
    pub(crate) fn is_whole(&self, kind: WorkKind) -> bool {
        self.oldest(kind).is_none()
    }

    /// The kinds whose list was cut.
    pub(crate) fn cut_kinds(&self) -> Vec<WorkKind> {
        let mut kinds = vec![WorkKind::Issue, WorkKind::PullRequest];
        kinds.retain(|kind| !self.is_whole(*kind));

        kinds
    }

    /// Whether `item`, missing from the lists, may still be open past the end of a cut one, as
    /// it is no newer than its oldest: then its absence says nothing about it being closed.
    pub(crate) fn may_hide(&self, item: &HubItem) -> bool {
        self.oldest(item.kind)
            .is_some_and(|oldest| item.created_at.as_str() <= oldest)
    }
}

/// Computes typed [`HubEvent`] transitions between a repository's previous snapshot and its new
/// snapshot, each with where its lists were cut. Callers should skip diffing on the very first
/// cold sync of a newly added repository so pre-existing issues and PRs do not trigger a burst of
/// notifications.
pub(crate) fn diff_items(
    (prev, prev_cut): (&[HubItem], &ListCut),
    (next, next_cut): (&[HubItem], &ListCut),
    now: u64,
    seq: &mut u64,
) -> Vec<HubEvent> {
    let prev_map: HashMap<(WorkKind, u64), &HubItem> =
        prev.iter().map(|i| ((i.kind, i.number), i)).collect();
    let listed: HashSet<(WorkKind, u64)> = next.iter().map(|i| (i.kind, i.number)).collect();

    // A list as long as `gh` gives holds the newest only (`github::LIST_LIMIT`): an item older
    // than its oldest may be open past the end. One missing from such a list is not closed, and
    // one back in the next is not newly opened, unless it is newer than what that list held.
    let mut out = Vec::new();

    for item in next {
        match prev_map.get(&(item.kind, item.number)) {
            None if prev_cut.may_hide(item) => {}
            None => {
                if awaits_review(item) {
                    out.push(make_event(item, HubEventKind::PrReviewAsked, now, seq));
                }
                out.push(make_event(item, HubEventKind::opened(item.kind), now, seq));
                // Failed before it was first seen (between two syncs): no later snapshot can
                // tell it, as each would compare one failure with the same failure.
                if matches!(settled(item), Some(("failing", _))) {
                    out.push(make_event(item, HubEventKind::PrCiFailed, now, seq));
                }
                push_commented(said_since(None, item), item, now, seq, &mut out);
            }
            Some(old) => match item.kind {
                WorkKind::PullRequest => diff_pr_transition(old, item, now, seq, &mut out),
                WorkKind::Issue => {
                    // Ready again (#296): what blocked it closed, or its label came off. Said
                    // as an update, which Autopilot takes up as it does any, in words of its
                    // own, and once, though its text changed too.
                    if old.is_blocked() && !item.is_blocked() {
                        let mut ready = make_event(item, HubEventKind::IssueUpdated, now, seq);
                        ready.summary = super::blocked::ready_summary(old);
                        out.push(ready);
                    // One made here, not listed by `gh` until now, was built from what was
                    // sent: its revision differs from the list's without anything changing.
                    } else if old.revision != item.revision && !old.created_here {
                        out.push(make_event(item, HubEventKind::IssueUpdated, now, seq));
                    }
                }
            },
        }
    }

    for old in prev {
        if !listed.contains(&(old.kind, old.number)) && !next_cut.may_hide(old) {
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
pub(crate) mod tests {
    use super::*;
    use crate::github::{GhIssue, GhPr};
    use crate::hub::{evaluate_issue, evaluate_pr};

    /// [`super::diff_items`] of two snapshots that are each as GitHub gave them.
    pub(crate) fn diff_items(
        prev: &[HubItem],
        next: &[HubItem],
        now: u64,
        seq: &mut u64,
    ) -> Vec<HubEvent> {
        let (prev_cut, next_cut) = (ListCut::of(prev), ListCut::of(next));

        super::diff_items((prev, &prev_cut), (next, &next_cut), now, seq)
    }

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
            },
            Vec::new(),
            &[],
        )
    }

    pub(crate) fn make_pr(number: u64, head_oid: &str) -> HubItem {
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
                is_cross_repository: false,
                mergeable: "MERGEABLE".to_owned(),
                merge_state: String::new(),
                auto_merge: false,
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

    /// `item` with its checks `state` now, settled as a sync would record them: carried from
    /// `before` while they run.
    fn checks(mut item: HubItem, state: &str, before: Option<&HubItem>) -> HubItem {
        item.checks_state = Some(state.to_owned());
        item.settled_checks = crate::hub::SettledChecks::of(Some(state), item.head_oid.as_ref())
            .or_else(|| before.and_then(|b| b.settled_checks.clone()));
        item
    }

    /// A feed written before Postil raised events of its own (version 1), or before it raised
    /// one for an unasked call (version 2), a review asked (version 3) or comments (version 4),
    /// reads as it was, and is saved as version 5, which an older Postil leaves alone.
    #[test]
    fn an_older_feed_reads_and_is_saved_as_version_5() {
        let dir = crate::testing::TempDir::new("hub-events-v1");
        let file = dir.path().join("hub-events.json");
        let mut seq = 0;
        let mut event = make_event(
            &make_issue(1, "Old", "t1"),
            HubEventKind::IssueOpened,
            9,
            &mut seq,
        );
        event.read = true;
        for version in [1, 2, 3, 4] {
            let older = serde_json::json!({ "version": version, "events": [event] });
            std::fs::write(&file, older.to_string()).unwrap();

            let store = EventStore::load(&file);
            assert_eq!(store.all(), [event.clone()], "version {version}");
        }

        let unasked = make_event(
            &make_issue(1, "Old", "t1"),
            HubEventKind::AgentUnasked,
            10,
            &mut seq,
        );
        save_events_file(&file, vec![unasked.clone()], &[]);

        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["version"], 5);
        assert_eq!(saved["events"][0]["eventKind"], "agentUnasked");
        assert_eq!(EventStore::load(&file).all(), [unasked, event]);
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
        let mut updated = checks(updated, "failing", None);
        updated.known_mergeable = Some("CONFLICTING".to_owned());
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

    /// A review asked of the engineer is told once, and again when it is asked again.
    #[test]
    fn a_review_asked_of_the_engineer_is_urgent_and_told_once() {
        let of = |asked: Option<bool>, is_draft: bool| {
            let mut pr = make_pr(10, "sha1");
            pr.review_asked = asked;
            pr.is_draft = is_draft;

            [pr]
        };
        let pr = |asked: bool| of(Some(asked), false);
        let mut seq = 0;
        let mut kinds = |prev: &[HubItem], next: &[HubItem]| -> Vec<HubEventKind> {
            let events = diff_items(prev, next, 200, &mut seq);

            events.iter().map(|event| event.event_kind).collect()
        };
        let asked = HubEventKind::PrReviewAsked;
        assert_eq!(kinds(&pr(false), &pr(true)), [asked]);
        assert_eq!(kinds(&pr(true), &pr(true)), []);
        assert_eq!(
            kinds(&pr(true), &pr(false)),
            [],
            "reviewed, or asked no more"
        );
        assert_eq!(kinds(&[], &pr(true)), [asked, HubEventKind::PrOpened]);
        assert!(asked.is_high_signal(Priority::P3));

        // One found once GitHub is read for it at last may be an old one.
        assert_eq!(kinds(&of(None, false), &pr(true)), []);

        // A draft is not to be reviewed yet: told when it is ready.
        let draft = of(Some(true), true);
        assert_eq!(kinds(&of(Some(false), true), &draft), []);
        assert_eq!(kinds(&[], &draft), [HubEventKind::PrOpened]);
        assert_eq!(
            kinds(&draft, &pr(true)),
            [asked, HubEventKind::PrReadyForReview]
        );
    }

    /// GitHub works out again whether a pull request merges after each push to its base: one that
    /// conflicted before and after conflicts all along.
    #[test]
    fn a_conflict_told_again_after_github_checked_is_no_new_one() {
        let said = |answer: &str| {
            let mut pr = make_pr(10, "sha1");
            pr.mergeable = Some(answer.to_owned());
            pr.known_mergeable = (answer != "UNKNOWN").then(|| answer.to_owned());

            pr
        };
        let mut seq = 0;
        let before = vec![said("CONFLICTING")];
        let mut checking = vec![said("UNKNOWN")];
        crate::hub::cache::carry_sync_state(&before, &mut checking, false);
        assert_eq!(diff_items(&before, &checking, 200, &mut seq), []);
        assert_eq!(diff_items(&checking, &before, 200, &mut seq), []);

        let clear = vec![said("MERGEABLE")];
        assert_eq!(diff_items(&clear, &before, 200, &mut seq).len(), 1);
    }

    /// A list cut at `LIST_LIMIT` holds the newest: the oldest falling off it is not closed,
    /// and back on it is not opened; one newer than the list's oldest still is either.
    #[test]
    fn items_past_the_end_of_a_full_list_are_neither_closed_nor_opened() {
        let issue = |number: u64| {
            let mut item = make_issue(number, "t", "t1");
            item.created_at = format!("2026-11-28T{:02}:{:02}:00Z", number / 60, number % 60);
            item
        };

        // The length of a list `gh` cut: one past the limit, asked for to tell it from a whole one.
        let limit = crate::github::LIST_LIMIT as u64 + 1;
        let list = |numbers: &mut dyn Iterator<Item = u64>| numbers.map(issue).collect::<Vec<_>>();
        let kinds = |prev: &[HubItem], next: &[HubItem]| {
            let mut seq = 0;
            diff_items(prev, next, 1, &mut seq)
                .iter()
                .map(|e| (e.number, e.event_kind))
                .collect::<Vec<_>>()
        };

        let full = list(&mut (1..=limit));

        // #101 opened: #1, the oldest, falls past the end.
        let pushed = list(&mut (2..=limit + 1));
        assert_eq!(
            kinds(&full, &pushed),
            [(limit + 1, HubEventKind::IssueOpened)]
        );

        // #50 closed: #1 is back on the list, not opened; #50, newer than the oldest, closed.
        let closed = list(&mut (1..=limit + 1).filter(|n| *n != 50));
        assert_eq!(kinds(&pushed, &closed), [(50, HubEventKind::IssueClosed)]);

        // One of exactly the limit is whole: its oldest, gone, is closed.
        let whole = list(&mut (1..limit));
        assert_eq!(
            kinds(&whole, &list(&mut (2..limit))),
            [(1, HubEventKind::IssueClosed)]
        );

        // A list that is not full is whole: what is missing from it is closed.
        let short = list(&mut (3..=10));
        assert!(kinds(&short, &list(&mut (4..=10))).contains(&(3, HubEventKind::IssueClosed)));

        // What Autopilot's queue asks of a snapshot: #1 may be open past the end of the full
        // list it fell off, #50 missing from among newer ones may not, nor #3 from a short one.
        assert!(ListCut::of(&pushed).may_hide(&issue(1)));

        // An issue made here, listed by `gh` for the first time, was not updated.
        let mut made = issue(5);
        made.created_here = true;
        made.revision = String::new();
        assert_eq!(kinds(&[made], &[issue(5)]), []);
        assert!(!ListCut::of(&closed).may_hide(&issue(50)));
        assert!(!ListCut::of(&list(&mut (4..=10))).may_hide(&issue(3)));
    }

    /// CI's events compare the checks as they last settled: a run between two snapshots is
    /// not a state of its own, and a new head that fails is a new failure.
    #[test]
    fn ci_events_skip_a_run_under_way_and_count_a_new_head_s_failure() {
        let kinds = |prev: &HubItem, next: &HubItem| {
            let mut seq = 0;
            diff_items(
                std::slice::from_ref(prev),
                std::slice::from_ref(next),
                1,
                &mut seq,
            )
            .iter()
            .map(|e| e.event_kind)
            .filter(|k| matches!(k, HubEventKind::PrCiFailed | HubEventKind::PrCiRecovered))
            .collect::<Vec<_>>()
        };

        let failing = checks(make_pr(10, "sha1"), "failing", None);
        // A fix pushed: its checks run, then pass. Recovered, though no snapshot went from
        // failing straight to passing.
        let running = checks(make_pr(10, "sha2"), "pending", Some(&failing));
        assert_eq!(kinds(&failing, &running), []);

        let passed = checks(make_pr(10, "sha2"), "passing", Some(&running));
        assert_eq!(kinds(&running, &passed), [HubEventKind::PrCiRecovered]);

        // Pending, then failing again at the head that passed: a failure, once.
        let rerun = checks(make_pr(10, "sha2"), "pending", Some(&passed));
        let failed = checks(make_pr(10, "sha2"), "failing", Some(&rerun));
        assert_eq!(kinds(&rerun, &failed), [HubEventKind::PrCiFailed]);
        assert_eq!(kinds(&failed, &failed), []);

        // A new head that fails after the last one failed, its run unseen: a new failure.
        let next_head = checks(make_pr(10, "sha3"), "failing", Some(&failed));
        assert_eq!(kinds(&failed, &next_head), [HubEventKind::PrCiFailed]);

        // Checks never settled: nothing.
        let fresh = checks(make_pr(11, "sha1"), "pending", None);
        assert_eq!(kinds(&fresh, &fresh), []);

        // First seen already failing: opened, and failing.
        let mut seq = 0;
        let first_seen = checks(make_pr(12, "sha1"), "failing", None);
        let events: Vec<HubEventKind> = diff_items(&[], &[first_seen], 1, &mut seq)
            .iter()
            .map(|e| e.event_kind)
            .collect();
        assert_eq!(events, [HubEventKind::PrOpened, HubEventKind::PrCiFailed]);

        let mut seq = 0;
        let first_seen = checks(make_pr(12, "sha1"), "passing", None);
        assert_eq!(diff_items(&[], &[first_seen], 1, &mut seq).len(), 1);
    }

    #[test]
    fn the_highest_sequence_kept_is_read_from_the_ids() {
        let mut store = EventStore::default();
        assert_eq!(store.highest_seq(), 0);

        let mut seq = 40;
        store.push_many(diff_items(&[], &[make_issue(1, "a", "t")], 100, &mut seq));

        let mut seq = 7;
        store.push_many(diff_items(&[], &[make_issue(2, "b", "t")], 900, &mut seq));
        assert_eq!(store.highest_seq(), 41, "the highest, not the newest");

        // An id not in the form counts for nothing.
        for ev in &mut store.events {
            if ev.id.ends_with("-41") {
                ev.id.push_str("-x");
            }
        }

        assert_eq!(store.highest_seq(), 8);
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
