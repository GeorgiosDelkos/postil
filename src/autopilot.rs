//! Proactive Hub preparation (CI failure log pre-fetch, batched native macOS notifications) and
//! the guarded multi-repo Autopilot rule engine with revision deduplication, concurrency limits,
//! provider quota gating, and a persisted audit trail (`<config dir>/autopilot-history.json`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::agents::{self, Scanner};
use crate::files::{Stored, load_versioned, load_versioned_migrating, save_json_relaxed};
use crate::github;
use crate::hub::{self, HubEvent, HubEventKind, HubItem, HubManager, Priority};
use crate::lane::{Lane, WorkKind};
use crate::settings::{AutopilotSettings, NotificationLevel};
use crate::sync::lock;
use crate::usage::now_secs;

/// The count in each history entry's id, one for the process across managers (a test makes
/// several), so no two entries of one process share an id.
static ENTRY_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The history file's version, the only one read: a file of an older one reads as no history
/// and is replaced, and a newer one is left alone.
const HISTORY_VERSION: u32 = 3;

/// The most CI fixes Autopilot launches for one pull request. A fix pushes, and a push that
/// fails CI again is a new failure: without a limit, a fix that does not work would launch
/// another fix after every push, for as long as nobody looked.
pub(crate) const MAX_CI_FIXES: usize = 3;
const MAX_HISTORY_ENTRIES: usize = 200;
const MAX_PENDING_ENTRIES: usize = 16;
const MAX_CI_EXCERPT_LINES: usize = 40;
const MAX_CI_EXCERPT_BYTES: usize = 2400;

/// Autopilot rule that matched a [`HubEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AutopilotRule {
    ReviewPr,
    PlanIssue,
    FixFailingCi,
    ImplementEasyIssue,
}

/// Recorded outcome for an Autopilot evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AutopilotOutcome {
    Launched,
    DeferredQuota,
    DeferredConcurrency,
    /// A CI fix waiting until the signed-in `gh` user is known (offline, or not signed in
    /// yet): whether the pull request is theirs cannot be told before.
    DeferredUnknownUser,
    /// An issue's plan or implementation waiting for the issue's first evaluation, which
    /// says whether it repeats another open issue ([`evaluation_hold_is_over`]).
    DeferredEvaluation,
    /// A review waiting while a fix of its pull request's failing checks is queued or under
    /// way: the fix pushes a new commit, and that one is reviewed ([`review_waits`]).
    DeferredCiFix,
    /// A review waiting for the checks that just started at its pull request's commit, which
    /// may fail and call for a fix first ([`review_waits`]).
    DeferredChecks,
    /// A launch waiting while the worktrees' disk has less free than Postil keeps
    /// ([`crate::run::FLOOR`]): started, it would fail making its worktree (issue #368).
    DeferredDisk,
    SkippedDuplicate,
    SkippedActivePipeline,
    SkippedIgnoredLabel,
    SkippedNotMyPr,
    SkippedNotMyIssue,
    SkippedForkPr,
    /// Skipped because the item carries a label signaling a human decision is needed.
    SkippedNeedsDecision,
    /// Skipped because the PR has merge conflicts that require human resolution.
    SkippedConflictingPr,
    /// Skipped because the issue is blocked ([`HubItem::is_blocked`]): it is taken up once a
    /// sync finds it ready, which raises an update.
    SkippedBlocked,
    /// A deferred plan let go of before it launched: its item is gone or no longer calls for
    /// it, or its repository is no longer monitored.
    DroppedPending,
    /// The draft pull request of an issue Autopilot built was opened, once its pipeline
    /// completed.
    OpenedPullRequest,
    /// The fix of a pull request's failing checks was pushed to it, once its pipeline
    /// completed.
    PushedFix,
    /// A pipeline Autopilot launched completed, and its pull request was not opened or
    /// pushed to: the work waits for the engineer, and the detail says why.
    SkippedPullRequest,
    Failed,
}

impl AutopilotOutcome {
    /// Whether the plan waits in the pending queue for a slot or quota window.
    pub(crate) fn is_deferral(self) -> bool {
        matches!(
            self,
            Self::DeferredQuota
                | Self::DeferredConcurrency
                | Self::DeferredUnknownUser
                | Self::DeferredEvaluation
                | Self::DeferredCiFix
                | Self::DeferredChecks
                | Self::DeferredDisk
        )
    }

    /// Whether an entry with this outcome and a pipeline's id says how the step Autopilot
    /// takes when that pipeline completes ended ([`AutopilotManager::record_step`]).
    fn ends_a_step(self) -> bool {
        matches!(
            self,
            Self::OpenedPullRequest | Self::PushedFix | Self::SkippedPullRequest | Self::Failed
        )
    }
}

/// One persisted entry in the Autopilot activity & deduplication ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AutopilotEntry {
    pub(crate) id: String,
    pub(crate) timestamp: u64,
    pub(crate) repo_path: String,
    pub(crate) repo_name: String,
    pub(crate) kind: WorkKind,
    pub(crate) number: u64,
    pub(crate) title: String,
    pub(crate) revision: String,
    pub(crate) rule: AutopilotRule,
    pub(crate) outcome: AutopilotOutcome,
    pub(crate) detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pipeline_id: Option<String>,
}

impl AutopilotEntry {
    /// Whether it records `rule` for `item`'s issue or pull request, at any revision.
    fn is_of(&self, item: &HubItem, rule: AutopilotRule) -> bool {
        self.rule == rule
            && self.repo_path == item.repo_path
            && self.kind == item.kind
            && self.number == item.number
    }
}

/// What an entry is about: the issue or pull request, as it was when the entry was made.
#[derive(Debug, Clone)]
struct Subject {
    repo_path: String,
    repo_name: String,
    kind: WorkKind,
    number: u64,
    title: String,
    revision: String,
}

impl Subject {
    fn of_item(item: &HubItem) -> Self {
        Self {
            repo_path: item.repo_path.clone(),
            repo_name: item.repo_name.clone(),
            kind: item.kind,
            number: item.number,
            title: item.title.clone(),
            revision: item.revision.clone(),
        }
    }

    fn of_entry(entry: &AutopilotEntry) -> Self {
        Self {
            repo_path: entry.repo_path.clone(),
            repo_name: entry.repo_name.clone(),
            kind: entry.kind,
            number: entry.number,
            title: entry.title.clone(),
            revision: entry.revision.clone(),
        }
    }
}

/// Reply to `GET /api/autopilot` and `POST /api/autopilot/pause`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AutopilotView {
    pub(crate) enabled: bool,
    pub(crate) paused: bool,
    /// The pipelines with an agent at work, the engineer's own too: what the limit counts.
    /// One that waits at its Plan Gate is not among them.
    pub(crate) active_count: usize,
    /// The launches that wait in the queue.
    pub(crate) pending_count: usize,
    /// What each launch that waits in the queue is of and would do, oldest first.
    pub(crate) pending: Vec<PendingLaunchView>,
    /// The agents whose quota holds launches back now, by name: the sheet says why nothing
    /// starts, a hold Autopilot's catch-up records nowhere else (#346).
    pub(crate) quota_holds: Vec<QuotaHold>,
    /// Why launches are held for the disk now, when they are: the sheet says it, as a
    /// catch-up records it nowhere else (issue #368).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) disk_hold: Option<DiskHold>,
    /// What the catch-up of the rules turned on would launch next in each repository, while
    /// the disk holds it: a catch-up queues and records nothing, so the sheet says it here,
    /// for as long as the hold lasts (issue #381). Filled in by the site.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) catch_up_held: Vec<CatchUpHeld>,
    pub(crate) entries: Vec<AutopilotEntry>,
}

/// A launch Autopilot's catch-up holds for the disk: the item, and the rule that would launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CatchUpHeld {
    pub(crate) repo_path: String,
    pub(crate) repo_name: String,
    pub(crate) kind: WorkKind,
    pub(crate) number: u64,
    pub(crate) title: String,
    pub(crate) url: String,
    pub(crate) rule: AutopilotRule,
}

impl CatchUpHeld {
    /// The launch of `rule` on `item`.
    pub(crate) fn of(item: &HubItem, rule: AutopilotRule) -> Self {
        Self {
            repo_path: item.repo_path.clone(),
            repo_name: item.repo_name.clone(),
            kind: item.kind,
            number: item.number,
            title: item.title.clone(),
            url: item.url.clone(),
            rule,
        }
    }
}

/// Autopilot's launches held while the worktrees' disk has less free than Postil keeps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiskHold {
    /// The bytes free on the worktrees' volume.
    pub(crate) free: u64,
    /// The bytes Postil keeps free there.
    pub(crate) floor: u64,
    /// Why, in the page's words.
    pub(crate) detail: String,
    /// When a launch was last held back for it (Unix seconds).
    #[serde(skip)]
    pub(crate) seen_at: u64,
}

impl DiskHold {
    /// The hold for `free` bytes free, under `floor`.
    pub(crate) fn new(free: u64, floor: u64) -> Self {
        Self {
            free,
            floor,
            detail: format!(
                "{} GB is free on the worktrees' disk, under the {} GB Postil keeps free",
                free / 1_000_000_000,
                floor / 1_000_000_000
            ),
            seen_at: 0,
        }
    }
}

/// How long a quota hold is said after the last launch it held back: two retries of the
/// queue ([`crate::hub::PENDING_RETRY`]). A hold is checked again on each, and one no launch
/// asks about any more (its plan launched on another agent, or was let go) is not news.
const QUOTA_HOLD_SAYS_SECS: u64 = 60;

/// The disk hold the sheet says of `holds`, those seen lately: the one with the least free, as
/// repositories whose worktrees are on other volumes may each be held.
fn said_disk_hold(holds: &HashMap<String, DiskHold>, now: u64) -> Option<DiskHold> {
    holds
        .values()
        .filter(|hold| now.saturating_sub(hold.seen_at) <= QUOTA_HOLD_SAYS_SECS)
        .min_by_key(|hold| hold.free)
        .cloned()
}

/// An agent whose quota holds Autopilot's launches back.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QuotaHold {
    pub(crate) agent: String,
    /// Whether its quota is not known (never read, a failed check, or a reading too old to
    /// trust), rather than at the limit.
    pub(crate) unknown: bool,
    /// Why, in the page's words: the quota's use against the limit, or what its last check
    /// said.
    pub(crate) detail: String,
    /// When its quota is checked again, if a check failed (Unix seconds).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) retry_at: Option<u64>,
    /// When a launch was last held back for it (Unix seconds).
    #[serde(skip)]
    pub(crate) seen_at: u64,
}

/// A launch that waits in the queue, as the page lists it: its item as it was queued, the
/// rule that would launch, and why.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingLaunchView {
    pub(crate) repo_path: String,
    pub(crate) repo_name: String,
    pub(crate) kind: WorkKind,
    pub(crate) number: u64,
    pub(crate) title: String,
    pub(crate) url: String,
    pub(crate) rule: AutopilotRule,
    pub(crate) reason: String,
    pub(crate) queued_at: u64,
}

impl PendingLaunchView {
    fn of(pending: &PendingAutopilot) -> Self {
        let item = &pending.item;
        Self {
            repo_path: item.repo_path.clone(),
            repo_name: item.repo_name.clone(),
            kind: item.kind,
            number: item.number,
            title: item.title.clone(),
            url: item.url.clone(),
            rule: pending.plan.rule,
            reason: pending.plan.reason.clone(),
            queued_at: pending.waiting_since(now_secs()),
        }
    }
}

/// Deferred Autopilot plan waiting for a concurrency slot or quota window to free up.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingAutopilot {
    pub(crate) item: HubItem,
    pub(crate) plan: AutopilotPlan,
    /// The version of this entry across windows: a newer one replaces an older, and a removal
    /// stamped as late or later drops it ([`merge_pending_entry`], [`merge_tombstones`]).
    /// Moved on each time the plan is queued again, so not when it began to wait.
    #[serde(default)]
    pub(crate) queued_at: u64,
    /// When the plan was first queued (Unix seconds), kept while it is queued again on each
    /// retry: what the sheet says it waits since. 0 in a file from before, where `queued_at`
    /// stands in for it.
    #[serde(default)]
    pub(crate) since: u64,
}

impl PendingAutopilot {
    /// When the plan began to wait, never later than `now`: an entry from before `since` was
    /// kept has only its version to go by, which retries could move past the clock (#346).
    fn waiting_since(&self, now: u64) -> u64 {
        let since = if self.since > 0 {
            self.since
        } else {
            self.queued_at
        };
        since.min(now)
    }
}

/// Whether a deferred plan still applies to `now`, the Hub's current copy of its item, under
/// `settings`. Each rule goes by what planned it, not by the item's revision: a comment, a
/// label or a reaction moves the revision on, and no new event would plan the work again.
/// - A CI fix: the same commit, whose checks last settled failing (a rerun can pass with none;
///   one under way is not settled, and its failure on the same commit raises no new event).
/// - A review: the same commit, not turned back into a draft unless Postil opened it
///   (`opened_here`, [`reviews_pull_request`]). A new commit plans its own.
/// - An issue's plan or implementation: the rule still picks the issue (its label, priority),
///   and nothing blocks it since.
///
/// An item that gained a label from the ignore list is passed over, as a new event would be,
/// and so is one whose rule was turned off since.
pub(crate) fn pending_still_applies(
    pending: &PendingAutopilot,
    now: &HubItem,
    settings: &AutopilotSettings,
    opened_here: bool,
) -> bool {
    if ignored_label_match(now, &settings.ignore_labels).is_some() {
        return false;
    }
    let same_commit = now.head_oid.is_some() && now.head_oid == pending.item.head_oid;
    match pending.plan.rule {
        AutopilotRule::FixFailingCi => {
            settings.auto_fix_my_failing_ci
                && same_commit
                && !now.is_fork
                && hub::decision_label_match(&now.labels).is_none()
                && !is_conflicting_pr(now)
                && now.settled_checks.as_ref().is_some_and(|settled| {
                    settled.state == "failing" && settled.head_oid == now.head_oid
                })
        }
        AutopilotRule::ReviewPr => {
            settings.auto_review_prs
                && same_commit
                && reviews_pull_request(now, opened_here)
                && !now.is_fork
        }
        AutopilotRule::ImplementEasyIssue => {
            hub::decision_label_match(&now.labels).is_none()
                && matches_implement_label(now, settings).is_some()
                && !now.is_blocked()
        }
        AutopilotRule::PlanIssue => {
            settings.auto_plan_high_priority_issues
                && matches!(now.priority, Priority::P0 | Priority::P1)
                && !now.is_blocked()
        }
    }
}

/// The longest an issue's plan or implementation waits for the issue's evaluation: a few
/// times what one evaluation takes, as others may be queued before it. Past it the rule goes
/// ahead as it would with automatic triage off.
pub(crate) const EVALUATION_HOLD_SECS: u64 = 10 * 60;

/// Whether a plan that has waited for its issue's evaluation since `held_since` (`None`: it
/// has not waited yet) waits no longer at `now`.
pub(crate) fn evaluation_hold_is_over(held_since: Option<u64>, now: u64) -> bool {
    held_since.is_some_and(|since| now.saturating_sub(since) >= EVALUATION_HOLD_SECS)
}

/// The longest a review waits for the checks that just started at its pull request's commit:
/// past it the review goes ahead, as it would with the CI-fix rule off.
pub(crate) const CHECKS_HOLD_SECS: u64 = 15 * 60;

/// What a review waits for while the CI-fix rule is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReviewWaits {
    /// A fix of the pull request's failing checks, queued or under way.
    ForTheFix,
    /// The checks that just started at the pull request's commit.
    ForItsChecks,
}

/// What Autopilot knows beside `item` of whether its review should wait ([`review_waits`]).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ReviewContext {
    /// A fix of the pull request's failing checks is queued, or under way and may still push.
    pub(crate) fix_coming: bool,
    /// The Hub has not yet been told what the checks a change here started say.
    pub(crate) settling: bool,
    /// When the review first waited for the checks of this revision, if it did.
    pub(crate) held_since: Option<u64>,
    pub(crate) now: u64,
}

/// Whether a review of `item` waits, while the CI-fix rule is on: for a fix of its failing
/// checks that is queued or under way, as a review beside it would read the failing commit and
/// ask for changes the fix makes (the fix pushes a new commit, which is reviewed instead); or,
/// [`CHECKS_HOLD_SECS`] at most, for checks still starting or running at its commit, when the
/// rule would fix them (the signed-in user's pull request, not from a fork, not conflicting,
/// with no decision label nor one to ignore, or one whose author is not known yet), and not a
/// draft. `None` when the review goes ahead: no fix is coming, even if the checks fail (one
/// already ran, was refused, or the rule was turned on after the failure), and the checks have
/// settled or are a draft's. The limit on fixes is the caller's to check
/// ([`AutopilotManager::out_of_tries`]).
pub(crate) fn review_waits(
    item: &HubItem,
    settings: &AutopilotSettings,
    current_user: Option<&str>,
    context: ReviewContext,
) -> Option<ReviewWaits> {
    if !settings.auto_fix_my_failing_ci || item.kind != WorkKind::PullRequest {
        return None;
    }

    if context.fix_coming {
        return Some(ReviewWaits::ForTheFix);
    }

    // A draft's checks may never run (a repository's CI often skips drafts), and its review is
    // to be read before it is marked ready, which starts them: it does not wait for them.
    if item.is_draft {
        return None;
    }

    let starting = context.settling || item.checks_state.as_deref() == Some("pending");
    let held_over = context
        .held_since
        .is_some_and(|since| context.now.saturating_sub(since) >= CHECKS_HOLD_SECS);
    if !starting || held_over {
        return None;
    }

    let ignored = ignored_label_match(item, &settings.ignore_labels);

    match evaluate_ci_failed(item, ignored, current_user) {
        RuleMatch::Launch(_) | RuleMatch::Defer { .. } => Some(ReviewWaits::ForItsChecks),
        RuleMatch::Skip { .. } => None,
    }
}

/// Whose pull request an item is, for a CI fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Authorship {
    Mine,
    Theirs,
    /// The signed-in user is not known (offline, or not signed in yet): no answer either way.
    Unknown,
}

/// Whose pull request `item` is, with `current_user` the signed-in `gh` user if known.
pub(crate) fn authorship(item: &HubItem, current_user: Option<&str>) -> Authorship {
    match current_user {
        None => Authorship::Unknown,
        Some(me) if !me.is_empty() && item.author.eq_ignore_ascii_case(me) => Authorship::Mine,
        Some(_) => Authorship::Theirs,
    }
}

/// What is recorded of a CI fix not made, for a pull request someone else wrote.
pub(crate) fn not_my_pr(item: &HubItem) -> AutopilotRecord {
    AutopilotRecord {
        rule: AutopilotRule::FixFailingCi,
        outcome: AutopilotOutcome::SkippedNotMyPr,
        detail: format!("PR author `{}` is not current GitHub user", item.author),
        pipeline_id: None,
    }
}

/// What is recorded of an easy-issue auto-implement skipped because someone else opened the issue.
pub(crate) fn not_my_issue(item: &HubItem) -> AutopilotRecord {
    AutopilotRecord {
        rule: AutopilotRule::ImplementEasyIssue,
        outcome: AutopilotOutcome::SkippedNotMyIssue,
        detail: format!("Issue author `{}` is not current GitHub user", item.author),
        pipeline_id: None,
    }
}

/// Concrete pipeline launch planned by [`evaluate_event`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AutopilotPlan {
    pub(crate) rule: AutopilotRule,
    pub(crate) lane: Lane,
    pub(crate) writable_pr: bool,
    pub(crate) human_gate: bool,
    pub(crate) reason: String,
}

/// Result of matching a single [`HubEvent`] against [`AutopilotSettings`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RuleMatch {
    Launch(AutopilotPlan),
    /// To be queued as a deferral, and tried again ([`AutopilotOutcome::is_deferral`]).
    Defer {
        plan: AutopilotPlan,
        outcome: AutopilotOutcome,
        detail: String,
    },
    Skip {
        rule: AutopilotRule,
        outcome: AutopilotOutcome,
        detail: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HistoryFile {
    version: u32,
    entries: Vec<AutopilotEntry>,
}

/// The state file's version. Version 2 added `paused`: a build of version 1, which refuses a
/// field it does not know, leaves a file of 2 alone as newer, where it would otherwise set it
/// aside as unreadable and write over it, the pause and the queue with it. A file of 1 reads as
/// one of 2 that is not paused.
const STATE_VERSION: u32 = 2;
/// Hard ceiling on persisted launch-dedup keys so `autopilot-state.json` stays bounded while
/// outlasting the 200-entry UI history cap by an order of magnitude.
const MAX_LAUNCHED_KEYS: usize = 5_000;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LaunchedKey {
    repo_path: String,
    kind: WorkKind,
    number: u64,
    rule: AutopilotRule,
    revision: String,
}

impl LaunchedKey {
    fn of_item(item: &HubItem, rule: AutopilotRule) -> Self {
        Self {
            repo_path: item.repo_path.clone(),
            kind: item.kind,
            number: item.number,
            rule,
            revision: item.revision.clone(),
        }
    }

    fn of_entry(entry: &AutopilotEntry) -> Self {
        Self {
            repo_path: entry.repo_path.clone(),
            kind: entry.kind,
            number: entry.number,
            rule: entry.rule,
            revision: entry.revision.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CiFixCountKey {
    repo_path: String,
    kind: WorkKind,
    number: u64,
    rule: AutopilotRule,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CiFixCountEntry {
    key: CiFixCountKey,
    count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingTombstone {
    key: CiFixCountKey,
    at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AutopilotStateFile {
    version: u32,
    #[serde(default)]
    pending: Vec<PendingAutopilot>,
    #[serde(default)]
    removed_pending: Vec<PendingTombstone>,
    #[serde(default)]
    launched_keys: Vec<LaunchedKey>,
    #[serde(default)]
    launch_counts: Vec<CiFixCountEntry>,
    /// Paused from the Hub: no window launches anything until Resume, after a restart too.
    #[serde(default)]
    paused: bool,
}

fn state_file_for(history_file: &Path) -> PathBuf {
    history_file.with_file_name("autopilot-state.json")
}

#[derive(Debug)]
enum GhUserCache {
    /// The login found at this instant; asked again after [`GH_USER_KEPT`].
    Found(String, std::time::Instant),
    /// The lookup failed at this instant (offline, not signed in yet); retried after
    /// [`GH_USER_RETRY`].
    Unavailable(std::time::Instant),
}

/// How long a failed `gh` user lookup stands before it is tried again, so starting offline or
/// before `gh auth login` does not skip "my failing CI" until the app restarts.
const GH_USER_RETRY: std::time::Duration = std::time::Duration::from_mins(5);

/// How long a login found stands before `gh` is asked again: an engineer can sign in as
/// another account (`gh auth switch`) while Postil runs, and the CI fixes it pushes are for
/// that account's pull requests.
const GH_USER_KEPT: std::time::Duration = std::time::Duration::from_mins(30);

/// Details recorded for one Autopilot evaluation in [`AutopilotManager::record`].
pub(crate) struct AutopilotRecord {
    pub(crate) rule: AutopilotRule,
    pub(crate) outcome: AutopilotOutcome,
    pub(crate) detail: String,
    pub(crate) pipeline_id: Option<String>,
}

#[derive(Debug, Default)]
struct HistoryState {
    entries: Vec<AutopilotEntry>,
    pending: Vec<PendingAutopilot>,
    /// Keys drained or dropped locally (with removal timestamp) so cross-process merges
    /// propagate removals instead of resurrecting drained pending plans.
    removed_pending: HashMap<CiFixCountKey, u64>,
    /// Launch deduplication keys surviving `MAX_HISTORY_ENTRIES` eviction in the UI history.
    launched_keys: HashSet<LaunchedKey>,
    /// Order of insertion for capping `launched_keys` to [`MAX_LAUNCHED_KEYS`].
    launched_order: Vec<LaunchedKey>,
    /// Per-item launch counts surviving `MAX_HISTORY_ENTRIES` eviction.
    launch_counts: HashMap<CiFixCountKey, usize>,
    /// Insertion order for FIFO capping of `launch_counts` to [`MAX_LAUNCHED_KEYS`].
    launch_count_order: std::collections::VecDeque<CiFixCountKey>,
    newer_file: bool,
    state_newer_file: bool,
    /// The history file as this process last read or wrote it: one that differs holds
    /// another process's entries ([`AutopilotManager::merge_file`]).
    seen: Option<crate::repo::FileStamp>,
    state_seen: Option<crate::repo::FileStamp>,
    /// The login `gh` is signed in as, by host.
    gh_users: HashMap<String, GhUserCache>,
    /// Whether Autopilot is paused, as the state file last said or this process last set it.
    paused: bool,
    /// The agents whose quota holds launches back, by name: as this window's last quota
    /// check of a launch found them. Kept in memory only, as it holds only while checked.
    quota_holds: HashMap<String, QuotaHold>,
    /// The disk's holds on launches, by the repository whose launch was held, as this window's
    /// last look at a launch there found them; in memory only, as a quota hold is. By
    /// repository, as each has its worktrees' volume: room on one does not end another's hold.
    disk_holds: HashMap<String, DiskHold>,
}

/// Manages Autopilot's saved pause, deduplication ledger, and persisted audit trail.
#[derive(Clone)]
pub(crate) struct AutopilotManager {
    file: Option<PathBuf>,
    state_file: Option<PathBuf>,
    state: Arc<Mutex<HistoryState>>,
}

impl std::fmt::Debug for AutopilotManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AutopilotManager")
            .field("file", &self.file)
            .field("paused", &self.is_paused())
            .finish_non_exhaustive()
    }
}

impl AutopilotManager {
    pub(crate) fn new(file: Option<PathBuf>) -> Self {
        let state_file = file.as_deref().map(state_file_for);
        let seen = file.as_deref().and_then(crate::repo::FileStamp::at);
        let state_seen = state_file.as_deref().and_then(crate::repo::FileStamp::at);
        let (entries, newer_file) = file.as_deref().map_or((Vec::new(), false), load_history);
        let (persisted, state_newer_file) = state_file
            .as_deref()
            .map_or_else(|| (AutopilotStateFile::default(), false), load_state_file);
        let paused = persisted.paused;
        let mut history = HistoryState {
            entries,
            pending: persisted.pending,
            removed_pending: persisted
                .removed_pending
                .into_iter()
                .map(|t| (t.key, t.at))
                .collect(),
            launched_keys: HashSet::new(),
            launched_order: Vec::new(),
            launch_counts: HashMap::new(),
            launch_count_order: std::collections::VecDeque::new(),
            newer_file,
            state_newer_file,
            seen,
            state_seen,
            gh_users: HashMap::new(),
            paused,
            quota_holds: HashMap::new(),
            disk_holds: HashMap::new(),
        };
        for key in persisted.launched_keys {
            record_launched_key(&mut history, key);
        }

        for entry in persisted.launch_counts {
            record_launch_count(&mut history, entry.key, entry.count);
        }

        seed_dedup_from_entries(&mut history);

        Self {
            file,
            state_file,
            state: Arc::new(Mutex::new(history)),
        }
    }

    /// Whether Autopilot is paused, in this window or another: the state file is read in
    /// first when it changed.
    pub(crate) fn is_paused(&self) -> bool {
        let mut state = lock(&self.state);
        self.merge_state_file(&mut state);
        state.paused
    }

    /// Pauses or resumes Autopilot for every window, saved so it holds after a restart.
    pub(crate) fn set_paused(&self, paused: bool) {
        lock(&self.state).paused = paused;
        self.save_state_file(Some(paused));
    }

    /// True if `rule` has already launched for this exact `(repo, kind, number, revision)`, in
    /// this process or another: the file's entries are read in first when it changed.
    pub(crate) fn has_launched_revision(&self, item: &HubItem, rule: AutopilotRule) -> bool {
        let mut state = lock(&self.state);
        self.merge_file(&mut state);
        self.merge_state_file(&mut state);

        let key = LaunchedKey::of_item(item, rule);

        state.launched_keys.contains(&key)
            || state.entries.iter().any(|e| {
                e.outcome == AutopilotOutcome::Launched
                    && e.is_of(item, rule)
                    && e.revision == item.revision
            })
    }

    /// True if a review of pull request `item` already launched at the commit it is at, at any
    /// revision, in this process or another: marking a draft ready, or a comment, moves the
    /// revision on and leaves the code as it was reviewed.
    pub(crate) fn has_reviewed_head(&self, item: &HubItem) -> bool {
        self.launched_at_head(item, AutopilotRule::ReviewPr)
    }

    /// True if `rule` already launched for pull request `item` at the commit it is at, at any
    /// revision, in this process or another. A pull request's revision ends with its head
    /// commit (`updated_at:head_oid`, as the Hub's triage makes it).
    pub(crate) fn launched_at_head(&self, item: &HubItem, rule: AutopilotRule) -> bool {
        let Some(head) = item.head_oid.as_deref().filter(|head| !head.is_empty()) else {
            return false;
        };
        let at_head = |revision: &str| revision.rsplit_once(':').is_some_and(|(_, h)| h == head);
        let mut state = lock(&self.state);
        self.merge_file(&mut state);
        self.merge_state_file(&mut state);

        let key = LaunchedKey::of_item(item, rule);

        state.launched_keys.iter().any(|launched| {
            launched.repo_path == key.repo_path
                && launched.kind == key.kind
                && launched.number == key.number
                && launched.rule == rule
                && at_head(&launched.revision)
        }) || state.entries.iter().any(|e| {
            e.outcome == AutopilotOutcome::Launched && e.is_of(item, rule) && at_head(&e.revision)
        })
    }

    /// True if `rule` already recorded `outcome` for `item`, at any revision of it (of the
    /// commit it is at, for a pull request), in this process or another: a skip said once is
    /// not said again for a comment or a label.
    pub(crate) fn said_before(
        &self,
        item: &HubItem,
        rule: AutopilotRule,
        outcome: AutopilotOutcome,
    ) -> bool {
        let head = item.head_oid.as_deref().unwrap_or_default();
        let of_now = |revision: &str| {
            item.kind == WorkKind::Issue
                || revision.rsplit_once(':').is_some_and(|(_, h)| h == head)
        };

        let mut state = lock(&self.state);
        self.merge_file(&mut state);

        state
            .entries
            .iter()
            .any(|e| e.outcome == outcome && e.is_of(item, rule) && of_now(&e.revision))
    }

    /// True if `rule` already took `item` up at the revision it is at, in this process or
    /// another: the history holds an entry of it (launched, skipped, deferred, ...), a launch is
    /// kept, or a plan of it waits in the queue. Autopilot considering the item as it stands
    /// again then has nothing new to say of it.
    pub(crate) fn considered(&self, item: &HubItem, rule: AutopilotRule) -> bool {
        let mut state = lock(&self.state);
        self.merge_file(&mut state);
        self.merge_state_file(&mut state);

        state
            .launched_keys
            .contains(&LaunchedKey::of_item(item, rule))
            || state
                .entries
                .iter()
                .any(|e| e.is_of(item, rule) && e.revision == item.revision)
            || state.pending.iter().any(|p| {
                p.plan.rule == rule
                    && p.item.repo_path == item.repo_path
                    && p.item.kind == item.kind
                    && p.item.number == item.number
            })
    }

    /// When the history first recorded `outcome` for `rule` on `item` at the revision it is
    /// at, in this process or another; `None` when it never did.
    pub(crate) fn first_recorded(
        &self,
        item: &HubItem,
        rule: AutopilotRule,
        outcome: AutopilotOutcome,
    ) -> Option<u64> {
        let mut state = lock(&self.state);
        self.merge_file(&mut state);
        state
            .entries
            .iter()
            .filter(|e| e.outcome == outcome && e.is_of(item, rule) && e.revision == item.revision)
            .map(|e| e.timestamp)
            .min()
    }

    /// Moves every entry of the history `secs` back in time, as if it had been recorded then.
    #[cfg(test)]
    pub(crate) fn age_history(&self, secs: u64) {
        for entry in &mut lock(&self.state).entries {
            entry.timestamp = entry.timestamp.saturating_sub(secs);
        }
    }

    /// How many times `rule` launched for `item`'s pull request or issue, at any revision, in
    /// this process or another (surviving [`MAX_HISTORY_ENTRIES`] eviction in the audit trail).
    pub(crate) fn launches_for(&self, item: &HubItem, rule: AutopilotRule) -> usize {
        let mut state = lock(&self.state);
        self.merge_file(&mut state);
        self.merge_state_file(&mut state);

        let from_entries = state
            .entries
            .iter()
            .filter(|e| e.outcome == AutopilotOutcome::Launched && e.is_of(item, rule))
            .count();

        let count_key = CiFixCountKey {
            repo_path: item.repo_path.clone(),
            kind: item.kind,
            number: item.number,
            rule,
        };
        let from_state = state.launch_counts.get(&count_key).copied().unwrap_or(0);

        from_entries.max(from_state)
    }

    /// True when `rule` is a once-per-item issue rule (`PlanIssue` or `ImplementEasyIssue`) that
    /// has already launched for `item` at any revision, so later comments or edits on the same
    /// issue never re-plan or re-implement it.
    pub(crate) fn already_launched_for_item(&self, item: &HubItem, rule: AutopilotRule) -> bool {
        matches!(
            rule,
            AutopilotRule::PlanIssue | AutopilotRule::ImplementEasyIssue
        ) && self.launches_for(item, rule) >= 1
    }

    /// Why `rule` may not launch for `item` again, however new its revision: a pull request's
    /// CI fixes stop at [`MAX_CI_FIXES`].
    pub(crate) fn out_of_tries(&self, item: &HubItem, rule: AutopilotRule) -> Option<String> {
        (rule == AutopilotRule::FixFailingCi && self.launches_for(item, rule) >= MAX_CI_FIXES).then(
            || {
                format!(
                    "Skipped: Autopilot tried to fix CI on #{} {MAX_CI_FIXES} times already; it \
                     is yours to look at",
                    item.number
                )
            },
        )
    }

    /// Appends an entry (newest first), caps to [`MAX_HISTORY_ENTRIES`] (`cap_history`), and
    /// persists to disk.
    /// A deferral that repeats the latest entry for the same item, revision and rule is not
    /// recorded again: a plan retried on every scheduler tick would otherwise fill the capped
    /// history with copies and evict the `Launched` entries [`Self::has_launched_revision`]
    /// reads. Returns whether an entry was recorded: the history a page shows changed.
    pub(crate) fn record(&self, item: &HubItem, rec: AutopilotRecord) -> bool {
        self.append(&Subject::of_item(item), rec)
    }

    /// Records what came of the step Autopilot took when pipeline `pipeline_id` of the
    /// repository at `repo` completed, as an entry about the item the pipeline was launched
    /// for, which its `Launched` entry names. Returns whether an entry was recorded: none is
    /// for a pipeline the history holds no launch of (one the capped history let go).
    pub(crate) fn record_step(
        &self,
        repo: &Path,
        pipeline_id: &str,
        outcome: AutopilotOutcome,
        detail: String,
    ) -> bool {
        let launched = {
            let mut state = lock(&self.state);
            self.merge_file(&mut state);

            // A step's end is recorded once, whichever window or start tells it.
            let recorded = state.entries.iter().any(|entry| {
                entry.pipeline_id.as_deref() == Some(pipeline_id)
                    && entry.outcome.ends_a_step()
                    && same_repo(&entry.repo_path, repo)
            });
            if recorded {
                return false;
            }

            state
                .entries
                .iter()
                .find(|entry| {
                    entry.outcome == AutopilotOutcome::Launched
                        && entry.pipeline_id.as_deref() == Some(pipeline_id)
                        && same_repo(&entry.repo_path, repo)
                })
                .map(|entry| (Subject::of_entry(entry), entry.rule))
        };
        let Some((subject, rule)) = launched else {
            return false;
        };
        self.append(
            &subject,
            AutopilotRecord {
                rule,
                outcome,
                detail,
                pipeline_id: Some(pipeline_id.to_owned()),
            },
        )
    }

    /// Appends the entry `rec` makes about `item`, as [`Self::record`] says.
    fn append(&self, item: &Subject, rec: AutopilotRecord) -> bool {
        let now = now_secs();

        // The same deferral again records nothing (`repeats`).
        let newer_file = {
            let state = lock(&self.state);
            if repeats(&state, item, &rec) {
                return false;
            }
            state.newer_file
        };
        // The file's lock is waited for, and the file read, before `state` is locked, and the
        // file written after: a second Postil writing it, or a slow disk, would otherwise hold
        // every call on this manager (the page's view of it among them) for as long as it took.
        let disk = self.file.as_ref().filter(|_| !newer_file).map(|file| {
            // Another process (a second Postil) writes the file too: under its lock, what it
            // wrote since is read back in, so neither write drops the other's entries, and
            // its launches count here as already made.
            let held = crate::files::lock(&file.with_extension("lock"));
            (file, held, load_history(file))
        });

        let mut state = lock(&self.state);
        // What another process (another window, told of the same change) wrote since is read
        // in first: the deferral it recorded may be this one.
        let disk = disk.map(|(file, held, (on_disk, newer))| {
            if !newer {
                merge_entries(&mut state.entries, on_disk);
                seed_dedup_from_entries(&mut state);
            }
            (file, held, newer)
        });

        if repeats(&state, item, &rec) {
            return false;
        }

        let seq = ENTRY_SEQ.fetch_add(1, Ordering::Relaxed);
        let entry = AutopilotEntry {
            // The process's id too: two processes write one file, each counting from 1.
            id: format!("ap-{now}-{}-{seq}", std::process::id()),
            timestamp: now,
            repo_path: item.repo_path.clone(),
            repo_name: item.repo_name.clone(),
            kind: item.kind,
            number: item.number,
            title: item.title.clone(),
            revision: item.revision.clone(),
            rule: rec.rule,
            outcome: rec.outcome,
            detail: rec.detail,
            pipeline_id: rec.pipeline_id,
        };

        let was_launched = rec.outcome == AutopilotOutcome::Launched;
        if was_launched {
            record_launched_key(&mut state, LaunchedKey::of_entry(&entry));

            let count_key = CiFixCountKey {
                repo_path: entry.repo_path.clone(),
                kind: entry.kind,
                number: entry.number,
                rule: entry.rule,
            };
            let next_count = state
                .launch_counts
                .get(&count_key)
                .copied()
                .unwrap_or(0)
                .saturating_add(1);
            record_launch_count(&mut state, count_key, next_count);
        }

        state.entries.insert(0, entry);
        cap_history(&mut state.entries);
        if state.newer_file {
            drop(state);
            if was_launched {
                self.persist_state_file();
            }

            return true;
        }

        let Some((file, held, newer)) = disk else {
            drop(state);
            if was_launched {
                self.persist_state_file();
            }

            return true;
        };
        if newer {
            state.newer_file = true;
            drop(state);
            if was_launched {
                self.persist_state_file();
            }

            return true;
        }

        // Without the file's lock another process may be writing it, and a write from here
        // could put back what it had before: the entry is kept here, and written with the
        // next one that gets the lock.
        let Ok(held) = held else {
            drop(state);
            if was_launched {
                self.persist_state_file();
            }

            return true;
        };

        let stored = HistoryFile {
            version: HISTORY_VERSION,
            entries: state.entries.clone(),
        };
        drop(state);

        // Stamped as read only when written: another's write over a save that failed is
        // still to be read in (`merge_file`). Under the file's lock, nothing else wrote it
        // since.
        if save_json_relaxed(file, &stored).is_ok() {
            lock(&self.state).seen = crate::repo::FileStamp::at(file);
        }

        drop(held);
        if was_launched {
            self.persist_state_file();
        }

        true
    }

    /// Reads in the entries another process wrote to the history file since this one last
    /// read or wrote it, so its launches count here before this process writes anything.
    fn merge_file(&self, state: &mut HistoryState) {
        let Some(file) = &self.file else {
            return;
        };

        if state.newer_file {
            return;
        }

        let stamp = crate::repo::FileStamp::at(file);
        if stamp.is_none() || stamp == state.seen {
            return;
        }

        let (on_disk, newer) = load_history(file);
        if newer {
            state.newer_file = true;

            return;
        }

        merge_entries(&mut state.entries, on_disk);
        seed_dedup_from_entries(state);
        state.seen = stamp;
    }

    fn merge_state_file(&self, state: &mut HistoryState) {
        let Some(file) = &self.state_file else {
            return;
        };

        if state.state_newer_file {
            return;
        }

        let stamp = crate::repo::FileStamp::at(file);
        if stamp.is_none() || stamp == state.state_seen {
            return;
        }

        let on_disk = match load_state(file) {
            Stored::Current(on_disk) => {
                state.paused = on_disk.paused;
                on_disk
            }
            Stored::Newer => {
                state.state_newer_file = true;

                return;
            }
            Stored::Nothing => AutopilotStateFile::default(),
        };
        merge_tombstones(state, on_disk.removed_pending);
        for pending in on_disk.pending {
            merge_pending_entry(state, pending);
        }

        for key in on_disk.launched_keys {
            record_launched_key(state, key);
        }

        for entry in on_disk.launch_counts {
            record_launch_count(state, entry.key, entry.count);
        }

        state.state_seen = stamp;
    }

    fn persist_state_file(&self) {
        self.save_state_file(None);
    }

    /// Writes this process's state merged with the file's, under the file's lock. The pause is
    /// the file's, being saved by every change of it, unless `paused` sets it.
    fn save_state_file(&self, paused: Option<bool>) {
        let Some(file) = &self.state_file else {
            return;
        };

        if lock(&self.state).state_newer_file {
            return;
        }

        let Ok(_held) = crate::files::lock(&file.with_extension("lock")) else {
            return;
        };

        let stored = load_state(file);
        let mut state = lock(&self.state);
        let on_disk = match stored {
            Stored::Current(on_disk) => {
                state.paused = on_disk.paused;
                on_disk
            }
            Stored::Newer => {
                state.state_newer_file = true;

                return;
            }
            Stored::Nothing => AutopilotStateFile::default(),
        };

        if let Some(paused) = paused {
            state.paused = paused;
        }

        merge_tombstones(&mut state, on_disk.removed_pending);
        for pending in on_disk.pending {
            merge_pending_entry(&mut state, pending);
        }

        // Drop tombstones superseded by a newer queued entry for the same key so stale
        // tombstones do not linger on disk after a re-enqueue.
        let HistoryState {
            pending,
            removed_pending,
            ..
        } = &mut *state;
        for entry in pending.iter() {
            let key = pending_key(entry);
            if removed_pending
                .get(&key)
                .is_some_and(|&at| entry.queued_at > at)
            {
                removed_pending.remove(&key);
            }
        }

        for key in on_disk.launched_keys {
            record_launched_key(&mut state, key);
        }

        for entry in on_disk.launch_counts {
            record_launch_count(&mut state, entry.key, entry.count);
        }

        cap_tombstones(&mut state.removed_pending);

        let snapshot = AutopilotStateFile {
            version: STATE_VERSION,
            pending: state.pending.clone(),
            removed_pending: state
                .removed_pending
                .iter()
                .map(|(key, &at)| PendingTombstone {
                    key: key.clone(),
                    at,
                })
                .collect(),
            launched_keys: state.launched_order.clone(),
            launch_counts: state
                .launch_counts
                .iter()
                .map(|(key, &count)| CiFixCountEntry {
                    key: key.clone(),
                    count,
                })
                .collect(),
            paused: state.paused,
        };

        drop(state);
        if save_json_relaxed(file, &snapshot).is_ok() {
            let mut state = lock(&self.state);
            state.state_seen = crate::repo::FileStamp::at(file);
        }
    }

    /// Enqueues a deferred Autopilot plan (one per `(repo, kind, number, rule)`, bounded to
    /// [`MAX_PENDING_ENTRIES`]) so it retries once a slot or quota frees up, or once Autopilot
    /// is resumed if it was queued while paused. A plan for an item already waiting takes its
    /// place: an older revision would be dropped as stale when retried, and a pull request
    /// pushed to again and again would otherwise push every other plan out of the queue.
    ///
    /// Returns whether a plan pushed out to make room was recorded, which changes the history.
    pub(crate) fn enqueue_pending(&self, item: HubItem, plan: AutopilotPlan) -> bool {
        let mut state = lock(&self.state);
        self.merge_state_file(&mut state);

        let key = CiFixCountKey {
            repo_path: item.repo_path.clone(),
            kind: item.kind,
            number: item.number,
            rule: plan.rule,
        };
        let prev_tombstone = state.removed_pending.remove(&key).unwrap_or(0);
        let waiting = state.pending.iter_mut().find(|p| {
            p.plan.rule == plan.rule
                && p.item.repo_path == item.repo_path
                && p.item.kind == item.kind
                && p.item.number == item.number
        });
        if let Some(waiting) = waiting {
            let now = now_secs();
            let queued_at = now
                .max(prev_tombstone.saturating_add(1))
                .max(waiting.queued_at.saturating_add(1));
            *waiting = PendingAutopilot {
                item,
                plan,
                queued_at,
                since: waiting.waiting_since(now),
            };
            drop(state);
            self.persist_state_file();

            return false;
        }

        let dropped = (state.pending.len() >= MAX_PENDING_ENTRIES).then(|| state.pending.remove(0));
        if let Some(ref d) = dropped {
            state
                .removed_pending
                .insert(pending_key(d), d.queued_at.max(now_secs()));
        }

        let now = now_secs();
        let queued_at = now.max(prev_tombstone.saturating_add(1));
        state.pending.push(PendingAutopilot {
            item,
            plan,
            queued_at,
            since: now,
        });
        drop(state);
        self.persist_state_file();

        // Recorded, so the history does not end on a deferral that will never launch.
        dropped.is_some_and(|dropped| {
            self.record(
                &dropped.item,
                AutopilotRecord {
                    rule: dropped.plan.rule,
                    outcome: AutopilotOutcome::DroppedPending,
                    detail: format!(
                        "Dropped: {MAX_PENDING_ENTRIES} plans already waited, and this was the oldest"
                    ),
                    pipeline_id: None,
                },
            )
        })
    }

    /// How many deferred plans wait in the queue.
    pub(crate) fn pending_len(&self) -> usize {
        let mut state = lock(&self.state);
        self.merge_state_file(&mut state);
        state.pending.len()
    }

    /// Whether a plan of `rule` for `item`'s pull request or issue waits in the queue.
    pub(crate) fn is_pending(&self, item: &HubItem, rule: AutopilotRule) -> bool {
        let mut state = lock(&self.state);
        self.merge_state_file(&mut state);
        state.pending.iter().any(|p| {
            p.plan.rule == rule
                && p.item.repo_path == item.repo_path
                && p.item.kind == item.kind
                && p.item.number == item.number
        })
    }

    /// Whether any deferred plan waits in the queue.
    pub(crate) fn has_pending(&self) -> bool {
        let mut state = lock(&self.state);
        self.merge_state_file(&mut state);
        !state.pending.is_empty()
    }

    /// The repository and host of each queued plan that requires verifying the signed-in GitHub
    /// user (CI fixes and auto-implement issues), so `gh` can be asked before Autopilot's lock
    /// is taken.
    pub(crate) fn pending_authorship_hosts(&self, reviews_too: bool) -> Vec<(String, String)> {
        lock(&self.state)
            .pending
            .iter()
            .filter(|p| match p.plan.rule {
                AutopilotRule::FixFailingCi | AutopilotRule::ImplementEasyIssue => true,
                AutopilotRule::ReviewPr => reviews_too,
                AutopilotRule::PlanIssue => false,
            })
            .filter_map(|p| {
                let host = github::url_host(&p.item.url)?;
                Some((p.item.repo_path.clone(), host.to_owned()))
            })
            .collect()
    }

    /// Queued `FixFailingCi` items whose CI failure log excerpt is not yet cached, so
    /// `drain_pending_autopilot` can fetch them before taking `autopilot_lock`.
    pub(crate) fn pending_ci_items(&self) -> Vec<HubItem> {
        lock(&self.state)
            .pending
            .iter()
            .filter(|p| {
                p.plan.rule == AutopilotRule::FixFailingCi && p.item.ci_failure_excerpt.is_none()
            })
            .map(|p| p.item.clone())
            .collect()
    }

    /// The queued plans as they stand, left in the queue: a retry takes out only what it
    /// launched or let go ([`Self::settle_pending`]), so the queue, here and in the state file
    /// other windows read, never shows empty while the plans that still wait are retried
    /// (#346).
    pub(crate) fn pending_entries(&self) -> Vec<PendingAutopilot> {
        let mut state = lock(&self.state);
        self.merge_state_file(&mut state);
        state.pending.clone()
    }

    /// Takes `retried`, one of [`Self::pending_entries`], out of the queue once its retry
    /// launched it or let it go: unless it was queued again since, which moved its version
    /// on, as a plan that still waits is. Returns whether it was taken out.
    pub(crate) fn settle_pending(&self, retried: &PendingAutopilot) -> bool {
        let key = pending_key(retried);
        {
            let mut state = lock(&self.state);
            self.merge_state_file(&mut state);

            let Some(at) = state
                .pending
                .iter()
                .position(|p| pending_key(p) == key && p.queued_at == retried.queued_at)
            else {
                return false;
            };
            state.pending.remove(at);

            let removed = retried.queued_at.max(now_secs());
            let stamp = state.removed_pending.entry(key).or_insert(0);
            *stamp = (*stamp).max(removed);
        }

        self.persist_state_file();

        true
    }

    /// Drains all currently queued deferred plans so the caller can attempt to launch them.
    #[cfg(test)]
    pub(crate) fn take_pending(&self) -> Vec<PendingAutopilot> {
        let taken = {
            let mut state = lock(&self.state);
            self.merge_state_file(&mut state);

            let taken = std::mem::take(&mut state.pending);
            let now = now_secs();
            for p in &taken {
                state
                    .removed_pending
                    .insert(pending_key(p), p.queued_at.max(now));
            }

            taken
        };
        if !taken.is_empty() {
            self.persist_state_file();
        }
        taken
    }

    /// What `api/autopilot` says. The queue is read in from the state file first when it
    /// changed, so a launch another window queued, launched or dropped is listed as it stands.
    /// A quota hold is said only while Autopilot runs: off or paused, nothing is checked.
    pub(crate) fn view(&self, enabled: bool, active_count: usize) -> AutopilotView {
        let mut state = lock(&self.state);
        self.merge_state_file(&mut state);

        let now = now_secs();
        let mut quota_holds: Vec<QuotaHold> = if enabled && !state.paused {
            state
                .quota_holds
                .values()
                .filter(|hold| now.saturating_sub(hold.seen_at) <= QUOTA_HOLD_SAYS_SECS)
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        quota_holds.sort_by(|a, b| a.agent.cmp(&b.agent));

        let disk_hold = if enabled && !state.paused {
            said_disk_hold(&state.disk_holds, now)
        } else {
            None
        };

        AutopilotView {
            enabled,
            paused: state.paused,
            active_count,
            pending_count: state.pending.len(),
            pending: state.pending.iter().map(PendingLaunchView::of).collect(),
            quota_holds,
            disk_hold,
            catch_up_held: Vec::new(),
            entries: state.entries.clone(),
        }
    }

    /// Notes that a launch was held back for `holds`' agents' quotas, and that `fine`'s are
    /// no hold any more (a quota check that let a launch through). Returns whether what the
    /// sheet says of it changed: an agent held, let go, or held for another reason.
    pub(crate) fn note_quota_holds(&self, holds: Vec<QuotaHold>, fine: &[&str]) -> bool {
        let now = now_secs();
        let mut state = lock(&self.state);
        let mut changed = false;
        for name in fine {
            changed |= state.quota_holds.remove(*name).is_some();
        }

        for hold in holds {
            let said = state.quota_holds.get(&hold.agent).is_some_and(|was| {
                now.saturating_sub(was.seen_at) <= QUOTA_HOLD_SAYS_SECS
                    && was.unknown == hold.unknown
                    && was.detail == hold.detail
                    && was.retry_at == hold.retry_at
            });
            changed |= !said;
            state.quota_holds.insert(
                hold.agent.clone(),
                QuotaHold {
                    seen_at: now,
                    ..hold
                },
            );
        }

        changed
    }

    /// Notes that a launch in the repository at `repo` was held back for the disk (`Some`), or
    /// found room on it (`None`). Returns whether what the sheet says of it changed: held, let
    /// go, or held at another count of gigabytes.
    pub(crate) fn note_disk_hold(&self, repo: &str, hold: Option<DiskHold>) -> bool {
        let now = now_secs();
        let mut state = lock(&self.state);
        let before = said_disk_hold(&state.disk_holds, now);

        match hold {
            Some(hold) => {
                state.disk_holds.insert(
                    repo.to_owned(),
                    DiskHold {
                        seen_at: now,
                        ..hold
                    },
                );
            }
            None => {
                state.disk_holds.remove(repo);
            }
        }

        let after = said_disk_hold(&state.disk_holds, now);

        before.map(|hold| hold.detail) != after.map(|hold| hold.detail)
    }

    /// Sets what [`Self::cached_gh_user`] answers for `host`: `login`, or no user, found just
    /// now (so not asked again for [`GH_USER_RETRY`]).
    #[cfg(test)]
    pub(crate) fn set_gh_user(&self, host: &str, login: Option<&str>) {
        let cache = login.map_or_else(
            || GhUserCache::Unavailable(std::time::Instant::now()),
            |login| GhUserCache::Found(login.to_owned(), std::time::Instant::now()),
        );
        lock(&self.state).gh_users.insert(host.to_owned(), cache);
    }

    /// The login last found for `host`, however long ago, without asking `gh`: for a caller
    /// holding Autopilot's lock, which [`Self::cached_gh_user`] was called just before.
    pub(crate) fn known_gh_user(&self, host: &str) -> Option<String> {
        match lock(&self.state).gh_users.get(host) {
            Some(GhUserCache::Found(login, _)) => Some(login.clone()),
            Some(GhUserCache::Unavailable(_)) | None => None,
        }
    }

    /// Returns the login `gh` is signed in as on `host` (`gh api user`), asked once a host, again
    /// after [`GH_USER_KEPT`], and after [`GH_USER_RETRY`] if it could not be found: a GitHub
    /// Enterprise host has its own sign-in.
    pub(crate) fn cached_gh_user(
        &self,
        agents: &Scanner,
        repo_dir: &Path,
        host: &str,
    ) -> Option<String> {
        match lock(&self.state).gh_users.get(host) {
            Some(GhUserCache::Found(login, at)) if at.elapsed() < GH_USER_KEPT => {
                return Some(login.clone());
            }
            Some(GhUserCache::Unavailable(at)) if at.elapsed() < GH_USER_RETRY => return None,
            Some(GhUserCache::Found(..) | GhUserCache::Unavailable(_)) | None => {}
        }

        let search_path = agents.wait();
        let login = agents::find_program("gh", &search_path)
            .and_then(|gh| github::current_user(&gh, repo_dir, &search_path, host));
        let cache = match &login {
            Some(name) => GhUserCache::Found(name.clone(), std::time::Instant::now()),
            None => GhUserCache::Unavailable(std::time::Instant::now()),
        };
        lock(&self.state).gh_users.insert(host.to_owned(), cache);

        login
    }
}

/// Whether the review rule takes up pull request `item`: one ready for review, or a draft
/// Postil opened itself (`opened_here`), reviewed before the engineer marks it ready. A draft
/// opened elsewhere is its author's work in progress, and waits until it is marked ready.
pub(crate) fn reviews_pull_request(item: &HubItem, opened_here: bool) -> bool {
    item.kind == WorkKind::PullRequest && (!item.is_draft || opened_here)
}

/// Evaluates whether `event` on `item` matches any enabled rule in `settings`. `opened_here`
/// says whether Postil opened `item`, a pull request ([`reviews_pull_request`]).
pub(crate) fn evaluate_event(
    event: &HubEvent,
    item: &HubItem,
    settings: &AutopilotSettings,
    current_user: Option<&str>,
    opened_here: bool,
) -> Option<RuleMatch> {
    if !settings.enabled {
        return None;
    }
    let ignored = ignored_label_match(item, &settings.ignore_labels);

    match event.event_kind {
        HubEventKind::PrOpened | HubEventKind::PrReadyForReview | HubEventKind::PrUpdated
            if settings.auto_review_prs && reviews_pull_request(item, opened_here) =>
        {
            if let Some(label) = ignored {
                return Some(RuleMatch::Skip {
                    rule: AutopilotRule::ReviewPr,
                    outcome: AutopilotOutcome::SkippedIgnoredLabel,
                    detail: format!("Suppressed by label `{label}`"),
                });
            }

            if item.is_fork {
                return Some(RuleMatch::Skip {
                    rule: AutopilotRule::ReviewPr,
                    outcome: AutopilotOutcome::SkippedForkPr,
                    detail: format!(
                        "PR #{} comes from a fork — start review manually",
                        item.number
                    ),
                });
            }

            let lane = match item.recommended_lane {
                Lane::Easy => Lane::Easy,
                Lane::Middle | Lane::Hard | Lane::Custom => Lane::Middle,
            };
            Some(RuleMatch::Launch(AutopilotPlan {
                rule: AutopilotRule::ReviewPr,
                lane,
                writable_pr: false,
                human_gate: false,
                reason: review_reason(event, item.number),
            }))
        }
        HubEventKind::PrCiFailed
            if settings.auto_fix_my_failing_ci && item.kind == WorkKind::PullRequest =>
        {
            Some(evaluate_ci_failed(item, ignored, current_user))
        }
        HubEventKind::IssueOpened | HubEventKind::IssueUpdated if item.kind == WorkKind::Issue => {
            evaluate_issue_event(item, settings, ignored, current_user)
        }
        _ => None,
    }
}

/// Why the review rule took up pull request `number` on `event`, as the history says it. An
/// event said in words of its own, such as a catch-up's "Open when Autopilot was turned on",
/// follows the number rather than having " on PR #N" appended to it.
fn review_reason(event: &HubEvent, number: u64) -> String {
    if event.summary != event.event_kind.summary() {
        return format!("PR #{number}: {}", event.summary);
    }
    match event.event_kind {
        HubEventKind::PrOpened => format!("PR #{number} opened"),
        HubEventKind::PrReadyForReview => format!("PR #{number} marked ready for review"),
        HubEventKind::PrUpdated => format!("New commits pushed to PR #{number}"),
        _ => format!("PR #{number}: {}", event.summary),
    }
}

fn evaluate_ci_failed(
    item: &HubItem,
    ignored: Option<String>,
    current_user: Option<&str>,
) -> RuleMatch {
    if let Some(label) = ignored {
        return RuleMatch::Skip {
            rule: AutopilotRule::FixFailingCi,
            outcome: AutopilotOutcome::SkippedIgnoredLabel,
            detail: format!("Suppressed by label `{label}`"),
        };
    }

    if item.is_fork {
        return RuleMatch::Skip {
            rule: AutopilotRule::FixFailingCi,
            outcome: AutopilotOutcome::SkippedForkPr,
            detail: format!(
                "PR #{} is from a fork — cannot push CI fixes to fork branches",
                item.number
            ),
        };
    }

    if let Some(label) = hub::decision_label_match(&item.labels) {
        return RuleMatch::Skip {
            rule: AutopilotRule::FixFailingCi,
            outcome: AutopilotOutcome::SkippedNeedsDecision,
            detail: format!(
                "PR #{} carries decision label `{label}` — handle manually",
                item.number
            ),
        };
    }

    if is_conflicting_pr(item) {
        return RuleMatch::Skip {
            rule: AutopilotRule::FixFailingCi,
            outcome: AutopilotOutcome::SkippedConflictingPr,
            detail: format!("PR #{} has merge conflicts — resolve manually", item.number),
        };
    }

    let plan = AutopilotPlan {
        rule: AutopilotRule::FixFailingCi,
        lane: Lane::Middle,
        writable_pr: true,
        human_gate: false,
        reason: format!("CI failed on your PR #{}", item.number),
    };

    match authorship(item, current_user) {
        Authorship::Mine => RuleMatch::Launch(plan),
        Authorship::Theirs => {
            let AutopilotRecord {
                rule,
                outcome,
                detail,
                ..
            } = not_my_pr(item);
            RuleMatch::Skip {
                rule,
                outcome,
                detail,
            }
        }
        Authorship::Unknown => RuleMatch::Defer {
            plan,
            outcome: AutopilotOutcome::DeferredUnknownUser,
            detail: "Deferred: the signed-in GitHub user is not known yet".to_owned(),
        },
    }
}

/// The label that has Autopilot build an issue, when `item` carries it.
pub(crate) fn has_implement_label<'a>(
    item: &HubItem,
    settings: &'a AutopilotSettings,
) -> Option<&'a str> {
    let target_label = settings
        .auto_implement_label
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty())?;
    item.labels
        .iter()
        .any(|l| l.eq_ignore_ascii_case(target_label))
        .then_some(target_label)
}

fn matches_implement_label<'a>(item: &HubItem, settings: &'a AutopilotSettings) -> Option<&'a str> {
    let target_label = has_implement_label(item, settings)?;
    (item.recommended_lane == Lane::Easy).then_some(target_label)
}

fn evaluate_issue_event(
    item: &HubItem,
    settings: &AutopilotSettings,
    ignored: Option<String>,
    current_user: Option<&str>,
) -> Option<RuleMatch> {
    if item.is_blocked() {
        return blocked_skip(item, settings);
    }

    // Check decision labels on any issue carrying the auto-implement label *before* requiring
    // `Lane::Easy`, since triage downgrades decision-labeled issues out of `Easy`: recording
    // `SkippedNeedsDecision` makes the skip visible in the audit trail.
    if let Some(target_label) = has_implement_label(item, settings) {
        if let Some(label) = hub::decision_label_match(&item.labels) {
            return Some(RuleMatch::Skip {
                rule: AutopilotRule::ImplementEasyIssue,
                outcome: AutopilotOutcome::SkippedNeedsDecision,
                detail: format!(
                    "Issue #{} carries decision label `{label}` — left for your decision",
                    item.number
                ),
            });
        }
        if item.recommended_lane == Lane::Easy {
            if let Some(label) = ignored {
                return Some(RuleMatch::Skip {
                    rule: AutopilotRule::ImplementEasyIssue,
                    outcome: AutopilotOutcome::SkippedIgnoredLabel,
                    detail: format!("Suppressed by label `{label}`"),
                });
            }
            let plan = AutopilotPlan {
                rule: AutopilotRule::ImplementEasyIssue,
                lane: Lane::Easy,
                writable_pr: false,
                human_gate: false,
                reason: format!("Easy issue #{} carries `{target_label}`", item.number),
            };

            return Some(match authorship(item, current_user) {
                Authorship::Mine => RuleMatch::Launch(plan),
                Authorship::Theirs => {
                    let AutopilotRecord {
                        rule,
                        outcome,
                        detail,
                        ..
                    } = not_my_issue(item);
                    RuleMatch::Skip {
                        rule,
                        outcome,
                        detail,
                    }
                }
                Authorship::Unknown => RuleMatch::Defer {
                    plan,
                    outcome: AutopilotOutcome::DeferredUnknownUser,
                    detail: "Deferred: the signed-in GitHub user is not known yet".to_owned(),
                },
            });
        }
    }

    if settings.auto_plan_high_priority_issues
        && matches!(item.priority, Priority::P0 | Priority::P1)
    {
        if let Some(label) = ignored {
            return Some(RuleMatch::Skip {
                rule: AutopilotRule::PlanIssue,
                outcome: AutopilotOutcome::SkippedIgnoredLabel,
                detail: format!("Suppressed by label `{label}`"),
            });
        }

        return Some(RuleMatch::Launch(AutopilotPlan {
            rule: AutopilotRule::PlanIssue,
            lane: Lane::Hard,
            writable_pr: false,
            human_gate: true,
            reason: format!(
                "{:?} issue #{} — planning up to Human Plan Gate",
                item.priority, item.number
            ),
        }));
    }

    None
}

/// What a rule that would take up `item`, a blocked issue, records of it: the issue waits, and
/// the sync that finds it ready raises the update that takes it up. Nothing for an issue no
/// rule would take up.
fn blocked_skip(item: &HubItem, settings: &AutopilotSettings) -> Option<RuleMatch> {
    let rule = if has_implement_label(item, settings).is_some() {
        AutopilotRule::ImplementEasyIssue
    } else if settings.auto_plan_high_priority_issues
        && matches!(item.priority, Priority::P0 | Priority::P1)
    {
        AutopilotRule::PlanIssue
    } else {
        return None;
    };
    let by = item
        .blocked_by
        .iter()
        .find(|blocker| blocker.source != hub::BlockerSource::Label)
        .map_or_else(
            || "its `blocked` label".to_owned(),
            |blocker| blocker.reference.clone(),
        );
    Some(RuleMatch::Skip {
        rule,
        outcome: AutopilotOutcome::SkippedBlocked,
        detail: format!(
            "Issue #{} is blocked by {by}: left until it is ready",
            item.number
        ),
    })
}

fn is_conflicting_pr(item: &HubItem) -> bool {
    item.mergeable
        .as_deref()
        .is_some_and(|m| m.eq_ignore_ascii_case("CONFLICTING"))
}

/// The first of `item`'s labels that `ignore_labels` names, whatever its case and the blanks
/// around either.
fn ignored_label_match(item: &HubItem, ignore_labels: &[String]) -> Option<String> {
    item.labels
        .iter()
        .find(|label| {
            let label = label.trim();
            !label.is_empty()
                && ignore_labels
                    .iter()
                    .any(|ignored| ignored.trim().eq_ignore_ascii_case(label))
        })
        .cloned()
}

/// The failed GitHub Actions log tail kept for `item` at its head, on the item or in the Hub's
/// snapshot; asks nothing of GitHub. A CI fix launches with this, as the launch holds
/// Autopilot's lock, which closing the window waits on.
pub(crate) fn cached_ci_failure_excerpt(hub: &HubManager, item: &HubItem) -> Option<String> {
    item.ci_failure_excerpt.clone().or_else(|| {
        hub.find_item(&item.repo_path, item.kind, item.number)
            .filter(|i| i.head_oid == item.head_oid)
            .and_then(|i| i.ci_failure_excerpt)
    })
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
static CI_FETCH_WAITERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The failed-log fetches under way, by repository, pull request, head and run, and the
/// condition their ends signal.
static CI_FETCHES: std::sync::LazyLock<(Mutex<HashSet<String>>, std::sync::Condvar)> =
    std::sync::LazyLock::new(Default::default);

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
const CI_FETCH_PATIENCE: std::time::Duration = std::time::Duration::from_secs(50);

/// A failing pull request's CI run whose log explains the failure, at the head it ran on.
struct CiTarget {
    repo_path: String,
    number: u64,
    head_oid: String,
    run_id: String,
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
    fn fetch_and_cache(
        &self,
        gh: &Path,
        search_path: &std::ffi::OsStr,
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

                return hub
                    .find_item(&self.repo_path, WorkKind::PullRequest, self.number)
                    .filter(|item| item.head_oid.as_deref() == Some(self.head_oid.as_str()))
                    .and_then(|item| item.ci_failure_excerpt);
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

fn compact_ci_excerpt(raw: &str) -> String {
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

/// Sends a single batched native macOS desktop notification for `events` matching `level`.
/// An event that came already read is of a change the engineer made here
/// ([`HubManager`]'s `raise_here`), and notifies of nothing.
pub(crate) fn notify_events(events: &[HubEvent], level: NotificationLevel) {
    if let Some((title, body)) = notification_for(events, level) {
        send_native_notification(&title, &body);
    }
}

/// What the Activity feed and the notification say of `request`, and as which event; `None`
/// for one closed, which is news of nothing.
pub(crate) fn request_summary(request: &crate::run::RunRequest) -> Option<(HubEventKind, String)> {
    use crate::run::{RequestKind, RequestState};
    // A command can hold a token: the feed's entry is kept in the events file.
    let title = shortened(&crate::redact::tokens(&request.request.title), 80);
    match (request.state, request.request.kind) {
        (RequestState::Closed, _) => None,
        (RequestState::Unasked, _) => Some((
            HubEventKind::AgentUnasked,
            format!("An agent ran \u{201c}{title}\u{201d} without asking Postil"),
        )),
        (RequestState::Unanswered(waited), _) => Some((
            HubEventKind::AgentStopped,
            format!(
                "Stopped: nobody answered \u{201c}{title}\u{201d} within {}",
                crate::run::pipeline::wait_words(waited)
            ),
        )),
        (RequestState::Asked, RequestKind::Question) => Some((
            HubEventKind::AgentWaits,
            format!("An agent asks you: \u{201c}{title}\u{201d}"),
        )),
        (RequestState::Asked, RequestKind::Permission) => Some((
            HubEventKind::AgentWaits,
            format!("An agent asks you to allow \u{201c}{title}\u{201d}"),
        )),
    }
}

/// `text` on one line, cut to `max` characters with an ellipsis when longer.
fn shortened(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(max) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line,
    }
}

/// Sends the notification of `summary`, of run `run_id` of the repository named `repo_name`,
/// which waits for the engineer ([`request_notification`]).
pub(crate) fn notify_request(
    repo_name: &str,
    run_id: &str,
    summary: &str,
    level: NotificationLevel,
) {
    if let Some((title, body)) = request_notification(repo_name, run_id, summary, level) {
        send_native_notification(&title, &body);
    }
}

/// The title and body of the notification of a run that waits for the engineer, at any
/// `level` but Off, as nothing goes on until they answer.
fn request_notification(
    repo_name: &str,
    run_id: &str,
    summary: &str,
    level: NotificationLevel,
) -> Option<(String, String)> {
    (level != NotificationLevel::Off).then(|| {
        (
            format!("Postil · {repo_name}"),
            format!("{summary} ({run_id})"),
        )
    })
}

/// The title and body of the one notification `events` make at `level`, if any: the first
/// matching event's words, and a count in the title when more than one matches.
fn notification_for(events: &[HubEvent], level: NotificationLevel) -> Option<(String, String)> {
    if level == NotificationLevel::Off || events.is_empty() {
        return None;
    }

    let matching: Vec<&HubEvent> = events
        .iter()
        .filter(|ev| !ev.read)
        .filter(|ev| match level {
            NotificationLevel::Off => false,
            NotificationLevel::HighSignal => ev.event_kind.is_high_signal(ev.priority),
            NotificationLevel::All => true,
        })
        .collect();
    let first = *matching.first()?;
    let title = if matching.len() == 1 {
        format!("Postil · {}", first.repo_name)
    } else {
        format!("Postil · {} updates", matching.len())
    };
    let body = format!("{} (#{} {})", first.summary, first.number, first.title);

    Some((title, body))
}

#[cfg(all(target_os = "macos", not(test)))]
fn send_native_notification(title: &str, body: &str) {
    let title = title.replace(['\n', '\r'], " ");
    let body = body.replace(['\n', '\r'], " ");
    drop(
        std::thread::Builder::new()
            .name("postil-notify".to_owned())
            .spawn(move || {
                drop(
                    std::process::Command::new("/usr/bin/osascript")
                        .args([
                            "-e",
                            "on run {msg, heading}",
                            "-e",
                            "display notification msg with title heading",
                            "-e",
                            "end run",
                            "--",
                            &body,
                            &title,
                        ])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status(),
                );
            }),
    );
}

#[cfg(not(all(target_os = "macos", not(test))))]
fn send_native_notification(_title: &str, _body: &str) {}

/// Adds to `entries` those of `on_disk` it lacks, newest first, to [`MAX_HISTORY_ENTRIES`].
fn merge_entries(entries: &mut Vec<AutopilotEntry>, on_disk: Vec<AutopilotEntry>) {
    let ours: HashSet<String> = entries.iter().map(|e| e.id.clone()).collect();
    entries.extend(on_disk.into_iter().filter(|e| !ours.contains(&e.id)));

    // Newest first; stable, so one second's entries keep their order.
    entries.sort_by_key(|e| std::cmp::Reverse(e.timestamp));
    cap_history(entries);
}

/// Cuts `entries`, newest first, to [`MAX_HISTORY_ENTRIES`], dropping the oldest entries that
/// are not launches first: the launches are what [`AutopilotManager::has_launched_revision`]
/// and the limit on CI fixes ([`MAX_CI_FIXES`]) count, and a busy repository's skips would
/// otherwise push them out, and the fixes start again.
fn cap_history(entries: &mut Vec<AutopilotEntry>) {
    let mut excess = entries.len().saturating_sub(MAX_HISTORY_ENTRIES);
    if excess == 0 {
        return;
    }

    let mut kept = vec![true; entries.len()];
    for (index, entry) in entries.iter().enumerate().rev() {
        if excess == 0 {
            break;
        }
        if entry.outcome != AutopilotOutcome::Launched {
            kept[index] = false;
            excess -= 1;
        }
    }

    let mut kept = kept.into_iter();
    entries.retain(|_| kept.next().unwrap_or(true));

    // Launches only, past the cap: the oldest go.
    entries.truncate(MAX_HISTORY_ENTRIES);
}

fn load_history(file: &Path) -> (Vec<AutopilotEntry>, bool) {
    match load_versioned::<HistoryFile>(file, HISTORY_VERSION) {
        Stored::Current(mut stored) => {
            cap_history(&mut stored.entries);
            (stored.entries, false)
        }
        Stored::Newer => (Vec::new(), true),
        Stored::Nothing => (Vec::new(), false),
    }
}

fn load_state_file(file: &Path) -> (AutopilotStateFile, bool) {
    match load_state(file) {
        Stored::Current(stored) => (stored, false),
        Stored::Newer => (AutopilotStateFile::default(), true),
        Stored::Nothing => (AutopilotStateFile::default(), false),
    }
}

/// The state file, its queue capped; one of version 1, which has no `paused`, reads as not
/// paused.
fn load_state(file: &Path) -> Stored<AutopilotStateFile> {
    let migrate = |stored, raw| {
        (stored == 1)
            .then(|| serde_json::from_value::<AutopilotStateFile>(raw).ok())
            .flatten()
    };
    let mut loaded = load_versioned_migrating(file, STATE_VERSION, migrate);
    if let Stored::Current(stored) = &mut loaded
        && stored.pending.len() > MAX_PENDING_ENTRIES
    {
        let drop_count = stored.pending.len() - MAX_PENDING_ENTRIES;
        stored.pending.drain(..drop_count);
    }

    loaded
}

fn pending_key(p: &PendingAutopilot) -> CiFixCountKey {
    CiFixCountKey {
        repo_path: p.item.repo_path.clone(),
        kind: p.item.kind,
        number: p.item.number,
        rule: p.plan.rule,
    }
}

fn merge_tombstones(state: &mut HistoryState, incoming: Vec<PendingTombstone>) {
    for tomb in incoming {
        let entry = state.removed_pending.entry(tomb.key).or_insert(0);
        *entry = (*entry).max(tomb.at);
    }
    state.pending.retain(|p| {
        let key = pending_key(p);
        state
            .removed_pending
            .get(&key)
            .is_none_or(|&removed_at| p.queued_at > removed_at)
    });
    cap_tombstones(&mut state.removed_pending);
}

fn cap_tombstones(tombstones: &mut HashMap<CiFixCountKey, u64>) {
    const MAX_TOMBSTONES: usize = MAX_PENDING_ENTRIES * 2;
    while tombstones.len() > MAX_TOMBSTONES {
        let Some(oldest) = tombstones
            .iter()
            .min_by_key(|(_, at)| **at)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        tombstones.remove(&oldest);
    }
}

fn merge_pending_entry(state: &mut HistoryState, incoming: PendingAutopilot) {
    let key = pending_key(&incoming);
    if state
        .removed_pending
        .get(&key)
        .is_some_and(|&removed_at| incoming.queued_at <= removed_at)
    {
        return;
    }

    if let Some(existing) = state
        .pending
        .iter_mut()
        .find(|existing| pending_key(existing) == key)
    {
        if incoming.queued_at > existing.queued_at {
            *existing = incoming;
        }

        return;
    }

    if state.pending.len() < MAX_PENDING_ENTRIES {
        state.pending.push(incoming);
    }
}

fn record_launch_count(state: &mut HistoryState, key: CiFixCountKey, count: usize) {
    if !state.launch_counts.contains_key(&key) {
        while state.launch_counts.len() >= MAX_LAUNCHED_KEYS {
            let Some(evict) = state.launch_count_order.pop_front() else {
                break;
            };
            state.launch_counts.remove(&evict);
        }
        state.launch_count_order.push_back(key.clone());
    }
    let slot = state.launch_counts.entry(key).or_insert(0);
    *slot = (*slot).max(count);
}

fn record_launched_key(state: &mut HistoryState, key: LaunchedKey) {
    if state.launched_keys.insert(key.clone()) {
        state.launched_order.push(key);
        if state.launched_order.len() > MAX_LAUNCHED_KEYS {
            let overflow = state.launched_order.len() - MAX_LAUNCHED_KEYS;
            for evicted in state.launched_order.drain(..overflow) {
                state.launched_keys.remove(&evicted);
            }
        }
    }
}

fn seed_dedup_from_entries(state: &mut HistoryState) {
    let mut entry_counts: HashMap<CiFixCountKey, usize> = HashMap::new();
    // `state.entries` is stored newest-first; iterate oldest-first so FIFO eviction drops the
    // oldest launch keys rather than the newest ones.
    let launched: Vec<LaunchedKey> = state
        .entries
        .iter()
        .rev()
        .filter(|e| e.outcome == AutopilotOutcome::Launched)
        .map(|e| {
            let count_key = CiFixCountKey {
                repo_path: e.repo_path.clone(),
                kind: e.kind,
                number: e.number,
                rule: e.rule,
            };
            *entry_counts.entry(count_key).or_insert(0) += 1;
            LaunchedKey::of_entry(e)
        })
        .collect();
    for key in launched {
        record_launched_key(state, key);
    }

    for (key, count) in entry_counts {
        record_launch_count(state, key, count);
    }
}

/// Whether `rec` is a deferral the history holds already as the latest entry for its rule
/// and item revision: recorded again, a deferral each sync re-raises would fill the history.
fn repeats(state: &HistoryState, item: &Subject, rec: &AutopilotRecord) -> bool {
    rec.outcome.is_deferral()
        && state
            .entries
            .iter()
            .find(|e| {
                e.rule == rec.rule
                    && e.repo_path == item.repo_path
                    && e.kind == item.kind
                    && e.number == item.number
                    && e.revision == item.revision
            })
            .is_some_and(|latest| latest.outcome == rec.outcome)
}

/// Whether `recorded`, a repository's path as an entry holds it, is the repository at
/// `root`: the same path, or another way to the same folder.
fn same_repo(recorded: &str, root: &Path) -> bool {
    let recorded = Path::new(recorded);
    recorded == root
        || std::fs::canonicalize(recorded)
            .is_ok_and(|real| std::fs::canonicalize(root).is_ok_and(|root| real == root))
}

#[cfg(test)]
mod tests;
